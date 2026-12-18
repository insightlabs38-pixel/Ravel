//! Durable switch intents. This checkpoint records and cancels prepared
//! intents; it does not execute filesystem changes.
use crate::{
    format::Mode,
    index,
    object::ObjectId,
    refs::{BranchName, read_branch},
    repository::{Repository, database, sql_error},
    transition::Transition,
    workspace::{SwitchPlan, active_branch, ensure_workspace, schema},
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::io;
use uuid::Uuid;

#[derive(Debug)]
pub struct PendingSwitch {
    pub operation: Uuid,
    pub plan: SwitchPlan,
}

impl Repository {
    /// Record checked immutable tips and worktree preconditions before any writes.
    pub fn record_switch_intent(&self, destination: &BranchName) -> io::Result<Uuid> {
        let _worktree = self.lock_worktree(true)?;
        let plan = self.prepare_switch(destination)?;
        if plan.changes.is_empty() {
            return invalid("no file changes; use the metadata-only switch");
        }
        if plan.changes.len() > 1_000_000 {
            return invalid("switch journal exceeds its path budget");
        }
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        ensure_idle(&tx)?;
        if active_branch(&tx)? != plan.origin
            || read_branch(&tx, &plan.origin)? != plan.old_tip
            || read_branch(&tx, &plan.destination)? != Some(plan.new_tip)
            || index::existing_generation(&tx)? != plan.index_generation()
        {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "workspace changed after switch preflight",
            ));
        }
        ensure_workspace(&tx)?;
        if schema(&tx)? < 5 {
            tx.execute_batch(
                "CREATE TABLE switch_intent (
                    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
                    operation TEXT NOT NULL UNIQUE, origin TEXT NOT NULL, destination TEXT NOT NULL,
                    old_tip BLOB CHECK(old_tip IS NULL OR length(old_tip)=32),
                    new_tip BLOB NOT NULL CHECK(length(new_tip)=32),
                    index_generation INTEGER NOT NULL CHECK(index_generation>=0),
                    path_count INTEGER NOT NULL CHECK(path_count BETWEEN 1 AND 1000000)
                 ) STRICT;
                 CREATE TABLE switch_paths (
                    operation TEXT NOT NULL REFERENCES switch_intent(operation) ON DELETE CASCADE,
                    position INTEGER NOT NULL CHECK(position>=0), path TEXT NOT NULL,
                    old_mode INTEGER, old_id BLOB, new_mode INTEGER, new_id BLOB,
                    CHECK((old_mode IS NULL AND old_id IS NULL) OR
                          (old_mode IS NOT NULL AND old_mode IN (1,2) AND old_id IS NOT NULL AND length(old_id)=32)),
                    CHECK((new_mode IS NULL AND new_id IS NULL) OR
                          (new_mode IS NOT NULL AND new_mode IN (1,2) AND new_id IS NOT NULL AND length(new_id)=32)),
                    CHECK(old_id IS NOT NULL OR new_id IS NOT NULL),
                    PRIMARY KEY(operation,position), UNIQUE(operation,path)
                 ) WITHOUT ROWID, STRICT;
                 PRAGMA user_version=5;",
            )
            .map_err(sql_error)?;
        }
        let operation = Uuid::new_v4();
        tx.execute(
            "INSERT INTO switch_intent VALUES(1,?1,?2,?3,?4,?5,?6,?7)",
            params![
                operation.to_string(),
                plan.origin.as_str(),
                plan.destination.as_str(),
                plan.old_tip.map(|id| id.0.to_vec()),
                &plan.new_tip.0[..],
                plan.index_generation(),
                plan.changes.len()
            ],
        )
        .map_err(sql_error)?;
        let mut insert = tx
            .prepare("INSERT INTO switch_paths VALUES(?1,?2,?3,?4,?5,?6,?7)")
            .map_err(sql_error)?;
        for (pos, (path, step)) in plan.changes.into_iter().enumerate() {
            let (old, new) = match step {
                Transition::Add { new } => (None, Some(new)),
                Transition::Remove { old } => (Some(old), None),
                Transition::Replace { old, new } => (Some(old), Some(new)),
            };
            insert
                .execute(params![
                    operation.to_string(),
                    pos,
                    path.as_str(),
                    old.map(|v| v.0 as u8),
                    old.map(|v| v.1.0.to_vec()),
                    new.map(|v| v.0 as u8),
                    new.map(|v| v.1.0.to_vec())
                ])
                .map_err(sql_error)?;
        }
        drop(insert);
        tx.commit().map_err(sql_error)?;
        Ok(operation)
    }

    pub fn pending_switch(&self) -> io::Result<Option<PendingSwitch>> {
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let tx = db.transaction().map_err(sql_error)?;
        if schema(&tx)? < 5 {
            return Ok(None);
        }
        let header = tx.query_row(
            "SELECT operation,origin,destination,old_tip,new_tip,index_generation,path_count FROM switch_intent WHERE singleton=1",
            [], |r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,
                r.get::<_,Option<Vec<u8>>>(3)?,r.get::<_,Vec<u8>>(4)?,r.get::<_,i64>(5)?,r.get::<_,usize>(6)?)),
        ).optional().map_err(sql_error)?;
        let Some((operation, origin, destination, old_tip, new_tip, index_generation, path_count)) =
            header
        else {
            return Ok(None);
        };
        let mut query = tx.prepare("SELECT position,path,old_mode,old_id,new_mode,new_id FROM switch_paths WHERE operation=?1 ORDER BY position").map_err(sql_error)?;
        let rows = query
            .query_map([&operation], |r| {
                Ok((
                    r.get::<_, usize>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<u8>>(2)?,
                    r.get::<_, Option<Vec<u8>>>(3)?,
                    r.get::<_, Option<u8>>(4)?,
                    r.get::<_, Option<Vec<u8>>>(5)?,
                ))
            })
            .map_err(sql_error)?;
        let mut changes = Vec::<(crate::path::RepoPath, Transition)>::new();
        for row in rows {
            let (pos, path, om, oi, nm, ni) = row.map_err(sql_error)?;
            let path: crate::path::RepoPath = path.parse().map_err(io::Error::other)?;
            if pos >= path_count
                || pos != changes.len()
                || changes.last().is_some_and(|row| row.0 >= path)
            {
                return invalid("noncanonical switch journal row sequence");
            }
            let action = match (node(om, oi)?, node(nm, ni)?) {
                (None, Some(new)) => Transition::Add { new },
                (Some(old), None) => Transition::Remove { old },
                (Some(old), Some(new)) if old != new => Transition::Replace { old, new },
                _ => return invalid("invalid switch journal transition"),
            };
            changes.push((path, action));
        }
        if path_count == 0 || changes.len() != path_count {
            return invalid("switch journal path count does not match");
        }
        Ok(Some(PendingSwitch {
            operation: Uuid::parse_str(&operation).map_err(io::Error::other)?,
            plan: SwitchPlan {
                origin: origin.parse().map_err(io::Error::other)?,
                destination: destination.parse().map_err(io::Error::other)?,
                old_tip: old_tip.map(id).transpose()?,
                new_tip: id(new_tip)?,
                index_generation,
                changes,
            },
        }))
    }

    /// No filesystem phase exists in this checkpoint, so a matching prepared
    /// intent can be discarded without touching the workspace.
    pub fn cancel_prepared_switch(&self, operation: Uuid) -> io::Result<bool> {
        let _worktree = self.lock_worktree(true)?;
        let db = database(&self.info().root.join(".ravel"), false)?;
        if schema(&db)? < 5 {
            return Ok(false);
        }
        Ok(db
            .execute(
                "DELETE FROM switch_intent WHERE operation=?1",
                [operation.to_string()],
            )
            .map_err(sql_error)?
            == 1)
    }
}

pub(crate) fn ensure_idle(c: &Connection) -> io::Result<()> {
    if schema(c)? >= 5
        && c.query_row("SELECT EXISTS(SELECT 1 FROM switch_intent)", [], |r| {
            r.get::<_, bool>(0)
        })
        .map_err(sql_error)?
    {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "workspace has a pending switch operation",
        ));
    }
    Ok(())
}

fn id(data: Vec<u8>) -> io::Result<ObjectId> {
    data.try_into()
        .map(ObjectId)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid journal object ID"))
}
fn node(mode: Option<u8>, raw: Option<Vec<u8>>) -> io::Result<Option<(Mode, ObjectId)>> {
    match (mode, raw) {
        (None, None) => Ok(None),
        (Some(m @ (1 | 2)), Some(raw)) => Ok(Some((
            Mode::try_from(m).map_err(io::Error::other)?,
            id(raw)?,
        ))),
        _ => invalid("invalid journal file state"),
    }
}
fn invalid<T>(message: &'static str) -> io::Result<T> {
    Err(io::Error::new(io::ErrorKind::InvalidData, message))
}
