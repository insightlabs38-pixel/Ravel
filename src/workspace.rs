//! Workspace state is independent of the repository's default branch.
use crate::{
    format::{Kind, MetadataObject},
    index,
    object::ObjectId,
    refs::{BranchName, read_branch},
    repository::{Repository, database, sql_error},
};
use crate::{path::RepoPath, transition::Transition};
#[cfg(windows)]
use cap_fs_ext::MetadataExt;
use cap_std::{ambient_authority, fs::Dir};
use rusqlite::{Connection, TransactionBehavior};
use std::io;
use std::path::PathBuf;

pub(crate) fn active_branch(c: &Connection) -> io::Result<BranchName> {
    match schema(c)? {
        1..=3 => "main".parse().map_err(io::Error::other),
        4..=crate::repository::MAX_REPOSITORY_SCHEMA => {
            let name: String = c
                .query_row(
                    "SELECT active_branch FROM workspace WHERE singleton=1",
                    [],
                    |r| r.get(0),
                )
                .map_err(sql_error)?;
            name.parse().map_err(io::Error::other)
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unknown workspace schema",
        )),
    }
}
pub(crate) fn schema(c: &Connection) -> io::Result<u32> {
    c.query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(sql_error)
}

#[derive(Debug)]
pub struct SwitchPlan {
    pub origin: BranchName,
    pub destination: BranchName,
    pub old_tip: Option<ObjectId>,
    pub new_tip: ObjectId,
    pub(crate) index_generation: i64,
    pub(crate) advance: bool,
    pub(crate) stage_remove: bool,
    pub(crate) reversal: Option<(uuid::Uuid, crate::operations::OperationKind)>,
    pub(crate) replay: Option<crate::replay::ReplaySource>,
    pub(crate) replay_choices: crate::replay::ReplayChoices,
    pub(crate) rebase: Option<crate::rebase::Recipe>,
    pub changes: Vec<(RepoPath, Transition)>,
}

impl SwitchPlan {
    pub fn reversal_kind(&self) -> Option<crate::operations::OperationKind> {
        self.reversal.map(|(_, kind)| kind)
    }

    pub fn replay_source(&self) -> Option<crate::replay::ReplaySource> {
        self.replay
    }

    pub fn replay_choices(&self) -> &crate::replay::ReplayChoices {
        &self.replay_choices
    }

    pub fn rebase_recipe(&self) -> Option<&crate::rebase::Recipe> {
        self.rebase.as_ref()
    }

    pub fn stages_worktree_removal(&self) -> bool {
        self.stage_remove
    }

    pub fn advances_branch(&self) -> bool {
        self.advance
    }

    fn allows_topology(&self) -> bool {
        // Ordinary switches change branch name; ordinary merges and pulls
        // instead advance the active branch. Specialized reversal groups
        // also bind a recorded operation and do not allow leaf aliases.
        let ordinary_target = if self.advance {
            self.origin == self.destination
        } else {
            self.origin != self.destination
        };
        ordinary_target
            && !self.stage_remove
            && self.reversal.is_none()
            && self.replay.is_none()
            && self.rebase.is_none()
    }

    /// Derive the permitted rows from immutable trees, using the same
    /// operation-specific topology rules for recovery and read-only audit.
    pub(crate) fn derived_changes(
        &self,
        repo: &Repository,
    ) -> io::Result<Vec<(RepoPath, Transition)>> {
        let planner = if self.reversal.is_some()
            && self.advance
            && self.origin == self.destination
            && !self.stage_remove
            && self.replay.is_none()
            && self.rebase.is_none()
        {
            crate::transition::reversal_between
        } else if self.allows_topology() {
            crate::transition::checkout_between
        } else {
            crate::transition::worktree_between
        };
        planner(
            &repo.tree_files(self.old_tip)?,
            &repo.tree_files(Some(self.new_tip))?,
        )
    }

    pub fn index_generation(&self) -> i64 {
        self.index_generation
    }
}

impl Repository {
    pub fn current_branch(&self) -> io::Result<BranchName> {
        active_branch(&database(&self.info().root.join(".ravel"), false)?)
    }

