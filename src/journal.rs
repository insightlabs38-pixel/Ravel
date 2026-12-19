//! Durable switch intent metadata. The worktree executor consumes this state.
use crate::{
    format::Mode,
    index,
    object::ObjectId,
    operations::{Event, OperationKind, record},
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
    pub applying: bool,
}

impl Repository {
    /// Record checked immutable tips and worktree preconditions before any writes.
    pub fn record_switch_intent(&self, destination: &BranchName) -> io::Result<Uuid> {
        let _worktree = self.lock_worktree(true)?;
        let plan = self.prepare_switch(destination)?;
        #[cfg(windows)]
        self.validate_windows_checkout(&plan)?;
        if plan.changes.is_empty() {
            return invalid("no file changes; use the metadata-only switch");
        }
        self.persist_plan(plan, None)
    }

    #[cfg(any(unix, windows))]
    pub(crate) fn record_advance_intent(
        &self,
        origin: &BranchName,
        old_tip: Option<ObjectId>,
        new_tip: ObjectId,
    ) -> io::Result<Uuid> {
        let _worktree = self.lock_worktree(true)?;
        self.record_advance_locked(origin, old_tip, new_tip, None, None)
    }

    #[cfg(any(unix, windows))]
    pub(crate) fn record_advance_locked(
        &self,
        origin: &BranchName,
        old_tip: Option<ObjectId>,
        new_tip: ObjectId,
        merge: Option<Uuid>,
        reversal: Option<(Uuid, OperationKind)>,
    ) -> io::Result<Uuid> {
        self.record_advance_with(origin, old_tip, new_tip, merge, reversal, None)
    }

    #[cfg(any(unix, windows))]
    pub(crate) fn record_replay_intent(
        &self,
        origin: &BranchName,
        old_tip: Option<ObjectId>,
        new_tip: ObjectId,
        replay: crate::replay::ReplaySource,
        choices: crate::replay::ReplayChoices,
    ) -> io::Result<Uuid> {
        let _worktree = self.lock_worktree(true)?;
        self.record_advance_with(
            origin,
            old_tip,
            new_tip,
            None,
            None,
            Some((replay, choices)),
        )
    }

