//! Append-only operation history, committed in the same SQLite transaction
//! as the authoritative ref or workspace change.
use crate::{
    object::ObjectId,
    repository::{Repository, database, sql_error},
    workspace::schema,
};
use rusqlite::{OptionalExtension, Transaction, params};
use serde::Serialize;
use std::io;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum OperationKind {
    Commit = 1,
    Branch = 2,
    Switch = 3,
    Merge = 4,
    Tag = 5,
    Undo = 6,
    Redo = 7,
}

#[derive(Clone, Debug)]
pub struct Operation {
    pub id: Uuid,
    pub kind: OperationKind,
    pub subject: String,
    pub from_branch: Option<String>,
    pub before: Option<ObjectId>,
    pub after: ObjectId,
    pub related: Option<Uuid>,
    pub recorded_seconds: i64,
}

pub(crate) struct Event<'a> {
    pub kind: OperationKind,
    pub subject: &'a str,
    pub from_branch: Option<&'a str>,
    pub before: Option<ObjectId>,
    pub after: ObjectId,
    pub related: Option<Uuid>,
}

impl Repository {
    pub fn operations(&self, limit: usize) -> io::Result<Vec<Operation>> {
        self.operation_subset(limit, None)
    }

    pub fn reflog(
        &self,
        branch: &crate::refs::BranchName,
        limit: usize,
    ) -> io::Result<Vec<Operation>> {
        self.operation_subset(limit, Some(branch.as_str()))
    }

    fn operation_subset(&self, limit: usize, branch: Option<&str>) -> io::Result<Vec<Operation>> {
        if limit > 10_000 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "operation limit cannot exceed 10000",
            ));
        }
        let c = database(&self.info().root.join(".ravel"), false)?;
        if schema(&c)? < 10 {
            return Ok(Vec::new());
        }
        let mut query=if branch.is_some() {
            c.prepare("SELECT id,kind,subject,origin,before_id,after_id,related,recorded_seconds FROM operation_events
                WHERE subject=?2 AND kind IN (1,2,4,6,7) ORDER BY sequence DESC LIMIT ?1")
        }else{
            c.prepare("SELECT id,kind,subject,origin,before_id,after_id,related,recorded_seconds FROM operation_events ORDER BY sequence DESC LIMIT ?1")
        }.map_err(sql_error)?;
        let mut rows = if let Some(branch) = branch {
            query.query(params![limit, branch])
        } else {
            query.query(params![limit])
        }
        .map_err(sql_error)?;
        let mut result = Vec::new();
        while let Some(row) = rows.next().map_err(sql_error)? {
            result.push(decode(read_row(row).map_err(sql_error)?)?);
        }
        Ok(result)
    }

    pub fn operation(&self, id: Uuid) -> io::Result<Option<Operation>> {
        let c = database(&self.info().root.join(".ravel"), false)?;
        if schema(&c)? < 10 {
            return Ok(None);
        }
        c.query_row("SELECT id,kind,subject,origin,before_id,after_id,related,recorded_seconds FROM operation_events WHERE id=?1",
            [id.to_string()],read_row).optional().map_err(sql_error)?.map(decode).transpose()
    }
}

#[cfg(any(unix, windows))]
#[derive(Debug)]
pub struct Reversal {
    pub operation: Uuid,
    pub commit: ObjectId,
}

#[cfg(any(unix, windows))]
impl Repository {
    /// Undo/redo creates a fresh child Commit; it never moves the branch back
    /// to a previous node or erases any operation receipts.
    pub fn prepare_reversal(
        &self,
        id: Uuid,
        redo: bool,
        author: crate::format::Identity,
    ) -> io::Result<Reversal> {
        use crate::format::{Commit, MetadataObject};
        if author.name.is_empty() || author.email.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "operation reversal requires an author",
            ));
        }
        let event = self
            .operation(id)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "operation does not exist"))?;
        let kind = if redo {
            OperationKind::Redo
        } else {
            OperationKind::Undo
        };
        let valid = reversal_allowed(kind, event.kind);
        if !valid {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "undo expects a commit/merge/redo; redo expects an undo",
            ));
        }
        let branch = event.subject.parse().map_err(io::Error::other)?;
        if self.current_branch()? != branch || self.read_branch(&branch)? != Some(event.after) {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "operation is no longer the active branch tip",
            ));
        }
        let root = if let Some(before) = event.before {
            crate::history::load_commit(self, before)?.root
        } else {
            self.pool()
                .put_metadata(&MetadataObject::Tree(Vec::new()))?
        };
        let verb = if redo { "Redo" } else { "Undo" };
        let commit = self.pool().put_metadata(&MetadataObject::Commit(Commit {
            git_witness: None,
            root,
            parents: vec![event.after],
            committer: author.clone(),
            author,
            message: format!("{verb} operation {id}").into_bytes(),
        }))?;
        let _lock = self.lock_worktree(true)?;
        let operation =
            self.record_advance_locked(&branch, Some(event.after), commit, None, Some((id, kind)))?;
        Ok(Reversal { operation, commit })
    }

    pub(crate) fn verify_reversal_intent(
        &self,
        plan: &crate::workspace::SwitchPlan,
        related: Uuid,
        kind: OperationKind,
    ) -> io::Result<()> {
        let event = self.operation(related)?.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "reversal is missing its source operation",
            )
        })?;
        let commit = crate::history::load_commit(self, plan.new_tip)?;
        let root_matches = if let Some(before) = event.before {
            commit.root == crate::history::load_commit(self, before)?.root
        } else {
            let tree = self
                .pool()
                .get_metadata(commit.root, crate::format::Kind::Tree)?;
            matches!(tree, crate::format::MetadataObject::Tree(entries) if entries.is_empty())
        };
        if !reversal_allowed(kind, event.kind)
            || event.subject != plan.origin.as_str()
            || plan.old_tip != Some(event.after)
            || commit.parents.as_slice() != [event.after]
            || !root_matches
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "reversal journal differs from its exact source operation",
            ));
        }
        Ok(())
    }
}

