//! Durable switch intent metadata. The worktree executor consumes this state.
use crate::{
    format::Mode,
    index,
    object::ObjectId,
    operations::{Event, OperationKind, record},
    path::RepoPath,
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

#[cfg(any(unix, windows))]
#[derive(Default)]
struct AdvanceEvidence {
    merge: Option<Uuid>,
    reversal: Option<(Uuid, OperationKind)>,
    replay: Option<(crate::replay::ReplaySource, crate::replay::ReplayChoices)>,
    rebase: Option<crate::rebase::BuiltRecipe>,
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
        self.record_advance_with(
            origin,
            old_tip,
            new_tip,
            AdvanceEvidence {
                merge,
                reversal,
                ..AdvanceEvidence::default()
            },
        )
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
            AdvanceEvidence {
                replay: Some((replay, choices)),
                ..AdvanceEvidence::default()
            },
        )
    }

    #[cfg(any(unix, windows))]
    pub(crate) fn record_rebase_intent(
        &self,
        origin: &BranchName,
        old_tip: ObjectId,
        new_tip: ObjectId,
        recipe: crate::rebase::BuiltRecipe,
    ) -> io::Result<Uuid> {
        let _worktree = self.lock_worktree(true)?;
        self.record_advance_with(
            origin,
            Some(old_tip),
            new_tip,
            AdvanceEvidence {
                rebase: Some(recipe),
                ..AdvanceEvidence::default()
            },
        )
    }

    #[cfg(any(unix, windows))]
    fn record_advance_with(
        &self,
        origin: &BranchName,
        old_tip: Option<ObjectId>,
        new_tip: ObjectId,
        evidence: AdvanceEvidence,
    ) -> io::Result<Uuid> {
        let AdvanceEvidence {
            merge,
            reversal,
            replay,
            rebase,
        } = evidence;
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
                "active branch has changed; replan the operation",
            ));
        }
        let (index_generation, staged) = index::snapshot(&tx)?;
        if !staged.is_empty() || !index::removals(&tx)?.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "commit or unstage changes before changing the branch",
            ));
        }
        tx.commit().map_err(sql_error)?;
        let rebase = rebase
            .map(|built| built.into_recipe(old_tip, new_tip))
            .transpose()?;
        if rebase.is_none() {
            self.verify_commit_closure(new_tip)?;
            if let Some(old) = old_tip {
                if self.commit_merge_bases(old, new_tip)?.as_slice() != [old] {
                    return invalid("new tip is not a descendant of the active branch");
                }
            }
        }
        let (replay, replay_choices) = match replay {
            Some((source, choices)) => (Some(source), choices),
            None => (None, crate::replay::ReplayChoices::new()),
        };
        let mut plan = SwitchPlan {
            origin: origin.clone(),
            destination: origin.clone(),
            old_tip,
            new_tip,
            index_generation,
            changes: Vec::new(),
            advance: true,
            stage_remove: false,
            reversal,
            replay,
            replay_choices,
            rebase,
        };
        if let Some((source, kind)) = plan.reversal {
            self.verify_reversal_intent(&plan, source, kind)?;
        }
        plan.changes = plan.derived_changes(self)?;
        self.preflight_changes(&plan.changes, Some(plan.new_tip))?;
        #[cfg(windows)]
        self.validate_windows_checkout(&plan)?;
        self.persist_plan(plan, merge)
    }

    #[cfg(any(unix, windows))]
    pub(crate) fn record_worktree_removal(
        &self,
        paths: Vec<RepoPath>,
    ) -> io::Result<(Uuid, Vec<RepoPath>)> {
        let paths: Vec<_> = paths
            .into_iter()
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        if !(1..=256).contains(&paths.len()) {
            return invalid("worktree removal needs 1–256 explicit tracked paths");
        }
        let _worktree = self.lock_worktree(true)?;
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let tx = db.transaction().map_err(sql_error)?;
        ensure_idle(&tx)?;
        let branch = active_branch(&tx)?;
        let tip = read_branch(&tx, &branch)?
            .ok_or_else(|| io::Error::other("active branch has no commit"))?;
        let (index_generation, staged) = index::snapshot(&tx)?;
        let removed = index::removals(&tx)?;
        tx.commit().map_err(sql_error)?;
        if staged
            .iter()
            .any(|item| paths.binary_search(&item.path).is_ok())
            || removed.iter().any(|path| paths.binary_search(path).is_ok())
        {
            return invalid(
                "a selected path already has staged changes; inspect or unstage it first",
            );
        }
        let root = crate::history::load_commit(self, tip)?.root;
        let mut changes = Vec::with_capacity(paths.len());
        for path in &paths {
            let old = crate::restore::tree_entry(self, root, path)?
                .filter(|(mode, _)| removable_mode(*mode))
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!(
                            "{} is not a supported tracked file or symbolic link",
                            path.as_str()
                        ),
                    )
                })?;
            changes.push((path.clone(), Transition::Remove { old }));
        }
        let plan = SwitchPlan {
            origin: branch.clone(),
            destination: branch,
            old_tip: Some(tip),
            new_tip: tip,
            index_generation,
            changes,
            advance: false,
            stage_remove: true,
            reversal: None,
            replay: None,
            replay_choices: crate::replay::ReplayChoices::new(),
            rebase: None,
        };
        self.validate_worktree_removal(&plan, true)?;
        self.preflight_changes(&plan.changes, None)?;
        #[cfg(windows)]
        self.validate_windows_checkout(&plan)?;
        Ok((self.persist_plan(plan, None)?, paths))
    }

    pub(crate) fn validate_worktree_removal(
        &self,
        plan: &SwitchPlan,
        check_payloads: bool,
    ) -> io::Result<()> {
        let tip = plan
            .old_tip
            .ok_or_else(|| io::Error::other("worktree removal has no committed base"))?;
        if !plan.stage_remove
            || plan.advance
            || plan.origin != plan.destination
            || plan.new_tip != tip
            || plan.replay.is_some()
            || plan.reversal.is_some()
            || plan.rebase.is_some()
            || !(1..=256).contains(&plan.changes.len())
        {
            return invalid("invalid staged-worktree removal plan");
        }
        self.verify_removed_paths(tip, &plan.changes, check_payloads)
    }

    pub(crate) fn verify_removed_paths(
        &self,
        tip: ObjectId,
        changes: &[(RepoPath, Transition)],
        check_payloads: bool,
    ) -> io::Result<()> {
        let root = crate::history::load_commit(self, tip)?.root;
        for (path, action) in changes {
            let Transition::Remove { old } = action else {
                return invalid("worktree removal journal contains a non-removal");
            };
            if !removable_mode(old.0) || crate::restore::tree_entry(self, root, path)? != Some(*old)
            {
                return invalid("worktree removal journal differs from the exact committed file");
            }
            if check_payloads {
                self.pool().verify_blob(old.1)?;
            }
        }
        Ok(())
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
        let has_links = plan.changes.iter().any(|(_, step)| touches_link(step));
        if plan.stage_remove {
            migrate_executor(&tx)?;
            ensure_stage_remove_schema(&tx, has_links)?;
        }
        if plan.replay.is_some() {
            if plan.replay_choices.is_empty() {
                crate::replay::ensure_schema(&tx)?;
            } else {
                crate::replay::ensure_choice_schema(&tx)?;
            }
        }
        if plan.rebase.is_some() {
            crate::rebase::ensure_schema(&tx)?;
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
        if plan.stage_remove {
            // A binary that only knows regular removals must see an ordinary
            // unchanged switch and refuse the nonempty plan before touching
            // the worktree. Do not put a legacy marker on a link removal.
            let marker = if has_links {
                "INSERT INTO stage_remove_link_intent(operation) VALUES(?1)"
            } else {
                "INSERT INTO stage_remove_intent(operation) VALUES(?1)"
            };
            tx.execute(marker, [operation.to_string()])
                .map_err(sql_error)?;
        }
        if let Some(replay) = plan.replay {
            crate::replay::record_intent(&tx, operation, replay)?;
            crate::replay::store_choices(&tx, operation, &plan.replay_choices, false)?;
        }
        if let Some(recipe) = &plan.rebase {
            crate::rebase::write_recipe(&tx, operation, recipe, false)?;
        }
        if has_links {
            ensure_link_path_schema(&tx)?;
        }
        let mut insert = tx
            .prepare("INSERT INTO switch_paths VALUES(?1,?2,?3,?4,?5,?6,?7)")
            .map_err(sql_error)?;
        let mut insert_link = if has_links {
            Some(
                tx.prepare("INSERT INTO switch_link_paths VALUES(?1,?2,?3,?4,?5,?6,?7)")
                    .map_err(sql_error)?,
            )
        } else {
            None
        };
        for (pos, (path, step)) in plan.changes.into_iter().enumerate() {
            let link = touches_link(&step);
            let (old, new) = match step {
                Transition::Add { new } => (None, Some(new)),
                Transition::Remove { old } => (Some(old), None),
                Transition::Replace { old, new } => (Some(old), Some(new)),
            };
            // Link rows live in their own table. A binary that predates it
            // sees a gap or an exact path-count mismatch and refuses recovery.
            let insert = match (link, insert_link.as_mut()) {
                (true, Some(statement)) => statement,
                _ => &mut insert,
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
        drop(insert_link);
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
    let links = link_paths_present(tx)?;
    let mut query = tx
        .prepare(if links {
            "SELECT position,path,old_mode,old_id,new_mode,new_id FROM switch_paths WHERE operation=?1
             UNION ALL
             SELECT position,path,old_mode,old_id,new_mode,new_id FROM switch_link_paths WHERE operation=?1
             ORDER BY position"
        } else {
            "SELECT position,path,old_mode,old_id,new_mode,new_id FROM switch_paths WHERE operation=?1 ORDER BY position"
        })
        .map_err(sql_error)?;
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
        if touches_link(&action) && !cfg!(any(target_os = "linux", target_os = "macos")) {
            return invalid("a native link journal can only be resumed on Linux or macOS");
        }
        changes.push((path, action));
    }
    if path_count == 0 || changes.len() != path_count {
        return invalid("switch journal path count does not match");
    }
    let has_links = changes.iter().any(|(_, step)| touches_link(step));
    let stage_remove = stage_remove_pending(tx, &operation, has_links)?;
    let replay = crate::replay::read_intent(tx, &operation)?;
    let replay_choices = crate::replay::read_choices(tx, &operation, false)?;
    let rebase = crate::rebase::read_intent(tx, &operation)?;
    if replay.is_some() && (advance != 1 || related.is_some() || reversal.is_some()) {
        return invalid("replay provenance cannot belong to a switch or reversal");
    }
    if rebase.is_some()
        && (advance != 1
            || stage_remove
            || replay.is_some()
            || related.is_some()
            || reversal.is_some()
            || origin != destination)
    {
        return invalid("rebase receipt cannot belong to another worktree operation");
    }
    let old_tip = old_tip.map(id).transpose()?;
    let new_tip = id(new_tip)?;
    if let Some(recipe) = &rebase {
        recipe.check_binding(old_tip, new_tip)?;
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
            old_tip,
            new_tip,
            index_generation,
            stage_remove,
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
            rebase,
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

fn ensure_stage_remove_schema(tx: &rusqlite::Transaction<'_>, links: bool) -> io::Result<()> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS stage_remove_intent(
           operation TEXT PRIMARY KEY REFERENCES switch_intent(operation) ON DELETE CASCADE
         ) WITHOUT ROWID, STRICT;
         CREATE TABLE IF NOT EXISTS stage_remove_done(
           operation TEXT PRIMARY KEY REFERENCES workspace_switches(operation) ON DELETE CASCADE,
           path_count INTEGER NOT NULL CHECK(path_count BETWEEN 1 AND 256)
         ) WITHOUT ROWID, STRICT;
         CREATE TABLE IF NOT EXISTS stage_remove_backups(
           operation TEXT NOT NULL REFERENCES stage_remove_done(operation) ON DELETE CASCADE,
           position INTEGER NOT NULL CHECK(position BETWEEN 0 AND 255),
           path TEXT NOT NULL, mode INTEGER NOT NULL CHECK(mode IN (1,2)),
           object_id BLOB NOT NULL CHECK(length(object_id)=32),
           PRIMARY KEY(operation,position), UNIQUE(operation,path)
         ) WITHOUT ROWID, STRICT;",
    )
    .map_err(sql_error)?;
    if links {
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS stage_remove_link_intent(
               operation TEXT PRIMARY KEY REFERENCES switch_intent(operation) ON DELETE CASCADE
             ) WITHOUT ROWID, STRICT;
             CREATE TABLE IF NOT EXISTS stage_remove_link_backups(
               operation TEXT NOT NULL REFERENCES stage_remove_done(operation) ON DELETE CASCADE,
               position INTEGER NOT NULL CHECK(position BETWEEN 0 AND 255),
               path TEXT NOT NULL, mode INTEGER NOT NULL CHECK(mode=4),
               object_id BLOB NOT NULL CHECK(length(object_id)=32),
               PRIMARY KEY(operation,position), UNIQUE(operation,path)
             ) WITHOUT ROWID, STRICT;",
        )
        .map_err(sql_error)?;
    }
    Ok(())
}

fn table_present(db: &Connection, table: &str) -> io::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1)",
        [table],
        |row| row.get(0),
    )
    .map_err(sql_error)
}