    /// Describe the committed paths that differ. Neither index nor
    /// filesystem is changed; this is not yet a worktree cleanliness check.
    pub fn plan_switch(
        &self,
        dest: &BranchName,
    ) -> io::Result<Vec<(crate::path::RepoPath, crate::transition::Transition)>> {
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let snapshot = db.transaction().map_err(sql_error)?;
        let from = active_branch(&snapshot)?;
        let old = read_branch(&snapshot, &from)?;
        let new = read_branch(&snapshot, dest)?.ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "target branch has no commit")
        })?;
        snapshot.commit().map_err(sql_error)?;
        crate::transition::checkout_between(&self.tree_files(old)?, &self.tree_files(Some(new))?)
    }

    /// Check initial filesystem preconditions without creating, replacing, or
    /// deleting a path. A future journal still needs to recheck at application.
    pub fn prepare_switch(&self, dest: &BranchName) -> io::Result<SwitchPlan> {
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let read = db.transaction().map_err(sql_error)?;
        let origin = active_branch(&read)?;
        let old_tip = read_branch(&read, &origin)?;
        let new_tip = read_branch(&read, dest)?.ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "target branch has no commit")
        })?;
        let (index_generation, additions) = index::snapshot(&read)?;
        if !additions.is_empty() || !index::removals(&read)?.is_empty() {
            return Err(conflict(
                "unstage or commit pending changes before preparing a switch",
            ));
        }
        read.commit().map_err(sql_error)?;
        let changes = crate::transition::checkout_between(
            &self.tree_files(old_tip)?,
            &self.tree_files(Some(new_tip))?,
        )?;
        self.preflight_changes(&changes, Some(new_tip))?;
        Ok(SwitchPlan {
            origin,
            destination: dest.clone(),
            old_tip,
            new_tip,
            index_generation,
            advance: false,
            stage_remove: false,
            reversal: None,
            replay: None,
            replay_choices: crate::replay::ReplayChoices::new(),
            rebase: None,
            changes,
        })
    }

    pub(crate) fn preflight_changes(
        &self,
        changes: &[(RepoPath, Transition)],
        destination: Option<ObjectId>,
    ) -> io::Result<()> {
        if changes.iter().any(|(_, step)| {
            matches!(step, Transition::Add { new } | Transition::Replace { new, .. }
                if new.0 == crate::format::Mode::Symlink)
        }) {
            let destination = destination
                .ok_or_else(|| conflict("a link transition needs its destination tree"))?;
            crate::checkout::links::validate_planned_links(
                self,
                &self.tree_files(Some(destination))?,
                changes,
            )?;
        }
        let root = Dir::open_ambient_dir(&self.info().root, ambient_authority())?;
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        let expansions = crate::checkout::topology::Groups::from_rows(changes)?;
        #[cfg(windows)]
        let case_leaves = crate::checkout::case_leaf::Groups::from_rows(changes)?;
        #[cfg(windows)]
        let device = root.dir_metadata()?.dev();
        #[cfg(windows)]
        let mut spelling = crate::checkout::WindowsSpelling::new();
        for (position, (path, step)) in changes.iter().enumerate() {
            #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
            let _ = position;
            #[cfg(windows)]
            {
                if case_leaves.skip(position) {
                    continue;
                }
                if let Some(group) = case_leaves.at(position) {
                    group.preflight(self, &root, device, &mut spelling)?;
                    continue;
                }
            }
            match step {
                Transition::Add { new } => {
                    self.pool().verify_blob(new.1)?;
                    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                    {
                        if let Some(group) = expansions.anchor(position) {
                            if group.collapses() {
                                if !group.check_initial_directory(&root, path)? {
                                    return Err(conflict(
                                        "directory to file would leave unknown or changed worktree entries",
                                    ));
                                }
                                continue;
                            }
                        }
                        if expansions.is_member(position) {
                            continue;
                        }
                    }
                    if let Err(error) = verify_absent(&root, path) {
                        if error.kind() != io::ErrorKind::WouldBlock
                            || !converged(&root, path, *new)?
                        {
                            return Err(error);
                        }
                    }
                }
                Transition::Remove { old } => verify_working(&root, path, *old)?,
                Transition::Replace { old, new } => {
                    if let Err(error) = verify_working(&root, path, *old) {
                        if error.kind() != io::ErrorKind::WouldBlock
                            || !converged(&root, path, *new)?
                        {
                            return Err(error);
                        }
                    }
                    self.pool().verify_blob(new.1)?;
                }
            }
        }
        Ok(())
    }

    /// Read one edited resolution from the real anchored worktree. An
    /// ancestor alias or a replacement during the read is not a resolution.
    pub fn read_working_merge_resolution(&self, path: &RepoPath) -> io::Result<Vec<u8>> {
        let root = Dir::open_ambient_dir(&self.info().root, ambient_authority())?;
        let (parent, leaf) = path
            .as_str()
            .rsplit_once('/')
            .unwrap_or(("", path.as_str()));
        let directory = if parent.is_empty() {
            root
        } else {
            crate::restore::open_parent(root, parent)?
        };
        let leaf = std::path::Path::new(leaf);
        let mut file = crate::io::open_regular_at(&directory, leaf)?;
        let initial = file.metadata()?;
        let identity = same_file::Handle::from_file(file.try_clone()?)?;
        let data = crate::io::read_bounded(&mut file, 8 << 20)?;
        let after = file.metadata()?;
        let now = crate::io::open_regular_at(&directory, leaf)?;
        if same_file::Handle::from_file(now)? != identity
            || initial.len() != data.len() as u64
            || initial.len() != after.len()
            || initial.modified()? != after.modified()?
        {
            return Err(conflict("working resolution changed during inspection"));
        }
        Ok(data)
    }

    /// Until divergent checkout is journaled, only identical-tree switching
    /// is allowed. No workspace file is rewritten, even if it has local edits.
    pub fn switch_identical(&self, dest: &BranchName) -> io::Result<bool> {
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let read = db.transaction().map_err(sql_error)?;
        let origin = active_branch(&read)?;
        if origin == *dest {
            return Ok(false);
        }
        let old = read_branch(&read, &origin)?;
        let new = read_branch(&read, dest)?.ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "target branch has no commit")
        })?;
        let (clock, staged) = index::snapshot(&read)?;
        if !staged.is_empty() || !index::removals(&read)?.is_empty() {
            return Err(conflict(
                "unstage or commit pending changes before switching",
            ));
        }
        read.commit().map_err(sql_error)?;
        let identical = match old {
            Some(id) => tree_id(self, id)? == tree_id(self, new)?,
            None => self.tree_files(Some(new))?.is_empty(),
        };
        if !identical {
            return Err(conflict(
                "branch trees differ; a journaled checkout is required",
            ));
        }
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        if active_branch(&tx)? != origin
            || read_branch(&tx, &origin)? != old
            || read_branch(&tx, dest)? != Some(new)
            || index::existing_generation(&tx)? != clock
        {
            return Err(conflict(
                "workspace, branch tips, or index changed before switching",
            ));
        }
        crate::journal::ensure_idle(&tx)?;
        ensure_workspace(&tx)?;
        tx.execute(
            "UPDATE workspace SET active_branch=?1 WHERE singleton=1",
            [dest.as_str()],
        )
        .map_err(sql_error)?;
        tx.execute(
            "INSERT INTO workspace_switches(source,destination,tip) VALUES(?1,?2,?3)",
            rusqlite::params![origin.as_str(), dest.as_str(), &new.0[..]],
        )
        .map_err(sql_error)?;
        crate::operations::record(
            &tx,
            uuid::Uuid::new_v4(),
            crate::operations::Event {
                kind: crate::operations::OperationKind::Switch,
                subject: dest.as_str(),
                from_branch: Some(origin.as_str()),
                before: old,
                after: new,
                related: None,
            },
        )?;
        tx.commit().map_err(sql_error)?;
        Ok(true)
    }
}
pub(crate) fn ensure_workspace(tx: &rusqlite::Transaction<'_>) -> io::Result<()> {
    index::migrate(tx)?;
    if schema(tx)? < 4 {
        tx.execute_batch(
                "CREATE TABLE workspace(singleton INTEGER PRIMARY KEY CHECK(singleton=1),active_branch TEXT NOT NULL) STRICT;
                 INSERT INTO workspace VALUES(1,'main');
                 CREATE TABLE workspace_switches(
                     sequence INTEGER PRIMARY KEY, source TEXT NOT NULL, destination TEXT NOT NULL,
                     tip BLOB NOT NULL CHECK(length(tip)=32)
                 ) STRICT;
                 PRAGMA user_version=4;",
            ).map_err(sql_error)?;
    }
    Ok(())
}

