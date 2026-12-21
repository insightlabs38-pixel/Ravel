//! Explicit local follow rules. Only matching future successful runs qualify.
use crate::{
    deployment::{Deployment, DeploymentSite},
    object::ObjectId,
    preview::SpooledStaticSite,
    repository::sql_error,
    run_store::RunStore,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use std::io;
use uuid::Uuid;

#[derive(Debug, Serialize)]
pub struct Follow {
    pub pipeline: String,
    pub task: String,
    pub after_run_sequence: i64,
    pub last_run: Option<Uuid>,
    pub problem: Option<String>,
}
impl RunStore {
    pub fn follow_deployment(
        &self,
        name: &str,
        pipeline: ObjectId,
        task: &str,
    ) -> io::Result<Follow> {
        let expected = self.deployment(name)?.desired;
        self.follow_deployment_at(name, expected, pipeline, task)
    }

    pub fn follow_deployment_at(
        &self,
        name: &str,
        expected: Option<Uuid>,
        pipeline: ObjectId,
        task: &str,
    ) -> io::Result<Follow> {
        if !crate::project_manifest::valid_name(task) {
            return Err(invalid("invalid task name"));
        }
        let mut c = self.connection()?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let current = crate::deployment::read(&tx, name)?;
        if current.desired != expected {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "deployment desired generation changed before follow",
            ));
        }
        let name = current.name;
        ensure_follow(&tx)?;
        let high: i64 = tx
            .query_row(
                "SELECT COALESCE(MAX(sequence),0) FROM ordered_runs",
                [],
                |r| r.get(0),
            )
            .map_err(sql_error)?;
        tx.execute("INSERT INTO deployment_follows VALUES(?1,?2,?3,?4,NULL,NULL)
            ON CONFLICT(name) DO UPDATE SET pipeline=excluded.pipeline,task=excluded.task,cursor=excluded.cursor,last_run=NULL,problem=NULL",
            params![name,&pipeline.0[..],task,high]).map_err(sql_error)?;
        let persisted = rule(&tx, &name)?.ok_or_else(|| invalid("follow rule did not persist"))?;
        tx.commit().map_err(sql_error)?;
        Ok(persisted)
    }
    pub fn deployment_follow(&self, name: &str) -> io::Result<Option<Follow>> {
        let canonical = self.deployment(name)?.name;
        let c = self.connection()?;
        rule(&c, &canonical)
    }
    pub fn unfollow_deployment(&self, name: &str) -> io::Result<bool> {
        let canonical = self.deployment(name)?.name;
        remove_follow(&self.connection()?, &canonical)
    }

    pub fn refresh_deployment(&self, name: &str) -> io::Result<Deployment> {
        self.refresh_deployment_with_site(&mut self.connection()?, name, false)
            .map(|(status, _)| status)
    }

    pub(crate) fn refresh_deployment_with_site(
        &self,
        c: &mut Connection,
        name: &str,
        retain_site: bool,
    ) -> io::Result<(Deployment, Option<DeploymentSite>)> {
        let initial = crate::deployment::read(c, name)?;
        let Some(follow) = rule(c, &initial.name)? else {
            return Ok((initial, None));
        };
        let pipeline: ObjectId = follow.pipeline.parse().map_err(io::Error::other)?;
        let coverage = if crate::run_store::version(c)? >= 3 {
            " AND runs.impact IS NULL"
        } else {
            ""
        };
        let query = format!(
            "SELECT ordered_runs.sequence,runs.id,artifact_provenance.artifact
             FROM ordered_runs JOIN runs ON runs.id=ordered_runs.run
             JOIN artifact_provenance ON artifact_provenance.run=runs.id
             WHERE runs.pipeline=?1 AND runs.state='succeeded' AND artifact_provenance.task=?2 AND ordered_runs.sequence>?3{coverage}
             ORDER BY ordered_runs.sequence DESC LIMIT 1"
        );
        let candidate = c
            .query_row(
                &query,
                params![&pipeline.0[..], follow.task, follow.after_run_sequence],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Vec<u8>>(2)?,
                    ))
                },
            )
            .optional();
        // A newly configured rule can exist before the first artifact pool capture.
        let candidate = match candidate {
            Ok(value) => value,
            Err(err) => {
                let exists:bool=c.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='artifact_provenance')",[],|r|r.get(0)).map_err(sql_error)?;
                if exists {
                    return Err(sql_error(err));
                }
                None
            }
        };
        let Some((sequence, run, raw)) = candidate else {
            return Ok((initial, None));
        };
        let artifact = ObjectId(
            raw.try_into()
                .map_err(|_| invalid("invalid follow artifact identity"))?,
        );
        let same = match initial.desired {
            Some(id) => {
                crate::deployment::generation(c, &initial.name, id)?.artifact
                    == artifact.to_string()
            }
            None => false,
        };
        let verified = match initial.spool_budget {
            Some(bytes) if !retain_site || same => {
                // Exact verification is still required, but metadata-only
                // refreshes and equivalent Runs need no extra disk spool.
                SpooledStaticSite::preflight_deployment(self, artifact, bytes).map(|()| None)
            }
            budget => DeploymentSite::load(self, artifact, budget).map(Some),
        };
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let current = crate::deployment::read(&tx, &initial.name)?;
        let advanced = tx
            .execute(
                "UPDATE deployment_follows SET cursor=?1,last_run=?2,problem=?3
             WHERE name=?4 AND cursor=?5 AND pipeline=?6 AND task=?7",
                params![
                    sequence,
                    run,
                    verified.as_ref().err().map(ToString::to_string),
                    initial.name,
                    follow.after_run_sequence,
                    &pipeline.0[..],
                    follow.task
                ],
            )
            .map_err(sql_error)?;
        if advanced != 1
            || initial.desired != current.desired
            || initial.spool_budget != current.spool_budget
        {
            return Ok((current, None));
        }
        let mut next = current;
        let mut promoted = None;
        let mut changed = false;
        if let (false, Ok(site)) = (same, verified) {
            let id = Uuid::new_v4();
            crate::deployment::stage_spool_admission(&tx, &next, id, artifact)?;
            tx.execute(
                "INSERT INTO static_generations VALUES(?1,?2,?3,?4,?5,?6)",
                params![
                    id.to_string(),
                    next.name,
                    &artifact.0[..],
                    next.desired.map(|v| v.to_string()),
                    run,
                    follow.task
                ],
            )
            .map_err(sql_error)?;
            tx.execute(
                "UPDATE deployments SET desired=?1 WHERE name=?2",
                params![id.to_string(), next.name],
            )
            .map_err(sql_error)?;
            next.desired = Some(id);
            promoted = site;
            changed = true;
        }
        tx.commit().map_err(sql_error)?;
        if changed {
            crate::deployment_events::desired_committed(c, &next.name);
        }
        Ok((next, promoted))
    }
}
pub(crate) fn ensure_follow(c: &Connection) -> io::Result<()> {
    ensure_run_sequence(c)?;
    c.execute_batch("CREATE TABLE IF NOT EXISTS deployment_follows(
        name TEXT PRIMARY KEY REFERENCES deployments(name),pipeline BLOB NOT NULL CHECK(length(pipeline)=32),task TEXT NOT NULL,
        cursor INTEGER NOT NULL,last_run TEXT REFERENCES runs(id),problem TEXT
    ) WITHOUT ROWID, STRICT;").map_err(sql_error)
}