fn stage_remove_pending(db: &Connection, op: &str, has_links: bool) -> io::Result<bool> {
    let marker = |name, query| -> io::Result<bool> {
        if !table_present(db, name)? {
            return Ok(false);
        }
        db.query_row(query, [op], |row| row.get(0))
            .map_err(sql_error)
    };
    let normal = marker(
        "stage_remove_intent",
        "SELECT EXISTS(SELECT 1 FROM stage_remove_intent WHERE operation=?1)",
    )?;
    let linked = marker(
        "stage_remove_link_intent",
        "SELECT EXISTS(SELECT 1 FROM stage_remove_link_intent WHERE operation=?1)",
    )?;
    if (normal && has_links) || (linked && !has_links) {
        return invalid("staged removal marker differs from the worktree entry types");
    }
    Ok(normal || linked)
}

fn removable_mode(mode: Mode) -> bool {
    matches!(mode, Mode::File | Mode::Executable)
        || (cfg!(any(target_os = "linux", target_os = "macos")) && mode == Mode::Symlink)
}

#[cfg(any(unix, windows))]
pub(crate) fn stage_remove_cleanup(
    repo: &Repository,
    operation: Uuid,
) -> io::Result<Option<Vec<(RepoPath, Transition)>>> {
    let mut db = database(&repo.info().root.join(".ravel"), false)?;
    let tx = db.transaction().map_err(sql_error)?;
    let table: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='stage_remove_done')",
        [], |row| row.get(0),
    ).map_err(sql_error)?;
    if !table {
        return Ok(None);
    }
    let op = operation.to_string();
    let count: Option<usize> = tx
        .query_row(
            "SELECT path_count FROM stage_remove_done WHERE operation=?1",
            [&op],
            |row| row.get(0),
        )
        .optional()
        .map_err(sql_error)?;
    let Some(count) = count else {
        return Ok(None);
    };
    if !(1..=256).contains(&count) {
        return invalid("invalid completed removal backup count");
    }
    let sql = if table_present(&tx, "stage_remove_link_backups")? {
        "SELECT position,path,mode,object_id FROM stage_remove_backups WHERE operation=?1
         UNION ALL
         SELECT position,path,mode,object_id FROM stage_remove_link_backups WHERE operation=?1
         ORDER BY position"
    } else {
        "SELECT position,path,mode,object_id FROM stage_remove_backups WHERE operation=?1 ORDER BY position"
    };
    let mut q = tx.prepare(sql).map_err(sql_error)?;
    let rows = q
        .query_map([&op], |row| {
            Ok((
                row.get::<_, usize>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, u8>(2)?,
                row.get::<_, Vec<u8>>(3)?,
            ))
        })
        .map_err(sql_error)?;
    let mut paths: Vec<(RepoPath, Transition)> = Vec::with_capacity(count);
    for row in rows {
        let (pos, path, mode, object) = row.map_err(sql_error)?;
        let path: RepoPath = path.parse().map_err(io::Error::other)?;
        if pos != paths.len() || pos >= count || paths.last().is_some_and(|entry| entry.0 >= path) {
            return invalid("invalid completed removal path sequence");
        }
        let old = node(Some(mode), Some(object))?
            .ok_or_else(|| io::Error::other("missing completed removal identity"))?;
        paths.push((path, Transition::Remove { old }));
    }
    if paths.len() != count {
        return invalid("completed removal backup inventory is incomplete");
    }
    Ok(Some(paths))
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
    if plan.stage_remove {
        let operation = operation.to_string();
        tx.execute(
            "INSERT INTO stage_remove_done VALUES(?1,?2)",
            params![operation, plan.changes.len()],
        )
        .map_err(sql_error)?;
        let mut insert = tx
            .prepare("INSERT INTO stage_remove_backups VALUES(?1,?2,?3,?4,?5)")
            .map_err(sql_error)?;
        for (i, (path, step)) in plan.changes.iter().enumerate() {
            let Transition::Remove { old } = step else {
                return invalid("completed removal has an invalid file action");
            };
            let data = params![operation, i, path.as_str(), old.0 as u8, &old.1.0[..]];
            if old.0 == Mode::Symlink {
                tx.execute(
                    "INSERT INTO stage_remove_link_backups VALUES(?1,?2,?3,?4,?5)",
                    data,
                )
                .map_err(sql_error)?;
            } else {
                insert.execute(data).map_err(sql_error)?;
            }
        }
        return Ok(());
    }
    let (related, kind) = match plan.reversal {
        Some((related, kind)) => (Some(related), kind),
        None if plan.replay.is_some() || plan.rebase.is_some() => (None, OperationKind::Commit),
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
    if let Some(recipe) = &plan.rebase {
        crate::rebase::write_recipe(tx, operation, recipe, true)?;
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
    if stage_remove_pending(
        &tx,
        &pending.operation.to_string(),
        pending
            .plan
            .changes
            .iter()
            .any(|(_, step)| touches_link(step)),
    )? != pending.plan.stage_remove
    {
        return invalid("staged worktree removal marker changed during application");
    }
    if crate::replay::read_intent(&tx, &pending.operation.to_string())?
        != pending.plan.replay_source()
        || crate::replay::read_choices(&tx, &pending.operation.to_string(), false)?
            != pending.plan.replay_choices
    {
        return invalid("replay source changed since reconciliation");
    }
    if crate::rebase::read_intent(&tx, &pending.operation.to_string())? != pending.plan.rebase {
        return invalid("rebase receipt changed since reconciliation");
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
    if stage_remove_pending(
        &tx,
        &pending.operation.to_string(),
        pending
            .plan
            .changes
            .iter()
            .any(|(_, step)| touches_link(step)),
    )? != pending.plan.stage_remove
    {
        return invalid("staged worktree removal marker changed during application");
    }
    if crate::replay::read_intent(&tx, &pending.operation.to_string())?
        != pending.plan.replay_source()
        || crate::replay::read_choices(&tx, &pending.operation.to_string(), false)?
            != pending.plan.replay_choices
    {
        return invalid("replay source changed since reconciliation");
    }
    if crate::rebase::read_intent(&tx, &pending.operation.to_string())? != pending.plan.rebase {
        return invalid("rebase receipt changed since reconciliation");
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
    if pending.plan.stage_remove {
        index::migrate(&tx)?;
        for (path, step) in &pending.plan.changes {
            if !matches!(step, Transition::Remove { .. }) {
                return invalid("staged worktree removal contains an invalid action");
            }
            tx.execute(
                "INSERT INTO staged_removals(path) VALUES(?1)",
                [path.as_str()],
            )
            .map_err(sql_error)?;
        }
        index::bump(&tx)?;
    } else if pending.plan.advance {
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
    let mut c = database(&repo.info().root.join(".ravel"), false)?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sql_error)?;
    let op = operation.to_string();
    tx.execute(
        "UPDATE workspace_switches SET cleanup_pending=0 WHERE operation=?1 AND cleanup_pending=1",
        [&op],
    )
    .map_err(sql_error)?;
    let table: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='stage_remove_backups')",
        [], |row| row.get(0),
    ).map_err(sql_error)?;
    if table {
        tx.execute("DELETE FROM stage_remove_backups WHERE operation=?1", [&op])
            .map_err(sql_error)?;
    }
    if table_present(&tx, "stage_remove_link_backups")? {
        tx.execute(
            "DELETE FROM stage_remove_link_backups WHERE operation=?1",
            [&op],
        )
        .map_err(sql_error)?;
    }
    tx.commit().map_err(sql_error)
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
fn touches_link(step: &Transition) -> bool {
    let (old, new) = match step {
        Transition::Add { new } => (None, Some(new)),
        Transition::Remove { old } => (Some(old), None),
        Transition::Replace { old, new } => (Some(old), Some(new)),
    };
    [old, new]
        .into_iter()
        .flatten()
        .any(|(mode, _)| *mode == Mode::Symlink)
}

/// Rows that create, replace or remove a checked native link (Linux and
/// macOS). The table is additive, like the staged-removal tables: it needs
/// no schema version, and only a journal that contains a link uses it.
fn ensure_link_path_schema(tx: &rusqlite::Transaction<'_>) -> io::Result<()> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS switch_link_paths (
            operation TEXT NOT NULL REFERENCES switch_intent(operation) ON DELETE CASCADE,
            position INTEGER NOT NULL CHECK(position>=0), path TEXT NOT NULL,
            old_mode INTEGER, old_id BLOB, new_mode INTEGER, new_id BLOB,
            CHECK((old_mode IS NULL AND old_id IS NULL) OR
                  (old_mode IS NOT NULL AND old_mode IN (1,2,4) AND old_id IS NOT NULL AND length(old_id)=32)),
            CHECK((new_mode IS NULL AND new_id IS NULL) OR
                  (new_mode IS NOT NULL AND new_mode IN (1,2,4) AND new_id IS NOT NULL AND length(new_id)=32)),
            CHECK(COALESCE(old_mode=4,0) OR COALESCE(new_mode=4,0)),
            PRIMARY KEY(operation,position), UNIQUE(operation,path)
         ) WITHOUT ROWID, STRICT;",
    )
    .map_err(sql_error)
}

fn link_paths_present(db: &Connection) -> io::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='switch_link_paths')",
        [],
        |row| row.get(0),
    )
    .map_err(sql_error)
}

fn node(mode: Option<u8>, raw: Option<Vec<u8>>) -> io::Result<Option<(Mode, ObjectId)>> {
    match (mode, raw) {
        (None, None) => Ok(None),
        (Some(m @ (1 | 2 | 4)), Some(raw)) => Ok(Some((
            Mode::try_from(m).map_err(io::Error::other)?,
            id(raw)?,
        ))),
        _ => invalid("invalid journal file state"),
    }
}
fn invalid<T>(message: &'static str) -> io::Result<T> {
    Err(io::Error::new(io::ErrorKind::InvalidData, message))
}
