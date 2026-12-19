//! Opt-in local Project rollout follow rules. Manual desired changes fence the rule.
use crate::{
    object::ObjectId,
    project::Project,
    project_release::ReleaseSpec,
    project_rollout::{Promotion, status},
    refs::BranchName,
    repository::sql_error,
    run_store::{RunStore, version},
    snapshots::SnapshotSelector,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use std::io;
use uuid::Uuid;

#[derive(Debug, Serialize)]
pub struct ProjectRolloutFollow {
    pub reference: String,
    pub pipeline: String,
    pub expected: Option<Uuid>,
    pub last_run: Option<Uuid>,
    pub problem: Option<String>,
    pub paused: bool,
}

struct Rule {
    token: Uuid,
    reference: BranchName,
    pipeline: ObjectId,
    specification: String,
    expected: Option<Uuid>,
    last_run: Option<Uuid>,
    problem: Option<String>,
}
impl Rule {
    fn status(self, desired: Option<Uuid>) -> ProjectRolloutFollow {
        ProjectRolloutFollow {
            reference: self.reference.as_str().into(),
            pipeline: self.pipeline.to_string(),
            expected: self.expected,
            last_run: self.last_run,
            problem: self.problem,
            paused: self.expected != desired,
        }
    }
}
#[derive(Clone, Copy)]
pub(crate) struct Witness {
    token: Uuid,
    run: Uuid,
    previous: Option<Uuid>,
}

impl Project {
    /// Arm exact-source promotion for an explicitly selected published ref and pipeline.
    pub fn follow_rollout(
        &self,
        name: &str,
        reference: &BranchName,
        pipeline: ObjectId,
        specification: &str,
        expected: Option<Uuid>,
    ) -> io::Result<ProjectRolloutFollow> {
        ReleaseSpec::parse(specification)?.validate_automatic()?;
        let store = self.rollout_store(false)?;
        let mut c = store.connection()?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        if version(&tx)? < 3 {
            return Err(invalid(
                "Project rollout following needs current Run coverage receipts",
            ));
        }
        let active = status(&tx, name)?;
        if active.desired != expected {
            return Err(stale(
                "Project rollout desired generation changed before arming follow",
            ));
        }
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS project_rollout_follows(
                name TEXT PRIMARY KEY COLLATE NOCASE REFERENCES project_rollouts(name),
                token TEXT NOT NULL UNIQUE, reference TEXT NOT NULL, pipeline BLOB NOT NULL CHECK(length(pipeline)=32),
                specification TEXT NOT NULL CHECK(length(CAST(specification AS BLOB))<=65536),
                expected TEXT REFERENCES project_generations(id), last_run TEXT REFERENCES runs(id), problem TEXT
            ) WITHOUT ROWID, STRICT;
            CREATE INDEX IF NOT EXISTS rollout_full_run_inputs
              ON runs(history,content,pipeline) WHERE state='succeeded' AND impact IS NULL;",
        ).map_err(sql_error)?;
        tx.execute(
            "INSERT INTO project_rollout_follows VALUES(?1,?2,?3,?4,?5,?6,NULL,NULL)
             ON CONFLICT(name) DO UPDATE SET token=excluded.token,reference=excluded.reference,
                pipeline=excluded.pipeline,specification=excluded.specification,
                expected=excluded.expected,last_run=NULL,problem=NULL",
            params![
                active.name,
                Uuid::new_v4().to_string(),
                reference.as_str(),
                &pipeline.0[..],
                specification,
                expected.map(|id| id.to_string())
            ],
        )
        .map_err(sql_error)?;
        let installed = rule(&tx, &active.name)?
            .ok_or_else(|| invalid("Project rollout follow rule was not installed"))?
            .status(active.desired);
        tx.commit().map_err(sql_error)?;
        Ok(installed)
    }

    pub fn rollout_follow_status(&self, name: &str) -> io::Result<Option<ProjectRolloutFollow>> {
        let store = self.rollout_store(false)?;
        let mut c = store.connection()?;
        let tx = c.transaction().map_err(sql_error)?;
        let active = status(&tx, name)?;
        Ok(rule(&tx, &active.name)?.map(|rule| rule.status(active.desired)))
    }

    pub fn unfollow_rollout(&self, name: &str) -> io::Result<bool> {
        let store = self.rollout_store(false)?;
        let mut c = store.connection()?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let active = status(&tx, name)?;
        if rule(&tx, &active.name)?.is_none() {
            return Ok(false);
        }
        let removed = tx
            .execute(
                "DELETE FROM project_rollout_follows WHERE name=?1",
                [active.name],
            )
            .map_err(sql_error)?
            == 1;
        tx.commit().map_err(sql_error)?;
        Ok(removed)
    }

    /// Admit at most one exact new candidate. It does not open a listener or start Docker.
    pub fn refresh_rollout_follow(&self, name: &str) -> io::Result<()> {
        let store = self.rollout_store(false)?;
        self.refresh_rollout_follow_with(&store, name)
    }

    pub(crate) fn background_refresh_project_follow(
        &self,
        store: &RunStore,
        name: &str,
        prior: &mut Option<String>,
    ) {
        match self.refresh_rollout_follow_with(store, name) {
            Ok(()) => *prior = None,
            Err(error) => {
                let detail = error.to_string();
                if prior.as_ref() != Some(&detail) {
                    eprintln!(
                        "Project rollout follow check failed: {}",
                        detail.escape_debug()
                    );
                    *prior = Some(detail);
                }
            }
        }
    }

    pub(crate) fn refresh_rollout_follow_with(
        &self,
        store: &RunStore,
        name: &str,
    ) -> io::Result<()> {
        let mut c = store.connection()?;
        let tx = c.transaction().map_err(sql_error)?;
        let Some(rule) = rule(&tx, name)? else {
            return Ok(());
        };
        if status(&tx, name)?.desired != rule.expected {
            return Ok(());
        }
        tx.commit().map_err(sql_error)?;
        let Some(id) = self.snapshot_ref(&rule.reference)? else {
            return Ok(());
        };
        let selection = SnapshotSelector::Id(id);
        let snapshot = self.resolve_snapshot(&selection)?;
        let Some(run) = store.latest_full_success(snapshot.id, snapshot.content, rule.pipeline)?
        else {
            return Ok(());
        };
        if rule.last_run == Some(run) {
            return Ok(());
        }
        let witness = Witness {
            token: rule.token,
            run,
            previous: rule.last_run,
        };
        let outcome = (|| {
            let spec = ReleaseSpec::parse(&rule.specification)?;
            let plan = self.release_plan(&selection, run, &spec)?;
            if self.snapshot_ref(&rule.reference)? != Some(id) {
                return Ok(());
            }
            self.rollout_activate(
                name,
                rule.expected,
                &plan.id,
                &plan.evidence,
                Promotion::Follow(witness),
            )?;
            Ok::<_, io::Error>(())
        })();
        if let Err(error) = outcome {
            // A concurrent operator, ref advance, or unfollow must not be counted as a failed candidate.
            if error.kind() != io::ErrorKind::WouldBlock
                && self.snapshot_ref(&rule.reference)? == Some(id)
            {
                let problem: String = error.to_string().chars().take(1024).collect();
                c.execute(
                    "UPDATE project_rollout_follows SET last_run=?1,problem=?2
                     WHERE name=?3 AND token=?4 AND expected IS ?5 AND last_run IS ?6
                       AND EXISTS(SELECT 1 FROM project_rollouts WHERE name=?3 AND desired IS ?5)",
                    params![
                        run.to_string(),
                        problem,
                        name,
                        rule.token.to_string(),
                        rule.expected.map(|id| id.to_string()),
                        witness.previous.map(|id| id.to_string())
                    ],
                )
                .map_err(sql_error)?;
            }
        }
        Ok(())
    }
}