    #[cfg(any(unix, windows))]
    fn record_advance_with(
        &self,
        origin: &BranchName,
        old_tip: Option<ObjectId>,
        new_tip: ObjectId,
        merge: Option<Uuid>,
        reversal: Option<(Uuid, OperationKind)>,
        replay: Option<(crate::replay::ReplaySource, crate::replay::ReplayChoices)>,
    ) -> io::Result<Uuid> {
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let tx = db.transaction().map_err(sql_error)?;
        if merge.is_some() {
            ensure_file_idle(&tx)?;
        } else {
            ensure_idle(&tx)?;
        }
        if active_branch(&tx)? != *origin || read_branch(&tx, origin)? != old_tip {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "active branch has changed; replan merge",
            ));
        }
        let (index_generation, staged) = index::snapshot(&tx)?;
        if !staged.is_empty() || !index::removals(&tx)?.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "commit or unstage changes before merging",
            ));
        }
        tx.commit().map_err(sql_error)?;
        self.verify_commit_closure(new_tip)?;
        if let Some(old) = old_tip {
            if self.commit_merge_bases(old, new_tip)?.as_slice() != [old] {
                return invalid("new tip is not a descendant of the active branch");
            }
        }
        let changes = crate::transition::between(
            &self.tree_files(old_tip)?,
            &self.tree_files(Some(new_tip))?,
        )?;
        self.preflight_changes(&changes)?;
        let (replay, replay_choices) = match replay {
            Some((source, choices)) => (Some(source), choices),
            None => (None, crate::replay::ReplayChoices::new()),
        };
        let plan = SwitchPlan {
            origin: origin.clone(),
            destination: origin.clone(),
            old_tip,
            new_tip,
            index_generation,
            changes,
            advance: true,
            reversal,
            replay,
            replay_choices,
        };
        #[cfg(windows)]
        self.validate_windows_checkout(&plan)?;
        self.persist_plan(plan, merge)
    }

    fn persist_plan(&self, plan: SwitchPlan, merge: Option<Uuid>) -> io::Result<Uuid> {
        if plan.changes.len() > 1_000_000 {
            return invalid("switch journal exceeds its path budget");
        }
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        if let Some(merge) = merge {
            ensure_file_idle(&tx)?;
            if schema(&tx)?<9 || tx.execute(
                "DELETE FROM merge_draft WHERE operation=?1 AND branch=?2 AND ours=?3 AND generation=?4",
                params![merge.to_string(),plan.origin.as_str(),plan.old_tip.map(|id|id.0.to_vec()),plan.index_generation()],
            ).map_err(sql_error)?!=1 {
                return Err(io::Error::new(io::ErrorKind::WouldBlock,"merge draft or index changed; recheck pending merge"));
            }
        }
        ensure_idle(&tx)?;
        validate_tips(&tx, &plan)?;
        ensure_journal_schema(&tx)?;
        if plan.replay.is_some() {
            if plan.replay_choices.is_empty() {
                crate::replay::ensure_schema(&tx)?;
            } else {
                crate::replay::ensure_choice_schema(&tx)?;
            }
        }
        let operation = merge.unwrap_or_else(Uuid::new_v4);
        if plan.advance {
            migrate_executor(&tx)?;
            if plan.reversal.is_some() {
                crate::operations::ensure_schema(&tx)?;
            }
            if plan.changes.is_empty() {
                crate::refs::install_branch(&tx, &plan.origin, plan.new_tip)?;
                record_completion(&tx, &plan, operation, false)?;
                tx.commit().map_err(sql_error)?;
                return Ok(operation);
            }
        }
        let with_advance = schema(&tx)? >= 8;
        let with_reversal = schema(&tx)? >= 10;
        let (sql, advance) = if with_reversal {
            (
                "INSERT INTO switch_intent(singleton,operation,origin,destination,old_tip,new_tip,index_generation,path_count,advance,related,reversal) VALUES(1,?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                Some(plan.advance),
            )
        } else if with_advance {
            ("INSERT INTO switch_intent(singleton,operation,origin,destination,old_tip,new_tip,index_generation,path_count,advance)
                VALUES(1,?1,?2,?3,?4,?5,?6,?7,?8)", Some(plan.advance))
        } else {
            ("INSERT INTO switch_intent(singleton,operation,origin,destination,old_tip,new_tip,index_generation,path_count)
                VALUES(1,?1,?2,?3,?4,?5,?6,?7)", None)
        };
        let args: [&dyn rusqlite::ToSql; 10] = [
            &operation.to_string(),
            &plan.origin.as_str(),
            &plan.destination.as_str(),
            &plan.old_tip.map(|id| id.0.to_vec()),
            &&plan.new_tip.0[..],
            &plan.index_generation(),
            &plan.changes.len(),
            &advance,
            &plan.reversal.map(|(id, _)| id.to_string()),
            &plan.reversal.map(|(_, kind)| kind as u8),
        ];
        tx.execute(
            sql,
            &args[..if with_reversal {
                10
            } else if with_advance {
                8
            } else {
                7
            }],
        )
        .map_err(sql_error)?;
        if let Some(replay) = plan.replay {
            crate::replay::record_intent(&tx, operation, replay)?;
            crate::replay::store_choices(&tx, operation, &plan.replay_choices, false)?;
        }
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
        read_pending_switch(&tx)
    }

    /// Discard an intent only if filesystem application has not begun.
    pub fn cancel_prepared_switch(&self, operation: Uuid) -> io::Result<bool> {
        let _worktree = self.lock_worktree(true)?;
        #[cfg(any(unix, windows))]
        {
            let Some(pending) = self
                .pending_switch()?
                .filter(|p| p.operation == operation && !p.applying)
            else {
                return Ok(false);
            };
            self.clean_prepared_switch_locked(&pending)?;
        }
        let db = database(&self.info().root.join(".ravel"), false)?;
        if schema(&db)? < 5 {
            return Ok(false);
        }
        let sql = if schema(&db)? >= 6 {
            "DELETE FROM switch_intent WHERE operation=?1 AND applying=0"
        } else {
            "DELETE FROM switch_intent WHERE operation=?1"
        };
        Ok(db
            .execute(sql, [operation.to_string()])
            .map_err(sql_error)?
            == 1)
    }
}

pub(crate) fn read_pending_switch(tx: &Connection) -> io::Result<Option<PendingSwitch>> {
    if schema(tx)? < 5 {
        return Ok(None);
    }
    let select = match schema(tx)? {
        10.. => {
            "SELECT operation,origin,destination,old_tip,new_tip,index_generation,path_count,applying,advance,related,reversal FROM switch_intent WHERE singleton=1"
        }
        8..=9 => {
            "SELECT operation,origin,destination,old_tip,new_tip,index_generation,path_count,applying,advance,NULL,NULL FROM switch_intent WHERE singleton=1"
        }
        6..=7 => {
            "SELECT operation,origin,destination,old_tip,new_tip,index_generation,path_count,applying,0,NULL,NULL FROM switch_intent WHERE singleton=1"
        }
        _ => {
            "SELECT operation,origin,destination,old_tip,new_tip,index_generation,path_count,0,0,NULL,NULL FROM switch_intent WHERE singleton=1"
        }
    };
    let header = tx
        .query_row(select, [], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<Vec<u8>>>(3)?,
                r.get::<_, Vec<u8>>(4)?,
                r.get::<_, i64>(5)?,
                r.get::<_, usize>(6)?,
                r.get::<_, u8>(7)?,
                r.get::<_, u8>(8)?,
                r.get::<_, Option<String>>(9)?,
                r.get::<_, Option<u8>>(10)?,
            ))
        })
        .optional()
        .map_err(sql_error)?;
    let Some((
        operation,
        origin,
        destination,
        old_tip,
        new_tip,
        index_generation,
        path_count,
        phase,
        advance,
        related,
        reversal,
    )) = header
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
    let replay = crate::replay::read_intent(tx, &operation)?;
    let replay_choices = crate::replay::read_choices(tx, &operation, false)?;
    if replay.is_some() && (advance != 1 || related.is_some() || reversal.is_some()) {
        return invalid("replay provenance cannot belong to a switch or reversal");
    }
    Ok(Some(PendingSwitch {
        operation: Uuid::parse_str(&operation).map_err(io::Error::other)?,
        applying: match phase {
            0 => false,
            1 => true,
            _ => return invalid("invalid journal phase"),
        },
        plan: SwitchPlan {
            origin: origin.parse().map_err(io::Error::other)?,
            destination: destination.parse().map_err(io::Error::other)?,
            old_tip: old_tip.map(id).transpose()?,
            new_tip: id(new_tip)?,
            index_generation,
            advance: match advance {
                0 => false,
                1 => true,
                _ => return invalid("invalid ref advancement mode"),
            },
            reversal: match (related, reversal, advance) {
                (None, None, _) => None,
                (Some(id), Some(kind @ (6 | 7)), 1) => Some((
                    Uuid::parse_str(&id).map_err(io::Error::other)?,
                    if kind == 6 {
                        OperationKind::Undo
                    } else {
                        OperationKind::Redo
                    },
                )),
                _ => return invalid("invalid reversal receipt in switch journal"),
            },
            replay,
            replay_choices,
            changes,
        },
    }))
}

