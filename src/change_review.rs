//! Optional local acknowledgments belong to immutable Change revisions.
//! Reviewer labels are caller-provided metadata, not authenticated identities.
use crate::{
    changes::{load_change, read_revision},
    object::ObjectId,
    project_manifest::valid_name,
    repository::{Repository, database, sql_error},
};
use rusqlite::{Connection, TransactionBehavior, params};
use serde::Serialize;
use std::{collections::BTreeMap, fmt, io, str::FromStr};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Decision {
    Approve,
    RequestChanges,
    Withdraw,
}
impl FromStr for Decision {
    type Err = io::Error;
    fn from_str(value: &str) -> io::Result<Self> {
        match value {
            "approve" => Ok(Self::Approve),
            "request-changes" => Ok(Self::RequestChanges),
            "withdraw" => Ok(Self::Withdraw),
            _ => Err(invalid(
                "review decision must be approve, request-changes, or withdraw",
            )),
        }
    }
}
impl fmt::Display for Decision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Approve => "approve",
            Self::RequestChanges => "request-changes",
            Self::Withdraw => "withdraw",
        })
    }
}

#[derive(Debug, Serialize)]
pub struct Review {
    pub sequence: i64,
    pub change: Uuid,
    pub revision: String,
    pub proposed_commit: String,
    pub reviewer: String,
    pub decision: Decision,
    pub reason: String,
    pub seconds: i64,
}
#[derive(Debug, Serialize)]
pub struct ReviewView {
    pub change: Uuid,
    pub revision: String,
    pub current: bool,
    pub approvals: usize,
    pub changes_requested: usize,
    pub latest: Vec<Review>,
    pub event_count: usize,
}
impl Repository {
    pub fn record_change_review(
        &self,
        selector: &str,
        expected: ObjectId,
        reviewer: &str,
        decision: Decision,
        reason: &str,
    ) -> io::Result<Review> {
        if !valid_name(reviewer)
            || reason.len() > 4096
            || reason
                .chars()
                .any(|ch| ch.is_control() && ch != '\n' && ch != '\t')
            || matches!(decision, Decision::RequestChanges) && reason.trim().is_empty()
        {
            return Err(invalid(
                "review needs a portable reviewer label and a bounded reason for requested changes",
            ));
        }
        let mut c = database(&self.info().root.join(".ravel"), false)?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let current = load_change(&tx, self.info().id, selector)?;
        if current.current.id != expected {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Change revision advanced; review the exact current revision before recording",
            ));
        }
        ensure(&tx)?;
        let actor = reviewer.to_ascii_lowercase();
        let present: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM change_reviews WHERE revision=?1",
                [&expected.0[..]],
                |r| r.get(0),
            )
            .map_err(sql_error)?;
        if present >= 4096 {
            return Err(invalid("review event budget exceeded for this revision"));
        }
        if matches!(decision, Decision::Withdraw) {
            let prior=tx.query_row("SELECT decision FROM change_reviews WHERE revision=?1 AND reviewer=?2 ORDER BY sequence DESC LIMIT 1",
                params![&expected.0[..],actor],|r|r.get::<_,String>(0));
            match prior {
                Ok(d) if d != "withdraw" => {}
                Ok(_) | Err(rusqlite::Error::QueryReturnedNoRows) => {
                    return Err(invalid("no active review to withdraw for this revision"));
                }
                Err(error) => return Err(sql_error(error)),
            }
        }
        tx.execute(
            "INSERT INTO change_reviews(revision,reviewer,decision,reason,seconds)
                   VALUES(?1,?2,?3,?4,unixepoch())",
            params![&expected.0[..], actor, decision.to_string(), reason],
        )
        .map_err(sql_error)?;
        let sequence = tx.last_insert_rowid();
        let seconds = tx
            .query_row(
                "SELECT seconds FROM change_reviews WHERE sequence=?1",
                [sequence],
                |r| r.get(0),
            )
            .map_err(sql_error)?;
        tx.commit().map_err(sql_error)?;
        Ok(Review {
            sequence,
            change: current.id,
            revision: expected.to_string(),
            proposed_commit: current.current.proposed.to_string(),
            reviewer: actor,
            decision,
            reason: reason.into(),
            seconds,
        })
    }

    pub fn change_reviews(
        &self,
        selector: &str,
        revision: Option<ObjectId>,
    ) -> io::Result<ReviewView> {
        let mut c = database(&self.info().root.join(".ravel"), false)?;
        let tx = c.transaction().map_err(sql_error)?;
        let change = load_change(&tx, self.info().id, selector)?;
        let revision = revision.unwrap_or(change.current.id);
        let exact = read_revision(&tx, self.info().id, revision)?;
        if exact.change != change.id {
            return Err(invalid(
                "review revision does not belong to the selected Change",
            ));
        }
        let exists: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='change_reviews')",
                [],
                |r| r.get(0),
            )
            .map_err(sql_error)?;
        let mut events = 0usize;
        let mut latest = BTreeMap::new();
        if exists {
            let mut q=tx.prepare("SELECT sequence,reviewer,decision,reason,seconds FROM change_reviews WHERE revision=?1 ORDER BY sequence")
                .map_err(sql_error)?;
            let mut rows = q.query([&revision.0[..]]).map_err(sql_error)?;
            let revision = revision.to_string();
            let proposed = exact.proposed.to_string();
            while let Some(row) = rows.next().map_err(sql_error)? {
                events += 1;
                if events > 4096 {
                    return Err(invalid("review event budget exceeded for this revision"));
                }
                let decision = row
                    .get::<_, String>(2)
                    .map_err(sql_error)?
                    .parse::<Decision>()?;
                let reviewer: String = row.get(1).map_err(sql_error)?;
                let review = Review {
                    sequence: row.get(0).map_err(sql_error)?,
                    change: exact.change,
                    revision: revision.clone(),
                    proposed_commit: proposed.clone(),
                    reviewer: reviewer.clone(),
                    decision,
                    reason: row.get(3).map_err(sql_error)?,
                    seconds: row.get(4).map_err(sql_error)?,
                };
                latest.insert(reviewer, review);
            }
        }
        let latest: Vec<_> = latest.into_values().collect();
        Ok(ReviewView {
            change: change.id,
            revision: revision.to_string(),
            current: revision == change.current.id,
            approvals: latest
                .iter()
                .filter(|e| e.decision == Decision::Approve)
                .count(),
            changes_requested: latest
                .iter()
                .filter(|e| e.decision == Decision::RequestChanges)
                .count(),
            latest,
            event_count: events,
        })
    }
}

fn ensure(c: &Connection) -> io::Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS change_reviews(
        sequence INTEGER PRIMARY KEY,
        revision BLOB NOT NULL REFERENCES change_revisions(id),
        reviewer TEXT NOT NULL,
        decision TEXT NOT NULL CHECK(decision IN ('approve','request-changes','withdraw')),
        reason TEXT NOT NULL,seconds INTEGER NOT NULL
    ) STRICT;
    CREATE INDEX IF NOT EXISTS change_review_revision ON change_reviews(revision,sequence);",
    )
    .map_err(sql_error)
}
fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
