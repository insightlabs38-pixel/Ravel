//! Provider-independent Run and attempt ownership transactions.
use crate::{
    pipeline::PipelinePlan,
    run_store::{RunScope, RunStore},
};
use rusqlite::{TransactionBehavior, params};
use std::{
    fs::{self, File},
    io::{self, Write},
    path::PathBuf,
};
use uuid::Uuid;

pub(crate) const OWNED_LAUNCH: &[u8; 16] = b"ravel-run-owner1";

impl RunStore {
    pub(crate) fn begin_owned_execution(
        &self,
        plan: &PipelinePlan,
        scope: RunScope<'_>,
        retry_of: Option<Uuid>,
        watch: Option<crate::object::ObjectId>,
    ) -> io::Result<(Uuid, PathBuf, File)> {
        let id = Uuid::new_v4();
        let run = self.root().join(id.to_string());
        let mut c = self.connection()?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(crate::repository::sql_error)?;
        Self::insert_execution(&tx, id, plan, scope, retry_of)?;
        if let Some(rule) = watch {
            tx.execute(
                "INSERT INTO project_watch_runs(rule,history,run) VALUES(?1,?2,?3)",
                params![&rule.0[..], &plan.history.0[..], id.to_string()],
            )
            .map_err(crate::repository::sql_error)?;
        }
        // No reader can see a planned execution before its owner is locked.
        fs::create_dir(&run)?;
        let mut lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(run.join("owner.lock"))?;
        fs2::FileExt::try_lock_exclusive(&lock)?;
        lock.write_all(OWNED_LAUNCH)?;
        lock.sync_all()?;
        crate::io::sync_directory(&run)?;
        crate::io::sync_directory(self.root())?;
        tx.commit().map_err(crate::repository::sql_error)?;
        Ok((id, run, lock))
    }
}

pub(crate) fn attempt(
    c: &rusqlite::Connection,
    id: Uuid,
    task: &str,
    prior: &str,
    state: &str,
    code: Option<i32>,
    reason: Option<&str>,
) -> io::Result<()> {
    if c.execute("UPDATE attempts SET state=?1,exit_code=?2,reason=?3 WHERE run=?4 AND task=?5 AND attempt=1 AND state=?6",
        params![state,code,reason,id.to_string(),task,prior]).map_err(crate::repository::sql_error)?!=1{
        return Err(io::Error::other("Run attempt state changed"));
    }
    Ok(())
}
pub(crate) fn finish(
    store: &RunStore,
    id: Uuid,
    state: &str,
    reason: Option<&str>,
) -> io::Result<()> {
    finish_from(store, id, "running", state, reason)
}
pub(crate) fn finish_from(
    store: &RunStore,
    id: Uuid,
    prior: &str,
    state: &str,
    reason: Option<&str>,
) -> io::Result<()> {
    let mut c = store.connection()?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(crate::repository::sql_error)?;
    let task_state = match state {
        "interrupted" => "interrupted",
        "cancelled" => "cancelled",
        _ => "blocked",
    };
    tx.execute(
        "UPDATE attempts SET state=?1,reason=?2 WHERE run=?3 AND state IN ('queued','running')",
        params![task_state, reason, id.to_string()],
    )
    .map_err(crate::repository::sql_error)?;
    if tx
        .execute(
            "UPDATE runs SET state=?1 WHERE id=?2 AND state=?3",
            params![state, id.to_string(), prior],
        )
        .map_err(crate::repository::sql_error)?
        != 1
    {
        return Err(io::Error::other("Run terminal state changed"));
    }
    tx.commit().map_err(crate::repository::sql_error)?;
    if state == "succeeded" {
        crate::deployment_events::run_committed(&c, id);
    }
    Ok(())
}