pub(crate) fn ensure_journal_schema(tx: &rusqlite::Transaction<'_>) -> io::Result<()> {
    ensure_workspace(tx)?;
    if schema(tx)? < 5 {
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
    Ok(())
}

pub(crate) fn migrate_executor(tx: &rusqlite::Transaction<'_>) -> io::Result<()> {
    if schema(tx)? == 5 {
        tx.execute_batch(
            "ALTER TABLE switch_intent ADD COLUMN applying INTEGER NOT NULL DEFAULT 0 CHECK(applying IN (0,1));
             ALTER TABLE workspace_switches ADD COLUMN operation TEXT;
             CREATE UNIQUE INDEX workspace_switch_operations ON workspace_switches(operation);
             PRAGMA user_version=6;",
        ).map_err(sql_error)?;
    }
    if schema(tx)? == 6 {
        tx.execute_batch(
            "ALTER TABLE workspace_switches ADD COLUMN old_tip BLOB CHECK(old_tip IS NULL OR length(old_tip)=32);
             ALTER TABLE workspace_switches ADD COLUMN cleanup_pending INTEGER NOT NULL DEFAULT 0 CHECK(cleanup_pending IN (0,1));
             PRAGMA user_version=7;",
        ).map_err(sql_error)?;
    }
    if schema(tx)? == 7 {
        tx.execute_batch(
            "ALTER TABLE switch_intent ADD COLUMN advance INTEGER NOT NULL DEFAULT 0 CHECK(advance IN (0,1));
             ALTER TABLE workspace_switches ADD COLUMN advance INTEGER NOT NULL DEFAULT 0 CHECK(advance IN (0,1));
             PRAGMA user_version=8;",
        ).map_err(sql_error)?;
    }
    Ok(())
}

pub(crate) fn ensure_merge_schema(tx: &rusqlite::Transaction<'_>) -> io::Result<()> {
    ensure_journal_schema(tx)?;
    migrate_executor(tx)?;
    if schema(tx)? < 9 {
        tx.execute_batch(
            "CREATE TABLE merge_draft(
                    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
                    operation TEXT NOT NULL UNIQUE, branch TEXT NOT NULL,
                    base BLOB NOT NULL CHECK(length(base)=32),
                    ours BLOB NOT NULL CHECK(length(ours)=32),
                    theirs BLOB NOT NULL CHECK(length(theirs)=32),
                    generation INTEGER NOT NULL CHECK(generation>=0),
                    path_count INTEGER NOT NULL CHECK(path_count BETWEEN 1 AND 1000000)
                 ) STRICT;
                 CREATE TABLE merge_choices(
                    operation TEXT NOT NULL REFERENCES merge_draft(operation) ON DELETE CASCADE,
                    path TEXT NOT NULL,
                    kind INTEGER NOT NULL CHECK(kind BETWEEN 1 AND 4),
                    base BLOB CHECK(base IS NULL OR length(base)=33),
                    ours BLOB CHECK(ours IS NULL OR length(ours)=33),
                    theirs BLOB CHECK(theirs IS NULL OR length(theirs)=33),
                    choice INTEGER CHECK(choice IS NULL OR choice BETWEEN 1 AND 3),
                    PRIMARY KEY(operation,path)
                 ) WITHOUT ROWID, STRICT;
                 PRAGMA user_version=9;",
        )
        .map_err(sql_error)?;
    }
    Ok(())
}