pub(crate) fn check_witness(
    c: &Connection,
    name: &str,
    expected: Option<Uuid>,
    witness: Witness,
) -> io::Result<()> {
    if !rule(c, name)?.is_some_and(|rule| {
        rule.token == witness.token
            && rule.expected == expected
            && rule.last_run == witness.previous
    }) {
        return Err(stale(
            "Project rollout follow rule changed before promotion",
        ));
    }
    Ok(())
}

pub(crate) fn mark_seen(
    c: &Connection,
    name: &str,
    desired: Uuid,
    witness: Witness,
) -> io::Result<()> {
    if c.execute(
        "UPDATE project_rollout_follows SET expected=?1,last_run=?2,problem=NULL WHERE name=?3 AND token=?4",
        params![desired.to_string(),witness.run.to_string(),name,witness.token.to_string()],
    ).map_err(sql_error)? != 1 {
        return Err(stale("Project rollout follow rule disappeared before promotion"));
    }
    Ok(())
}

fn rule(c: &Connection, name: &str) -> io::Result<Option<Rule>> {
    let exists: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='project_rollout_follows')",
        [], |row| row.get(0),
    ).map_err(sql_error)?;
    if !exists {
        return Ok(None);
    }
    let row = c
        .query_row(
            "SELECT token,reference,pipeline,specification,expected,last_run,problem
         FROM project_rollout_follows WHERE name=?1",
            [name],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Vec<u8>>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, Option<String>>(5)?,
                    r.get::<_, Option<String>>(6)?,
                ))
            },
        )
        .optional()
        .map_err(sql_error)?;
    row.map(
        |(token, reference, pipeline, specification, expected, last_run, problem)| {
            let optional_uuid = |value: Option<String>| {
                value
                    .map(|id| id.parse().map_err(io::Error::other))
                    .transpose()
            };
            let pipeline = ObjectId(
                pipeline
                    .try_into()
                    .map_err(|_| invalid("invalid Project follow pipeline identity"))?,
            );
            Ok(Rule {
                token: token.parse().map_err(io::Error::other)?,
                reference: reference.parse().map_err(io::Error::other)?,
                pipeline,
                specification,
                expected: optional_uuid(expected)?,
                last_run: optional_uuid(last_run)?,
                problem,
            })
        },
    )
    .transpose()
}
fn stale(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::WouldBlock, message)
}
fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