pub(crate) fn ensure_run_sequence(c: &Connection) -> io::Result<()> {
    c.execute_batch("CREATE TABLE IF NOT EXISTS ordered_runs(sequence INTEGER PRIMARY KEY,run TEXT NOT NULL UNIQUE REFERENCES runs(id)) STRICT;").map_err(sql_error)
}
fn has_follow_table(c: &Connection) -> io::Result<bool> {
    c.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='deployment_follows')",
        [],
        |r| r.get(0),
    )
    .map_err(sql_error)
}

pub(crate) fn remove_follow(c: &Connection, name: &str) -> io::Result<bool> {
    if !has_follow_table(c)? {
        return Ok(false);
    }
    Ok(
        c.execute("DELETE FROM deployment_follows WHERE name=?1", [name])
            .map_err(sql_error)?
            == 1,
    )
}

fn rule(c: &Connection, name: &str) -> io::Result<Option<Follow>> {
    if !has_follow_table(c)? {
        return Ok(None);
    }
    c.query_row(
        "SELECT pipeline,task,cursor,last_run,problem FROM deployment_follows WHERE name=?1",
        [name],
        |r| {
            Ok((
                r.get::<_, Vec<u8>>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, Option<String>>(4)?,
            ))
        },
    )
    .optional()
    .map_err(sql_error)?
    .map(|(id, task, cursor, last, problem)| {
        Ok(Follow {
            pipeline: ObjectId(
                id.try_into()
                    .map_err(|_| invalid("invalid followed pipeline digest"))?,
            )
            .to_string(),
            task,
            after_run_sequence: cursor,
            last_run: last
                .map(|id| id.parse())
                .transpose()
                .map_err(io::Error::other)?,
            problem,
        })
    })
    .transpose()
}
fn invalid(s: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, s)
}