fn record_completion(
    tx: &rusqlite::Transaction<'_>,
    plan: &SwitchPlan,
    operation: Uuid,
    cleanup: bool,
) -> io::Result<()> {
    tx.execute(
        "INSERT INTO workspace_switches(source,destination,tip,operation,old_tip,cleanup_pending,advance) VALUES(?1,?2,?3,?4,?5,?6,?7)",
        params![plan.origin.as_str(),plan.destination.as_str(),&plan.new_tip.0[..],operation.to_string(),
            plan.old_tip.map(|id| id.0.to_vec()),cleanup,plan.advance],
    ).map_err(sql_error)?;
    let (related, kind) = match plan.reversal {
        Some((related, kind)) => (Some(related), kind),
        None if plan.replay.is_some() => (None, OperationKind::Commit),
        None if plan.advance => (None, OperationKind::Merge),
        None => (None, OperationKind::Switch),
    };
    record(
        tx,
        operation,
        Event {
            kind,
            subject: plan.destination.as_str(),
            from_branch: (!plan.advance).then_some(plan.origin.as_str()),
            before: plan.old_tip,
            after: plan.new_tip,
            related,
        },
    )?;
    if let Some(replay) = plan.replay {
        crate::replay::record_completed(tx, operation, replay)?;
        crate::replay::store_choices(tx, operation, &plan.replay_choices, true)?;
    }
    Ok(())
}

#[cfg(any(unix, windows))]
pub(crate) fn begin_apply(repo: &Repository, pending: &PendingSwitch) -> io::Result<()> {
    let mut db = database(&repo.info().root.join(".ravel"), false)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sql_error)?;
    validate_tips(&tx, &pending.plan)?;
    if crate::replay::read_intent(&tx, &pending.operation.to_string())?
        != pending.plan.replay_source()
        || crate::replay::read_choices(&tx, &pending.operation.to_string(), false)?
            != pending.plan.replay_choices
    {
        return invalid("replay source changed since reconciliation");
    }
    migrate_executor(&tx)?;
    if tx
        .execute(
            "UPDATE switch_intent SET applying=1 WHERE operation=?1",
            [pending.operation.to_string()],
        )
        .map_err(sql_error)?
        != 1
    {
        return invalid("switch intent disappeared before application");
    }
    tx.commit().map_err(sql_error)
}

