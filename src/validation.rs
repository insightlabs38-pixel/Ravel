//! Project publication evidence is tied to exact Snapshot and pipeline IDs,
//! never merely to similar output or a successful unrelated Run.
use crate::{
    object::ObjectId,
    project::Project,
    repository::sql_error,
    run_store::RunStore,
    snapshots::{SnapshotIntent, SnapshotPhase},
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::io;
use uuid::Uuid;

impl Project {
    pub fn attest_snapshot(&self, operation: Uuid, run: Uuid) -> io::Result<()> {
        let intent = self
            .snapshot_intent(operation)?
            .ok_or_else(|| invalid("Snapshot proposal does not exist"))?;
        if intent.phase != SnapshotPhase::Prepared {
            return Err(invalid(
                "only a prepared Snapshot can receive validation evidence",
            ));
        }
        let manifest = self.snapshot_manifest(intent.snapshot.manifest)?.manifest;
        let pipeline = manifest
            .required_pipeline
            .ok_or_else(|| invalid("Snapshot manifest does not require a pipeline"))?;
        let runtime = RunStore::open(&self.info().root.join(crate::project::METADATA), false)?;
        let evidence = runtime.receipt(run)?;
        if evidence.history != intent.snapshot.id.to_string()
            || evidence.content != intent.snapshot.content.to_string()
            || evidence.pipeline != pipeline
            || !evidence.full_coverage
            || evidence.state != "succeeded"
            || evidence.attempts.is_empty()
            || evidence
                .attempts
                .iter()
                .any(|item| item.state != "succeeded")
        {
            return Err(invalid(
                "Run did not pass the required pipeline for this exact Snapshot",
            ));
        }
        let mut db = self.connection()?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let phase: u8 = tx
            .query_row(
                "SELECT phase FROM snapshot_intents WHERE operation=?1",
                [operation.to_string()],
                |r| r.get(0),
            )
            .map_err(sql_error)?;
        if phase != 1 {
            return Err(invalid("Snapshot proposal is no longer prepared"));
        }
        tx.execute_batch("CREATE TABLE IF NOT EXISTS snapshot_validation(
            operation TEXT NOT NULL REFERENCES snapshot_intents(operation),run TEXT NOT NULL,pipeline TEXT NOT NULL,
            history BLOB NOT NULL CHECK(length(history)=32),content BLOB NOT NULL CHECK(length(content)=32),
            PRIMARY KEY(operation,run)
        ) WITHOUT ROWID, STRICT;").map_err(sql_error)?;
        tx.execute(
            "INSERT INTO snapshot_validation VALUES(?1,?2,?3,?4,?5) ON CONFLICT DO NOTHING",
            params![
                operation.to_string(),
                run.to_string(),
                pipeline,
                &intent.snapshot.id.0[..],
                &intent.snapshot.content.0[..]
            ],
        )
        .map_err(sql_error)?;
        tx.commit().map_err(sql_error)
    }
}

pub(crate) fn require(
    c: &Connection,
    intent: &SnapshotIntent,
    pipeline: Option<&str>,
) -> io::Result<()> {
    let Some(pipeline) = pipeline else {
        return Ok(());
    };
    pipeline.parse::<ObjectId>().map_err(io::Error::other)?;
    let exists: bool = c
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='snapshot_validation')",
            [],
            |r| r.get(0),
        )
        .map_err(sql_error)?;
    let matching=exists && c.query_row("SELECT 1 FROM snapshot_validation WHERE operation=?1 AND pipeline=?2 AND history=?3 AND content=?4 LIMIT 1",
        params![intent.operation.to_string(),pipeline,&intent.snapshot.id.0[..],&intent.snapshot.content.0[..]],|r|r.get::<_,u8>(0))
        .optional().map_err(sql_error)?.is_some();
    if !matching {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "Snapshot requires a successful Run for its exact pinned pipeline; attest the Run before publishing",
        ));
    }
    Ok(())
}
fn invalid(s: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, s)
}