fn tree_id(repo: &Repository, id: ObjectId) -> io::Result<ObjectId> {
    match repo.pool().get_metadata(id, Kind::Commit)? {
        MetadataObject::Commit(commit) => Ok(commit.root),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "branch tip is not a Commit",
        )),
    }
}
fn conflict(why: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::WouldBlock, why)
}

fn verify_working(
    root: &Dir,
    path: &RepoPath,
    expected: (crate::format::Mode, ObjectId),
) -> io::Result<()> {
    if crate::status::compare_entry(root, path, expected)?.is_some() {
        Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            format!(
                "{} has local changes or an incompatible working entry",
                path.as_str()
            ),
        ))
    } else {
        Ok(())
    }
}

/// The working entry already has the destination mode and bytes.
fn converged(
    root: &Dir,
    path: &RepoPath,
    new: (crate::format::Mode, ObjectId),
) -> io::Result<bool> {
    match crate::status::compare_entry(root, path, new) {
        Ok(change) => Ok(change.is_none()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn verify_absent(root: &Dir, path: &RepoPath) -> io::Result<()> {
    let mut prefix = PathBuf::new();
    let mut parts = path.as_str().split('/').peekable();
    while let Some(part) = parts.next() {
        prefix.push(part);
        match root.symlink_metadata(&prefix) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err),
            Ok(meta) if parts.peek().is_some() && meta.is_dir() => (),
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    format!(
                        "{} would collide with an existing working entry",
                        path.as_str()
                    ),
                ));
            }
        }
    }
    Ok(())
}