#[cfg(any(unix, windows))]
fn reversal_allowed(action: OperationKind, source: OperationKind) -> bool {
    matches!(
        (action, source),
        (
            OperationKind::Undo,
            OperationKind::Commit | OperationKind::Merge | OperationKind::Redo
        ) | (OperationKind::Redo, OperationKind::Undo)
    )
}

pub(crate) fn ensure_schema(tx: &Transaction<'_>) -> io::Result<()> {
    crate::journal::ensure_merge_schema(tx)?;
    if schema(tx)? < 10 {
        tx.execute_batch(
            "CREATE TABLE operation_events(
                sequence INTEGER PRIMARY KEY,
                id TEXT NOT NULL UNIQUE,
                kind INTEGER NOT NULL CHECK(kind BETWEEN 1 AND 7),
                subject TEXT NOT NULL,
                origin TEXT,
                before_id BLOB CHECK(before_id IS NULL OR length(before_id)=32),
                after_id BLOB NOT NULL CHECK(length(after_id)=32),
                related TEXT REFERENCES operation_events(id),
                recorded_seconds INTEGER NOT NULL
             ) STRICT;
             CREATE INDEX operation_ref_history ON operation_events(subject,sequence);
             ALTER TABLE switch_intent ADD COLUMN related TEXT;
             ALTER TABLE switch_intent ADD COLUMN reversal INTEGER CHECK(reversal IS NULL OR reversal IN (6,7));
             PRAGMA user_version=10;"
        ).map_err(sql_error)?;
    }
    Ok(())
}

pub(crate) fn record(tx: &Transaction<'_>, id: Uuid, event: Event<'_>) -> io::Result<()> {
    ensure_schema(tx)?;
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(io::Error::other)?;
    let seconds = i64::try_from(seconds.as_secs()).map_err(io::Error::other)?;
    tx.execute("INSERT INTO operation_events(id,kind,subject,origin,before_id,after_id,related,recorded_seconds) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
        params![id.to_string(),event.kind as u8,event.subject,event.from_branch,event.before.map(|id|id.0.to_vec()),
            &event.after.0[..],event.related.map(|id|id.to_string()),seconds]).map_err(sql_error)?;
    Ok(())
}

type Row = (
    String,
    u8,
    String,
    Option<String>,
    Option<Vec<u8>>,
    Vec<u8>,
    Option<String>,
    i64,
);

fn read_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
        row.get(7)?,
    ))
}

fn decode(row: Row) -> io::Result<Operation> {
    let (id, kind, subject, from_branch, before, after, related, recorded_seconds) = row;
    let kind = match kind {
        1 => OperationKind::Commit,
        2 => OperationKind::Branch,
        3 => OperationKind::Switch,
        4 => OperationKind::Merge,
        5 => OperationKind::Tag,
        6 => OperationKind::Undo,
        7 => OperationKind::Redo,
        _ => return Err(invalid("unknown operation kind")),
    };
    if kind == OperationKind::Tag {
        subject
            .parse::<crate::tags::TagName>()
            .map_err(io::Error::other)?;
    } else {
        subject
            .parse::<crate::refs::BranchName>()
            .map_err(io::Error::other)?;
    }
    if let Some(origin) = &from_branch {
        origin
            .parse::<crate::refs::BranchName>()
            .map_err(io::Error::other)?;
    }
    Ok(Operation {
        id: Uuid::parse_str(&id).map_err(io::Error::other)?,
        kind,
        subject,
        from_branch,
        before: before.map(decode_id).transpose()?,
        after: decode_id(after)?,
        recorded_seconds,
        related: related
            .map(|id| Uuid::parse_str(&id).map_err(io::Error::other))
            .transpose()?,
    })
}

fn decode_id(raw: Vec<u8>) -> io::Result<ObjectId> {
    raw.try_into()
        .map(ObjectId)
        .map_err(|_| invalid("invalid object ID in operation history"))
}

fn invalid(what: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}