#[cfg(any(unix, windows))]
pub(crate) fn finish_apply(repo: &Repository, pending: &PendingSwitch) -> io::Result<()> {
    let mut db = database(&repo.info().root.join(".ravel"), false)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sql_error)?;
    validate_tips(&tx, &pending.plan)?;
    if crate::replay::read_intent(&tx, &pending.operation.to_string())?
        != pending.plan.replay_source()
        || crate::replay::read_choices(&tx, &pending.operation.to_string(), false)?
            != pending.plan.replay_choices
    {
        return invalid("replay source changed since reconciliation");
    }
    let operation = pending.operation.to_string();
    if tx
        .execute(
            "DELETE FROM switch_intent WHERE operation=?1 AND applying=1",
            [&operation],
        )
        .map_err(sql_error)?
        != 1
    {
        return invalid("applying switch intent disappeared before completion");
    }
    if pending.plan.advance {
        crate::refs::install_branch(&tx, &pending.plan.origin, pending.plan.new_tip)?;
    } else {
        tx.execute(
            "UPDATE workspace SET active_branch=?1 WHERE singleton=1",
            [pending.plan.destination.as_str()],
        )
        .map_err(sql_error)?;
    }
    record_completion(&tx, &pending.plan, pending.operation, true)?;
    tx.commit().map_err(sql_error)
}

#[cfg(any(unix, windows))]
pub(crate) fn switch_completed(repo: &Repository, operation: Uuid) -> io::Result<bool> {
    let c = database(&repo.info().root.join(".ravel"), false)?;
    if schema(&c)? < 6 {
        return Ok(false);
    }
    c.query_row(
        "SELECT EXISTS(SELECT 1 FROM workspace_switches WHERE operation=?1)",
        [operation.to_string()],
        |row| row.get(0),
    )
    .map_err(sql_error)
}

#[cfg(any(unix, windows))]
pub(crate) fn cleanup_tips(
    repo: &Repository,
    operation: Uuid,
) -> io::Result<Option<(Option<ObjectId>, ObjectId)>> {
    let c = database(&repo.info().root.join(".ravel"), false)?;
    if schema(&c)? < 7 {
        return Ok(None);
    }
    c.query_row(
        "SELECT old_tip,tip FROM workspace_switches WHERE operation=?1 AND cleanup_pending=1",
        [operation.to_string()],
        |r| Ok((r.get::<_, Option<Vec<u8>>>(0)?, r.get::<_, Vec<u8>>(1)?)),
    )
    .optional()
    .map_err(sql_error)?
    .map(|(old, new)| Ok((old.map(id).transpose()?, id(new)?)))
    .transpose()
}

#[cfg(any(unix, windows))]
pub(crate) fn finish_cleanup(repo: &Repository, operation: Uuid) -> io::Result<()> {
    let c = database(&repo.info().root.join(".ravel"), false)?;
    c.execute(
        "UPDATE workspace_switches SET cleanup_pending=0 WHERE operation=?1 AND cleanup_pending=1",
        [operation.to_string()],
    )
    .map_err(sql_error)?;
    Ok(())
}

fn validate_tips(tx: &Connection, plan: &SwitchPlan) -> io::Result<()> {
    if active_branch(tx)? != plan.origin
        || read_branch(tx, &plan.origin)? != plan.old_tip
        || if plan.advance {
            plan.destination != plan.origin
        } else {
            read_branch(tx, &plan.destination)? != Some(plan.new_tip)
        }
        || index::existing_generation(tx)? != plan.index_generation()
    {
        return invalid("switch branch or index no longer matches the journal");
    }
    Ok(())
}

pub(crate) fn ensure_idle(c: &Connection) -> io::Result<()> {
    ensure_file_idle(c)?;
    if schema(c)? >= 9
        && c.query_row("SELECT EXISTS(SELECT 1 FROM merge_draft)", [], |row| {
            row.get::<_, bool>(0)
        })
        .map_err(sql_error)?
    {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "workspace has an unresolved merge; use merge --pending",
        ));
    }
    Ok(())
}

pub(crate) fn ensure_file_idle(c: &Connection) -> io::Result<()> {
    if schema(c)? >= 5
        && c.query_row("SELECT EXISTS(SELECT 1 FROM switch_intent)", [], |r| {
            r.get::<_, bool>(0)
        })
        .map_err(sql_error)?
    {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "workspace has a pending switch operation; use switch --pending",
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
