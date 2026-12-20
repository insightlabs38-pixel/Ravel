use super::{RunReceipt, RunStore, version};
use crate::{object::ObjectId, repository::sql_error};
use rusqlite::Connection;
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};
use uuid::Uuid;

#[derive(Debug, Serialize)]
pub struct RunComparison {
    pub before: Uuid,
    pub after: Uuid,
    pub same_history: bool,
    pub same_content: bool,
    pub same_pipeline: bool,
    pub same_configuration: bool,
    pub same_projected_inputs: bool,
    pub same_recorded_coverage: bool,
    pub same_run_origin: bool,
    pub before_full_coverage: bool,
    pub after_full_coverage: bool,
    pub before_state: String,
    pub after_state: String,
    pub unchanged_attempts: usize,
    pub changed_attempts: Vec<AttemptChange>,
}

#[derive(Debug, Serialize)]
pub struct AttemptChange {
    pub task: String,
    pub attempt: u32,
    pub before: Option<RecordedAttempt>,
    pub after: Option<RecordedAttempt>,
}

#[derive(Debug, Eq, PartialEq, Serialize)]
pub struct RecordedAttempt {
    pub state: String,
    pub exit_code: Option<i32>,
    pub reason: Option<String>,
    pub recorded_artifact: Option<String>,
    pub replay_producer: Option<Uuid>,
    pub replay_source_project: Option<Uuid>,
    pub replay_action: Option<String>,
    pub replay_statement: Option<String>,
    pub replay_signer: Option<String>,
}

impl RunStore {
    /// Compare committed receipts and recorded artifact identities under one
    /// read snapshot. This does not read payloads or confer validation.
    pub fn compare_runs(&self, before: Uuid, after: Uuid) -> io::Result<RunComparison> {
        let mut db = self.connection()?;
        let tx = db.transaction().map_err(sql_error)?;
        let schema = version(&tx)?;
        let mut left = Self::receipt_in(&tx, schema, before)?;
        let mut right = Self::receipt_in(&tx, schema, after)?;
        let read_artifacts: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='artifact_provenance')",
            [], |row| row.get(0),
        ).map_err(sql_error)?;
        let mut a = attempts(&tx, &mut left, read_artifacts)?;
        let mut b = attempts(&tx, &mut right, read_artifacts)?;
        let keys: BTreeSet<_> = a.keys().chain(b.keys()).cloned().collect();
        let mut unchanged_attempts = 0;
        let mut changed_attempts = Vec::new();
        for (task, attempt) in keys {
            let a = a.remove(&(task.clone(), attempt));
            let b = b.remove(&(task.clone(), attempt));
            if a == b {
                unchanged_attempts += 1;
            } else {
                changed_attempts.push(AttemptChange {
                    task,
                    attempt,
                    before: a,
                    after: b,
                });
            }
        }
        let same_recorded_coverage =
            left.full_coverage == right.full_coverage && left.impact == right.impact;
        let same_run_origin = left.cache_of == right.cache_of && left.retry_of == right.retry_of;
        Ok(RunComparison {
            before,
            after,
            same_history: left.history == right.history,
            same_content: left.content == right.content,
            same_pipeline: left.pipeline == right.pipeline,
            same_configuration: left.config == right.config,
            same_projected_inputs: left.projected_inputs == right.projected_inputs,
            same_recorded_coverage,
            same_run_origin,
            before_full_coverage: left.full_coverage,
            after_full_coverage: right.full_coverage,
            before_state: left.state,
            after_state: right.state,
            unchanged_attempts,
            changed_attempts,
        })
    }
}

type Attempts = BTreeMap<(String, u32), RecordedAttempt>;

fn attempts(
    c: &Connection,
    receipt: &mut RunReceipt,
    read_artifacts: bool,
) -> io::Result<Attempts> {
    let mut values = Attempts::new();
    for attempt in receipt.attempts.drain(..) {
        values.insert(
            (attempt.task, attempt.attempt),
            RecordedAttempt {
                state: attempt.state,
                exit_code: attempt.exit_code,
                reason: attempt.reason,
                recorded_artifact: None,
                replay_producer: None,
                replay_source_project: None,
                replay_action: None,
                replay_statement: None,
                replay_signer: None,
            },
        );
    }
    let unknown = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "Run output refers to an unknown attempt",
        )
    };
    for replay in receipt.task_replays.drain(..) {
        let record = values.get_mut(&(replay.task, 1)).ok_or_else(unknown)?;
        record.replay_producer = Some(replay.producer);
        record.replay_source_project = replay.producer_project;
        record.replay_action = Some(replay.action);
        if let Some(capsule) = replay.capsule {
            record.replay_statement = Some(capsule.statement);
            record.replay_signer = Some(capsule.signer);
        }
    }
    if read_artifacts {
        let mut statement = c.prepare_cached(
            "SELECT task,attempt,artifact FROM artifact_provenance WHERE run=?1 ORDER BY task,attempt",
        ).map_err(sql_error)?;
        let mut rows = statement
            .query([receipt.id.to_string()])
            .map_err(sql_error)?;
        while let Some(row) = rows.next().map_err(sql_error)? {
            let task: String = row.get(0).map_err(sql_error)?;
            let attempt: u32 = row.get(1).map_err(sql_error)?;
            let digest: Vec<u8> = row.get(2).map_err(sql_error)?;
            let key = ObjectId(digest.try_into().map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "invalid recorded artifact ID")
            })?);
            let record = values.get_mut(&(task, attempt)).ok_or_else(unknown)?;
            if record.recorded_artifact.replace(key.to_string()).is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "duplicate attempt artifact",
                ));
            }
        }
    }
    Ok(values)
}
