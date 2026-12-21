//! Roll a frozen, verified file plan forward using private same-volume backups.
use crate::{
    format::Mode,
    journal::{
        PendingSwitch, begin_apply, cleanup_tips, finish_apply, finish_cleanup,
        stage_remove_cleanup, switch_completed,
    },
    object::ObjectId,
    path::RepoPath,
    repository::Repository,
    restore::{open_directory, open_parent},
    status::compare_entry,
    transition::{Endpoint, Forward, Transition, roll_forward},
};
#[cfg(windows)]
use cap_fs_ext::{FollowSymlinks, MetadataExt, OpenOptionsFollowExt};
#[cfg(unix)]
use cap_std::fs::{DirBuilderExt, MetadataExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, DirBuilder, OpenOptions},
};
use std::io;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use uuid::Uuid;

#[cfg(windows)]
pub(crate) mod case_leaf;
pub(crate) mod links;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub(crate) mod topology;

type FileState = (Mode, ObjectId);

impl Repository {
    #[cfg(windows)]
    pub(crate) fn validate_windows_checkout(
        &self,
        plan: &crate::workspace::SwitchPlan,
    ) -> io::Result<()> {
        let root = Dir::open_ambient_dir(&self.info().root, ambient_authority())?;
        let device = root.dir_metadata()?.dev();
        let mut spelling = WindowsSpelling::new();
        let groups = topology::Groups::from_rows(&plan.changes)?;
        let case_leaves = case_leaf::Groups::from_rows(&plan.changes)?;
        for (position, (path, step)) in plan.changes.iter().enumerate() {
            let (old, new) = match *step {
                Transition::Add { new } => (None, Some(new)),
                Transition::Remove { old } => (Some(old), None),
                Transition::Replace { old, new } => (Some(old), Some(new)),
            };
            if old
                .into_iter()
                .chain(new)
                .any(|state| !matches!(state.0, Mode::File | Mode::Executable))
            {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "Windows writable checkout only supports ordinary regular files",
                ));
            }
            if case_leaves.skip(position) {
                continue;
            }
            if let Some(group) = case_leaves.at(position) {
                group.check_parent(&root, device, &mut spelling)?;
                continue;
            }
            // Check the anchor even after a cut when its old shape has moved.
            // The exact inventory of an existing directory shape is checked
            // by the journal group, not by resolving children under a file.
            if !groups.is_member(position) {
                windows_exact_path(&root, path, device, &mut spelling)?;
            }
        }
        Ok(())
    }

    /// Remove only exact clean tracked files, and durably stage their removals.
    pub fn remove_clean_worktree_files(
        &self,
        paths: Vec<RepoPath>,
    ) -> io::Result<(Uuid, Vec<RepoPath>)> {
        let (operation, paths) = self.record_worktree_removal(paths)?;
        self.apply_pending_switch(operation).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("file removal {operation} is pending; use switch --pending: {error}"),
            )
        })?;
        Ok((operation, paths))
    }

    /// Finish the exact planned operation. An unexpected working file stops
    /// recovery without discarding the journal or the operation's backups.
    pub fn apply_pending_switch(&self, operation: Uuid) -> io::Result<()> {
        self.apply_switch_with(operation, |_, _| {})
    }

    fn apply_switch_with(
        &self,
        operation: Uuid,
        mut cut: impl FnMut(&str, usize),
    ) -> io::Result<()> {
        let _lock = self.lock_worktree(true)?;
        let Some(pending) = self.pending_switch()?.filter(|p| p.operation == operation) else {
            return if switch_completed(self, operation)? {
                let _ = self.clean_switch_locked(operation, &mut cut);
                Ok(())
            } else {
                Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "switch operation not found",
                ))
            };
        };
        let plan = &pending.plan;
        #[cfg(any(unix, windows))]
        {
            if let Some(replay) = plan.replay_source() {
                self.verify_replay_intent(plan, replay)?;
            }
            if let Some((source, kind)) = plan.reversal {
                self.verify_reversal_intent(plan, source, kind)?;
            }
            if let Some(recipe) = &plan.rebase {
                self.verify_rebase_recipe(&plan.origin, plan.old_tip, plan.new_tip, recipe)?;
            }
        }
        if plan.advances_branch() && plan.rebase.is_none() {
            if let Some(old) = plan.old_tip {
                if self.commit_merge_bases(old, plan.new_tip)?.as_slice() != [old] {
                    return Err(invalid(
                        "journaled ref advancement is not a fast-forward of the old tip",
                    ));
                }
            }
        }
        if plan.stages_worktree_removal() {
            self.validate_worktree_removal(plan, true)?;
        } else if plan.changes != plan.derived_changes(self)? {
            return Err(invalid("switch journal differs from its immutable trees"));
        }
        // The immutable planner charges full paths and their directory
        // prefixes before allocating another topology grouping from a journal.
        // Recovery never trusts raw switch rows as a capacity reservation.
        #[cfg(windows)]
        self.validate_windows_checkout(plan)?;
        let root = Dir::open_ambient_dir(&self.info().root, ambient_authority())?;
        let metadata = open_parent(root.try_clone()?, ".ravel")?;
        let key = format!("switch-{operation}");
        if !pending.applying {
            #[cfg_attr(not(unix), allow(unused_mut))]
            let mut builder = DirBuilder::new();
            #[cfg(unix)]
            builder.mode(0o700);
            match metadata.create_dir_with(&key, &builder) {
                Ok(()) => (),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
                Err(e) => return Err(e),
            }
        }
        sync_dir(&metadata)?;
        let scratch = open_parent(metadata, &key)?;
        let dev = scratch.dir_metadata()?.dev();
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        let expansions = topology::Groups::from_rows(&plan.changes)?;
        #[cfg(windows)]
        let case_leaves = case_leaf::Groups::from_rows(&plan.changes)?;
        #[cfg(windows)]
        let mut spelling = WindowsSpelling::new();

        // Resolve every path before moving even one old entry. Initially
        // unsupported cross-volume, aliased, or incompatible parents leave
        // files intact.
        for (i, (path, step)) in plan.changes.iter().enumerate() {
            #[cfg(windows)]
            {
                if case_leaves.skip(i) {
                    continue;
                }
                if let Some(group) = case_leaves.at(i) {
                    if !pending.applying {
                        group.prepare(self, &scratch, &mut cut)?;
                    }
                    let decision = group.observe(self, &root, &scratch, dev, &mut spelling)?;
                    if decision == Forward::Conflict
                        || (!pending.applying && decision != Forward::BackUpOld)
                    {
                        return Err(path_conflict(path));
                    }
                    continue;
                }
            }
            #[cfg(any(target_os = "linux", target_os = "macos", windows))]
            {
                if expansions.is_member(i) {
                    continue;
                }
                if let Some(group) = expansions.anchor(i) {
                    let (parent, leaf) = parent_of(&root, path, dev, None)?;
                    let parent = parent.ok_or_else(|| path_conflict(path))?;
                    if !pending.applying {
                        group.prepare(self, &scratch, i, &mut cut)?;
                    }
                    let decision = group.observe(&parent, leaf, &scratch, i)?;
                    if decision == Forward::Conflict
                        || (!pending.applying && decision != Forward::BackUpOld)
                    {
                        return Err(path_conflict(path));
                    }
                    continue;
                }
            }
            let (parent, leaf) = parent_of(&root, path, dev, None)?;
            let item = Item::new(i, step);
            if parent.is_none() && item.old.is_some() {
                return Err(path_conflict(path));
            }
            if !pending.applying {
                item.prepare(self, &scratch, || cut("stage-durable", i))?;
            }
            let decision = item.observe(parent.as_ref(), leaf, &scratch, step)?;
            // Before applying, Verified can only mean an already converged entry.
            if decision == Forward::Conflict
                || !pending.applying && decision != item.initial() && decision != Forward::Verified
            {
                return Err(path_conflict(path));
            }
        }
        begin_apply(self, &pending)?;
        cut("applying", 0);
        for (i, (path, step)) in plan.changes.iter().enumerate() {
            #[cfg(windows)]
            {
                if case_leaves.skip(i) {
                    continue;
                }
                if let Some(group) = case_leaves.at(i) {
                    if !group.apply(self, &root, &scratch, dev, &mut spelling, &mut cut)? {
                        return Err(path_conflict(path));
                    }
                    continue;
                }
            }
            #[cfg(any(target_os = "linux", target_os = "macos", windows))]
            {
                if expansions.is_member(i) {
                    continue;
                }
                if let Some(group) = expansions.anchor(i) {
                    let (parent, leaf) = parent_of(&root, path, dev, None)?;
                    let parent = parent.ok_or_else(|| path_conflict(path))?;
                    if !group.apply(&parent, leaf, &scratch, i, &mut cut)? {
                        return Err(path_conflict(path));
                    }
                    continue;
                }
            }
            let item = Item::new(i, step);
            let mut created = || cut("mkdir", i);
            let creation = item
                .old
                .is_none()
                .then_some(&mut created as &mut dyn FnMut());
            let (parent, leaf) = parent_of(&root, path, dev, creation)?;
            let parent = parent.ok_or_else(|| path_conflict(path))?;
            // A legal file step takes at most two mutations. Reobserve before
            // and after each action, including when resuming a process cut.
            for _ in 0..=2 {
                match item.observe(Some(&parent), leaf, &scratch, step)? {
                    Forward::Verified => break,
                    Forward::BackUpOld => {
                        parent.rename(leaf, &scratch, &item.backup)?;
                        sync_dir(&scratch)?;
                        sync_dir(&parent)?;
                        cut("backup", i);
                    }
                    Forward::InstallNew => {
                        scratch.hard_link(&item.staged, &parent, leaf)?;
                        sync_dir(&parent)?;
                        cut("install", i);
                    }
                    Forward::Conflict => return Err(path_conflict(path)),
                }
            }
        }
        for (i, (path, step)) in plan.changes.iter().enumerate() {
            #[cfg(windows)]
            {
                if case_leaves.skip(i) {
                    continue;
                }
                if let Some(group) = case_leaves.at(i) {
                    if group.observe(self, &root, &scratch, dev, &mut spelling)?
                        != Forward::Verified
                    {
                        return Err(path_conflict(path));
                    }
                    continue;
                }
            }
            #[cfg(any(target_os = "linux", target_os = "macos", windows))]
            if expansions.is_member(i) {
                continue;
            }
            let (parent, leaf) = parent_of(&root, path, dev, None)?;
            #[cfg(any(target_os = "linux", target_os = "macos", windows))]
            if let Some(group) = expansions.anchor(i) {
                let parent = parent.ok_or_else(|| path_conflict(path))?;
                if group.observe(&parent, leaf, &scratch, i)? != Forward::Verified {
                    return Err(path_conflict(path));
                }
                continue;
            }
            if Item::new(i, step).observe(parent.as_ref(), leaf, &scratch, step)?
                != Forward::Verified
            {
                return Err(path_conflict(path));
            }
        }
        // Windows cannot remove the private directory while a checkout
        // handle still owns it. Finish with file and directory handles closed.
        drop(scratch);
        cut("before-commit", 0);
        finish_apply(self, &pending)?;
        cut("after-commit", 0);
        // Cleanup is strictly after publication. Its failure does not turn a
        // recorded successful checkout into a failure; it has its own receipt.
        let _ = self.clean_switch_locked(operation, &mut cut);
        Ok(())
    }

    /// Retry cleanup of an already published checkout. No worktree files are
    /// accessed; unknown files in the private backup directory are kept.
    pub fn cleanup_completed_switch(&self, operation: Uuid) -> io::Result<()> {
        let _lock = self.lock_worktree(true)?;
        if !switch_completed(self, operation)? {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "no completed switch with this ID",
            ));
        }
        self.clean_switch_locked(operation, &mut |_, _| {})
    }

    pub(crate) fn clean_prepared_switch_locked(&self, pending: &PendingSwitch) -> io::Result<()> {
        if pending.applying {
            return Err(invalid("cannot clean an applying switch"));
        }
        let root = Dir::open_ambient_dir(&self.info().root, ambient_authority())?;
        let metadata = open_parent(root, ".ravel")?;
        let key = format!("switch-{}", pending.operation);
        let scratch = match open_directory(metadata.try_clone()?, &key) {
            Ok(dir) => dir,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        let expansions = topology::Groups::from_rows(&pending.plan.changes)?;
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        for group in expansions.anchors() {
            group.1.clean_stage(&scratch, group.0)?;
        }
        for (i, (_, step)) in pending.plan.changes.iter().enumerate() {
            let item = Item::new(i, step);
            #[cfg(any(target_os = "linux", target_os = "macos", windows))]
            let item = if expansions.uses_private_file_stage(i, step) {
                Item::for_expansion(i, step)
            } else {
                item
            };
            if let Some(new) = item.new {
                item.clear_partial(&scratch)?;
                if matches_file(&scratch, &item.staged, new)? {
                    scratch.remove_file(&item.staged)?;
                }
            }
        }
        remove_empty_scratch(&metadata, scratch, &key)
    }

    fn clean_switch_locked(
        &self,
        operation: Uuid,
        cut: &mut impl FnMut(&str, usize),
    ) -> io::Result<()> {
        let Some((old, new)) = cleanup_tips(self, operation)? else {
            return Ok(());
        };
        let root = Dir::open_ambient_dir(&self.info().root, ambient_authority())?;
        let metadata = open_parent(root, ".ravel")?;
        let key = format!("switch-{operation}");
        let scratch = match open_directory(metadata.try_clone()?, &key) {
            Ok(dir) => dir,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                sync_dir(&metadata)?;
                return finish_cleanup(self, operation);
            }
            Err(e) => return Err(e),
        };
        let changes = if let Some(paths) = stage_remove_cleanup(self, operation)? {
            if old != Some(new) {
                return Err(invalid("staged removal changed the branch tip"));
            }
            self.verify_removed_paths(new, &paths, true)?;
            paths
        } else {
            self.checked_checkout_between(old, new)?
        };
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        let expansions = topology::Groups::from_rows(&changes)?;
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        for (i, group) in expansions.anchors() {
            group.clean_backup(&scratch, i, &mut *cut)?;
        }
        for (i, (_, step)) in changes.iter().enumerate() {
            let item = Item::new(i, step);
            #[cfg(any(target_os = "linux", target_os = "macos", windows))]
            let item = if expansions.uses_private_file_stage(i, step) {
                Item::for_expansion(i, step)
            } else {
                item
            };
            for (leaf, expected) in [(item.backup, item.old), (item.staged, item.new)] {
                if let Some(expected) = expected {
                    if matches_file(&scratch, &leaf, expected)? {
                        scratch.remove_file(&leaf)?;
                    }
                }
            }
            cut("cleanup", i);
        }
        remove_empty_scratch(&metadata, scratch, &key)?;
        cut("cleaned-directory", 0);
        finish_cleanup(self, operation)
    }
}

struct Item {
    old: Option<FileState>,
    new: Option<FileState>,
    backup: String,
    staged: String,
    partial: String,
}

impl Item {
    fn new(i: usize, step: &Transition) -> Self {
        let (old, new) = match step {
            Transition::Add { new } => (None, Some(*new)),
            Transition::Remove { old } => (Some(*old), None),
            Transition::Replace { old, new } => (Some(*old), Some(*new)),
        };
        Self {
            old,
            new,
            backup: format!("old-{i}"),
            staged: format!("new-{i}"),
            partial: format!("partial-{i}"),
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    fn for_expansion(i: usize, step: &Transition) -> Self {
        let mut item = Self::new(i, step);
        // Older binaries cannot interpret topology groups. Their ordinary
        // prepared cleanup must not unlink the retained staging identities.
        item.staged = format!("tree-new-{i}");
        item.partial = format!("tree-partial-{i}");
        item
    }

    fn initial(&self) -> Forward {
        if self.old.is_some() {
            Forward::BackUpOld
        } else {
            Forward::InstallNew
        }
    }

    fn prepare(
        &self,
        repo: &Repository,
        scratch: &Dir,
        before_link: impl FnOnce(),
    ) -> io::Result<()> {
        let Some((mode, id)) = self.new else {
            return Ok(());
        };
        if mode == Mode::Symlink {
            return self.prepare_link(repo, scratch, id, before_link);
        }
        if present(scratch, &self.staged)? {
            if !matches_file(scratch, &self.staged, (mode, id))? {
                return Err(invalid("unexpected file in switch staging directory"));
            }
            self.clear_partial(scratch)?;
            return Ok(());
        }
        let mut reuse = false;
        if present(scratch, &self.partial)? {
            if matches_file(scratch, &self.partial, (mode, id))? {
                let mut sync = OpenOptions::new();
                #[cfg(unix)]
                sync.read(true);
                #[cfg(windows)]
                sync.write(true).follow(FollowSymlinks::No);
                scratch
                    .open_with(&self.partial, &sync)?
                    .into_std()
                    .sync_all()?;
                reuse = true;
            } else {
                self.clear_partial(scratch)?;
            }
        }
        if !reuse {
            let mut file = scratch
                .open_with(
                    &self.partial,
                    OpenOptions::new().write(true).create_new(true),
                )?
                .into_std();
            let write = (|| {
                repo.pool().copy_blob(id, &mut file)?;
                #[cfg(unix)]
                {
                    let perms = if mode == Mode::Executable {
                        0o700
                    } else {
                        0o600
                    };
                    file.set_permissions(std::fs::Permissions::from_mode(perms))?;
                }
                file.sync_all()
            })();
            drop(file);
            if let Err(err) = write {
                let _ = scratch.remove_file(&self.partial);
                return Err(err);
            }
        }
        before_link();
        scratch.hard_link(&self.partial, scratch, &self.staged)?;
        sync_dir(scratch)?;
        self.clear_partial(scratch)
    }

    /// Stage a checked native link as its own inode, so install and recovery
    /// keep the same identity rules as regular files.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn prepare_link(
        &self,
        repo: &Repository,
        scratch: &Dir,
        id: ObjectId,
        before_link: impl FnOnce(),
    ) -> io::Result<()> {
        if present(scratch, &self.staged)? {
            if !matches_file(scratch, &self.staged, (Mode::Symlink, id))? {
                return Err(invalid("unexpected link in switch staging directory"));
            }
            return self.clear_partial(scratch);
        }
        if present(scratch, &self.partial)?
            && !matches_file(scratch, &self.partial, (Mode::Symlink, id))?
        {
            self.clear_partial(scratch)?;
        }
        if !present(scratch, &self.partial)? {
            let target = crate::checkout::links::link_target(repo, id)?;
            rustix::fs::symlinkat(target.as_str(), scratch, self.partial.as_str())?;
            sync_dir(scratch)?;
        }
        before_link();
        scratch.hard_link(&self.partial, scratch, &self.staged)?;
        sync_dir(scratch)?;
        self.clear_partial(scratch)
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn prepare_link(
        &self,
        _: &Repository,
        _: &Dir,
        _: ObjectId,
        _: impl FnOnce(),
    ) -> io::Result<()> {
        Err(invalid("native link checkout requires Linux or macOS"))
    }

    fn clear_partial(&self, scratch: &Dir) -> io::Result<()> {
        if !present(scratch, &self.partial)? {
            return Ok(());
        }
        let partial = scratch.symlink_metadata(&self.partial)?;
        if !(partial.is_file() || partial.is_symlink())
            || (present(scratch, &self.staged)?
                && !same_file(scratch, &self.partial, scratch, &self.staged)?)
        {
            return Err(invalid("unrecognized partial checkout file was retained"));
        }
        scratch.remove_file(&self.partial)?;
        sync_dir(scratch)
    }

    fn observe(
        &self,
        parent: Option<&Dir>,
        leaf: &str,
        scratch: &Dir,
        step: &Transition,
    ) -> io::Result<Forward> {
        let backup = if !present(scratch, &self.backup)? {
            Endpoint::Missing
        } else if let Some(old) = self.old {
            if matches_file(scratch, &self.backup, old)? {
                Endpoint::Old
            } else {
                Endpoint::Unknown
            }
        } else {
            Endpoint::Unknown
        };
        let staged_owned = if let Some(new) = self.new {
            if !matches_file(scratch, &self.staged, new)? {
                return Err(invalid("missing or changed switch staging file"));
            }
            true
        } else {
            false
        };
        let working = match parent {
            None => Endpoint::Missing,
            Some(parent) if !present(parent, leaf)? => Endpoint::Missing,
            Some(parent) if staged_owned && same_file(parent, leaf, scratch, &self.staged)? => {
                Endpoint::New
            }
            Some(parent) => match (self.old, self.new) {
                (Some(old), _) if matches_file(parent, leaf, old)? => Endpoint::Old,
                (_, Some(new)) if matches_file(parent, leaf, new)? => Endpoint::Converged,
                _ => Endpoint::Unknown,
            },
        };
        Ok(roll_forward(step, working, backup))
    }
}

fn same_file(left: &Dir, from: &str, right: &Dir, to: &str) -> io::Result<bool> {
    #[cfg(unix)]
    let (l, r) = (left.symlink_metadata(from)?, right.symlink_metadata(to)?);
    // A staged native link is installed by hard-linking the link itself.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if l.is_symlink() && r.is_symlink() {
        return Ok(l.dev() == r.dev() && l.ino() == r.ino());
    }
    #[cfg(windows)]
    let (l, r) = {
        if !left.symlink_metadata(from)?.is_file() || !right.symlink_metadata(to)?.is_file() {
            return Ok(false);
        }
        let mut options = OpenOptions::new();
        options.read(true).follow(FollowSymlinks::No);
        let l = left.open_with(from, &options)?.metadata()?;
        let r = right.open_with(to, &options)?.metadata()?;
        (l, r)
    };
    Ok(l.is_file() && r.is_file() && l.dev() == r.dev() && l.ino() == r.ino())
}

fn present(dir: &Dir, name: &str) -> io::Result<bool> {
    match dir.symlink_metadata(name) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn matches_file(dir: &Dir, leaf: &str, expected: FileState) -> io::Result<bool> {
    let path: RepoPath = leaf.parse().map_err(io::Error::other)?;
    Ok(compare_entry(dir, &path, expected)?.is_none())
}

fn parent_of<'a>(
    root: &Dir,
    path: &'a RepoPath,
    dev: u64,
    mut created: Option<&mut dyn FnMut()>,
) -> io::Result<(Option<Dir>, &'a str)> {
    let (parent, leaf) = path
        .as_str()
        .rsplit_once('/')
        .unwrap_or(("", path.as_str()));
    let mut cursor = root.try_clone()?;
    if cursor.dir_metadata()?.dev() != dev {
        return Err(invalid("switch crosses filesystem boundaries"));
    }
    for component in parent.split('/').filter(|component| !component.is_empty()) {
        cursor = match open_directory(cursor.try_clone()?, component) {
            Ok(dir) => dir,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let Some(on_create) = created.as_deref_mut() else {
                    return Ok((None, leaf));
                };
                match cursor.create_dir(component) {
                    Ok(()) => {
                        sync_dir(&cursor)?;
                        on_create();
                    }
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
                    Err(e) => return Err(e),
                }
                open_directory(cursor, component)?
            }
            Err(e) => return Err(e),
        };
        if cursor.dir_metadata()?.dev() != dev {
            return Err(invalid("switch crosses filesystem boundaries"));
        }
    }
    Ok((Some(cursor), leaf))
}

#[cfg(windows)]
pub(crate) struct WindowsSpelling {
    directories:
        std::collections::HashMap<(u64, u64), std::collections::HashSet<std::ffi::OsString>>,
    remaining: usize,
}

#[cfg(windows)]
impl WindowsSpelling {
    pub(crate) fn new() -> Self {
        Self {
            directories: std::collections::HashMap::new(),
            remaining: 1_000_000,
        }
    }
}

/// A positive normalized name avoids looking at unrelated siblings. Keep
/// the bounded directory census when Windows cannot prove the exact name.
#[cfg(windows)]
fn windows_handle_has_exact_spelling(file: std::fs::File, wanted: &str) -> bool {
    use std::os::windows::fs::MetadataExt as _;
    const REPARSE_POINT: u32 = 0x0400;
    file.metadata()
        .is_ok_and(|info| info.file_attributes() & REPARSE_POINT == 0)
        && winx::file::get_file_path(&file)
            .is_ok_and(|name| name.file_name() == Some(std::ffi::OsStr::new(wanted)))
}

#[cfg(windows)]
fn windows_exact_path(
    root: &Dir,
    path: &RepoPath,
    device: u64,
    spelling: &mut WindowsSpelling,
) -> io::Result<()> {
    windows_exact_path_for(root, path, device, spelling, true)
}

#[cfg(windows)]
pub(crate) fn verify_windows_projection_spelling(
    root: &Dir,
    paths: &std::collections::BTreeSet<RepoPath>,
) -> io::Result<()> {
    let device = root.dir_metadata()?.dev();
    let mut spelling = WindowsSpelling::new();
    for path in paths {
        windows_exact_path_for(root, path, device, &mut spelling, false)?;
    }
    Ok(())
}

#[cfg(windows)]
fn windows_exact_path_for(
    root: &Dir,
    path: &RepoPath,
    device: u64,
    spelling: &mut WindowsSpelling,
    writable: bool,
) -> io::Result<()> {
    use cap_std::fs::OpenOptionsExt;
    use std::collections::hash_map::Entry;
    let mut cursor = root.try_clone()?;
    let mut parts = path.as_str().split('/').peekable();
    while let Some(part) = parts.next() {
        let meta = cursor.dir_metadata()?;
        if meta.dev() != device {
            return Err(invalid("switch crosses filesystem boundaries"));
        }
        let child = match cursor.symlink_metadata(part) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        let next = parts
            .peek()
            .map(|_| cursor.try_clone().and_then(|dir| open_directory(dir, part)));
        // Reparse entries keep the existing checks. Never follow one for a
        // fast spelling result or accept a different entry after the open.
        let handle = if let Some(Ok(directory)) = &next {
            directory
                .try_clone()
                .map(|dir| cap_std::fs::File::from_std(dir.into_std_file()))
        } else if child.is_file() {
            let mut options = OpenOptions::new();
            options.access_mode(0).follow(FollowSymlinks::No);
            cursor.open_with(part, &options)
        } else {
            Err(invalid("entry is not an ordinary Windows file"))
        };
        let verified = match handle {
            Ok(file) => {
                let opened = file.metadata()?;
                if (opened.dev(), opened.ino()) != (child.dev(), child.ino()) {
                    return Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        "Windows checkout entry changed during spelling lookup",
                    ));
                }
                windows_handle_has_exact_spelling(file.into_std(), part)
            }
            Err(_) => false,
        };
        let exact = if verified {
            true
        } else {
            let names = match spelling.directories.entry((meta.dev(), meta.ino())) {
                Entry::Vacant(entry) => {
                    let mut entries = std::collections::HashSet::new();
                    for item in cursor.entries()? {
                        if entries.len() >= 100_000 {
                            return Err(invalid(
                                "Windows checkout directory exceeds spelling check budget",
                            ));
                        }
                        spelling.remaining =
                            spelling.remaining.checked_sub(1).ok_or_else(|| {
                                invalid("Windows checkout exceeds total spelling check budget")
                            })?;
                        entries.insert(item?.file_name());
                    }
                    entry.insert(entries)
                }
                Entry::Occupied(entry) => entry.into_mut(),
            };
            names.contains(std::ffi::OsStr::new(part))
        };
        if !exact {
            return Err(invalid(
                "Windows checkout path casing differs from the physical entry",
            ));
        }
        if parts.peek().is_none() {
            if writable && child.permissions().readonly() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "read-only Windows worktree file was left untouched",
                ));
            }
            break;
        }
        cursor = next.ok_or_else(|| invalid("Windows checkout lost a parent directory"))??;
    }
    Ok(())
}

fn remove_empty_scratch(metadata: &Dir, scratch: Dir, key: &str) -> io::Result<()> {
    if scratch.entries()?.next().transpose()?.is_some() {
        return Err(invalid("unrecognized checkout files were retained"));
    }
    sync_dir(&scratch)?;
    drop(scratch);
    metadata.remove_dir(key)?;
    sync_dir(metadata)
}

#[cfg(unix)]
fn sync_dir(dir: &Dir) -> io::Result<()> {
    dir.open(".")?.into_std().sync_all()
}

/// Directory-handle flushing is not portable on Windows. File payloads and
/// the SQLite ref transaction are flushed; only process-cut recovery is claimed.
#[cfg(windows)]
fn sync_dir(_: &Dir) -> io::Result<()> {
    Ok(())
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn path_conflict(path: &RepoPath) -> io::Error {
    io::Error::new(
        io::ErrorKind::WouldBlock,
        format!(
            "unexpected worktree or backup at {}; switch remains pending",
            path.as_str()
        ),
    )
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos", windows)))]
mod topology_test_fixture {
    use super::*;
    use crate::format::Identity;
    use std::{fs, path::Path};

    #[test]
    fn wide_topology_cut_child() {
        let Some(root) = std::env::var_os("RAVEL_WIDE_TOPOLOGY_ROOT") else {
            return;
        };
        let id = std::env::var("RAVEL_WIDE_TOPOLOGY_OPERATION")
            .unwrap()
            .parse()
            .unwrap();
        let event = std::env::var("RAVEL_WIDE_TOPOLOGY_EVENT").unwrap();
        let selected: usize = std::env::var("RAVEL_WIDE_TOPOLOGY_INDEX")
            .unwrap()
            .parse()
            .unwrap();
        Repository::open(Path::new(&root))
            .unwrap()
            .apply_switch_with(id, |phase, row| {
                if phase == event && row == selected {
                    std::process::exit(74);
                }
            })
            .unwrap();
        panic!("wide topology did not reach the requested process cut");
    }

    use std::process::Command;

    fn cut_topology(root: &Path, operation: Uuid, event: &str, row: usize) {
        let child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "checkout::topology_test_fixture::wide_topology_cut_child",
            ])
            .env("RAVEL_WIDE_TOPOLOGY_ROOT", root)
            .env("RAVEL_WIDE_TOPOLOGY_OPERATION", operation.to_string())
            .env("RAVEL_WIDE_TOPOLOGY_EVENT", event)
            .env("RAVEL_WIDE_TOPOLOGY_INDEX", row.to_string())
            .output()
            .unwrap();
        assert_eq!(child.status.code(), Some(74), "{event}: {child:?}");
    }

    #[test]
    fn verified_undo_and_redo_preserve_history_across_topology_process_cuts() {
        use crate::{operations::OperationKind, selector::Revision};

        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        let (repo, source, before, merged) = expansion_fixture(root);
        let main = "main".parse().unwrap();
        let author = Identity {
            name: b"Fixture".to_vec(),
            email: b"fixture@example.test".to_vec(),
            seconds: 2,
            offset_minutes: 0,
        };
        let forward = repo
            .prepare_merge(&Revision::Commit(merged), None)
            .unwrap()
            .operation
            .unwrap();
        repo.apply_pending_switch(forward).unwrap();
        assert_eq!(
            repo.operation(forward).unwrap().unwrap().kind,
            OperationKind::Merge
        );
        assert_eq!(repo.read_branch(&main).unwrap(), Some(merged));

        let extra = root.join("shape/keep me");
        fs::write(&extra, b"untracked").unwrap();
        assert!(
            repo.prepare_reversal(forward, false, author.clone())
                .is_err()
        );
        assert_eq!(fs::read(&extra).unwrap(), b"untracked");
        assert!(repo.pending_switch().unwrap().is_none());
        fs::remove_file(extra).unwrap();

        let undo = repo
            .prepare_reversal(forward, false, author.clone())
            .unwrap();
        cut_topology(root, undo.operation, "directory-backup", 0);
        let resumed = Repository::open(root).unwrap();
        assert_eq!(resumed.read_branch(&main).unwrap(), Some(merged));
        assert_eq!(
            resumed.verify(true).unwrap().pending_worktree,
            Some(undo.operation)
        );
        resumed.apply_pending_switch(undo.operation).unwrap();
        assert_eq!(fs::read(root.join("shape")).unwrap(), b"old file");
        let before_commit = crate::history::load_commit(&resumed, before).unwrap();
        let undone = crate::history::load_commit(&resumed, undo.commit).unwrap();
        assert_eq!(undone.root, before_commit.root);
        assert_eq!(undone.parents, [merged]);
        assert_eq!(resumed.read_branch(&main).unwrap(), Some(undo.commit));
        let proof = resumed.operation(undo.operation).unwrap().unwrap();
        assert_eq!(proof.kind, OperationKind::Undo);
        assert_eq!(proof.related, Some(forward));

        let redo = resumed
            .prepare_reversal(undo.operation, true, author)
            .unwrap();
        cut_topology(root, redo.operation, "directory-install", 0);
        assert_eq!(resumed.read_branch(&main).unwrap(), Some(undo.commit));
        assert_eq!(
            resumed.verify(true).unwrap().pending_worktree,
            Some(redo.operation)
        );
        resumed.apply_pending_switch(redo.operation).unwrap();
        let original = crate::history::load_commit(&resumed, merged).unwrap();
        let redone = crate::history::load_commit(&resumed, redo.commit).unwrap();
        assert_eq!(redone.root, original.root);
        assert_eq!(redone.parents, [undo.commit]);
        assert_eq!(resumed.read_branch(&main).unwrap(), Some(redo.commit));
        assert_eq!(resumed.read_branch(&source).unwrap(), Some(merged));
        assert_eq!(fs::read(root.join("shape/a")).unwrap(), b"exact text");
        assert_eq!(fs::read(root.join("untouched")).unwrap(), b"keep");
        let proof = resumed.operation(redo.operation).unwrap().unwrap();
        assert_eq!(proof.kind, OperationKind::Redo);
        assert_eq!(proof.related, Some(undo.operation));
        assert!(resumed.verify(true).unwrap().pending_worktree.is_none());
        for op in [undo.operation, redo.operation] {
            assert!(!root.join(format!(".ravel/switch-{op}")).exists());
        }
    }

    #[test]
    #[ignore = "dedicated 5,003-file topology and restart workload"]
    fn wide_topology_reuses_the_existing_bounded_plan_in_both_directions() {
        use crate::format::{Commit, MetadataObject, TreeEntry};
        const FILES: usize = 5003;
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        let repo = Repository::initialize(root).unwrap();
        let id = Identity {
            name: b"Fixture".to_vec(),
            email: b"fixture@example.test".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        };
        let main = "main".parse().unwrap();
        let documentation = "documentation".parse().unwrap();
        fs::write(root.join("manual"), b"one tracked file").unwrap();
        fs::write(root.join("local-note"), b"not part of the transition").unwrap();
        repo.stage_files(vec!["manual".parse().unwrap()]).unwrap();
        let before = repo
            .commit_staged(&main, id.clone(), b"before".to_vec())
            .unwrap();
        let pool = repo.pool();
        let text = |n: usize| format!("checked independent manual section {n:04}\n").into_bytes();
        let name = |n: usize| format!("part-{n:04}.md");
        let mut groups = Vec::new();
        for (bucket, start) in (0..FILES).step_by(64).enumerate() {
            let mut leaves = Vec::new();
            for number in start..(start + 64).min(FILES) {
                let body = text(number);
                let blob = pool.put_blob(body.as_slice(), body.len() as u64).unwrap();
                leaves.push(TreeEntry {
                    name: name(number).into_bytes(),
                    mode: Mode::File,
                    child: blob,
                });
            }
            let subtree = pool.put_metadata(&MetadataObject::Tree(leaves)).unwrap();
            groups.push(TreeEntry {
                name: format!("bucket-{bucket:02}").into_bytes(),
                mode: Mode::Directory,
                child: subtree,
            });
        }
        let files = pool.put_metadata(&MetadataObject::Tree(groups)).unwrap();
        let checked_root = pool
            .put_metadata(&MetadataObject::Tree(vec![TreeEntry {
                name: b"manual".to_vec(),
                mode: Mode::Directory,
                child: files,
            }]))
            .unwrap();
        let after = pool
            .put_metadata(&MetadataObject::Commit(Commit {
                git_witness: None,
                root: checked_root,
                parents: vec![before],
                message: b"wide checked file to directory".to_vec(),
                author: id.clone(),
                committer: id,
            }))
            .unwrap();
        repo.compare_and_set_branch(&documentation, None, after)
            .unwrap();
        if let Some(previous) = std::env::var_os("RAVEL_WIDE_TOPOLOGY_BEFORE") {
            let result = Command::new(previous)
                .arg("--at")
                .arg(root)
                .args(["switch", "documentation"])
                .output()
                .unwrap();
            assert!(
                !result.status.success()
                    && String::from_utf8_lossy(&result.stderr)
                        .contains("topology exceeds its group bound"),
                "{result:?}"
            );
            assert!(repo.pending_switch().unwrap().is_none());
            assert_eq!(fs::read(root.join("manual")).unwrap(), b"one tracked file");
        }
        let expand = repo.record_switch_intent(&documentation).unwrap();
        let expanded = repo.pending_switch().unwrap().unwrap();
        assert_eq!(expanded.plan.changes.len(), FILES + 1);
        cut_topology(root, expand, "directory-stage-entry", FILES / 2);
        assert_eq!(fs::read(root.join("manual")).unwrap(), b"one tracked file");
        assert_eq!(repo.verify(true).unwrap().pending_worktree, Some(expand));
        repo.apply_pending_switch(expand).unwrap();
        assert_eq!(repo.current_branch().unwrap(), documentation);
        for number in 0..FILES {
            let path = root
                .join("manual")
                .join(format!("bucket-{:02}", number / 64))
                .join(name(number));
            assert_eq!(fs::read(path).unwrap(), text(number));
        }
        assert!(repo.workspace_status(false).unwrap().is_empty());

        let collapse = repo.record_switch_intent(&main).unwrap();
        cut_topology(root, collapse, "directory-backup", 0);
        assert_eq!(repo.current_branch().unwrap(), documentation);
        assert_eq!(repo.verify(true).unwrap().pending_worktree, Some(collapse));
        repo.apply_pending_switch(collapse).unwrap();
        assert_eq!(repo.current_branch().unwrap(), main);
        assert_eq!(repo.read_branch(&main).unwrap(), Some(before));
        assert_eq!(repo.read_branch(&documentation).unwrap(), Some(after));
        assert_eq!(fs::read(root.join("manual")).unwrap(), b"one tracked file");
        assert_eq!(
            fs::read(root.join("local-note")).unwrap(),
            b"not part of the transition"
        );
        assert!(repo.verify(true).unwrap().pending_worktree.is_none());
        for op in [expand, collapse] {
            assert!(!root.join(format!(".ravel/switch-{op}")).exists());
        }
    }

    pub(super) fn expansion_fixture(
        root: &Path,
    ) -> (Repository, crate::refs::BranchName, ObjectId, ObjectId) {
        use crate::format::{Commit, MetadataObject, TreeEntry};
        let repo = Repository::initialize(root).unwrap();
        let main = "main".parse().unwrap();
        let branch = "expanded".parse().unwrap();
        let who = Identity {
            name: b"Fixture".to_vec(),
            email: b"fixture@example.test".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        };
        fs::write(root.join("shape"), b"old file").unwrap();
        fs::write(root.join("untouched"), b"keep").unwrap();
        repo.stage_files(vec!["shape".parse().unwrap()]).unwrap();
        let old = repo
            .commit_staged(&main, who.clone(), b"before".to_vec())
            .unwrap();
        let pool = repo.pool();
        let leaf = |name: &str, body: &[u8], mode| TreeEntry {
            name: name.as_bytes().to_vec(),
            mode,
            child: pool.put_blob(body, body.len() as u64).unwrap(),
        };
        let folder = |name: &str, children| TreeEntry {
            name: name.as_bytes().to_vec(),
            mode: Mode::Directory,
            child: pool.put_metadata(&MetadataObject::Tree(children)).unwrap(),
        };
        let dir = folder(
            "shape",
            vec![
                leaf("a", b"exact text", Mode::File),
                folder(
                    "nested",
                    vec![leaf("run", b"#!/bin/sh\n", Mode::Executable)],
                ),
            ],
        );
        let tree = pool
            .put_metadata(&MetadataObject::Tree(vec![
                dir,
                leaf("shape-", b"ordinary add", Mode::File),
            ]))
            .unwrap();
        let new = pool
            .put_metadata(&MetadataObject::Commit(Commit {
                git_witness: None,
                root: tree,
                parents: vec![old],
                author: who.clone(),
                committer: who,
                message: b"after".to_vec(),
            }))
            .unwrap();
        repo.compare_and_set_branch(&branch, None, new).unwrap();
        (repo, branch, old, new)
    }
}

#[cfg(all(test, unix))]
mod tests {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    use super::topology_test_fixture::expansion_fixture;
    use super::*;
    use crate::format::Identity;
    use std::{fs, path::Path, process::Command};

    fn fixture(dir: &Path) -> (Repository, Uuid) {
        let repo = Repository::initialize(dir).unwrap();
        let main = "main".parse().unwrap();
        let topic = "topic".parse().unwrap();
        let who = Identity {
            name: b"Ravel tests".to_vec(),
            email: b"ravel@example.test".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        };
        fs::write(dir.join("a-added"), b"add back").unwrap();
        fs::write(dir.join("b-replace"), b"main").unwrap();
        fs::set_permissions(dir.join("b-replace"), fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(dir.join("keep"), b"committed").unwrap();
        fs::create_dir_all(dir.join("d-deep/level")).unwrap();
        fs::write(dir.join("d-deep/level/file"), b"nested add").unwrap();
        repo.stage_files(
            ["a-added", "b-replace", "d-deep/level/file", "keep"]
                .into_iter()
                .map(|p| p.parse().unwrap())
                .collect(),
        )
        .unwrap();
        let first = repo
            .commit_staged(&main, who.clone(), b"main".to_vec())
            .unwrap();
        repo.compare_and_set_branch(&topic, None, first).unwrap();
        repo.switch_identical(&topic).unwrap();
        repo.stage_removals(
            &topic,
            ["a-added", "d-deep/level/file"]
                .into_iter()
                .map(|p| p.parse().unwrap())
                .collect(),
        )
        .unwrap();
        fs::remove_file(dir.join("a-added")).unwrap();
        fs::remove_file(dir.join("d-deep/level/file")).unwrap();
        fs::remove_dir(dir.join("d-deep/level")).unwrap();
        fs::remove_dir(dir.join("d-deep")).unwrap();
        fs::write(dir.join("b-replace"), b"topic").unwrap();
        fs::set_permissions(dir.join("b-replace"), fs::Permissions::from_mode(0o600)).unwrap();
        fs::write(dir.join("c-remove"), b"remove").unwrap();
        repo.stage_files(
            ["b-replace", "c-remove"]
                .into_iter()
                .map(|p| p.parse().unwrap())
                .collect(),
        )
        .unwrap();
        repo.commit_staged(&topic, who, b"topic".to_vec()).unwrap();
        fs::write(dir.join("keep"), b"unrelated local edits").unwrap();
        let operation = repo.record_switch_intent(&main).unwrap();
        (repo, operation)
    }

    #[test]
    fn checkout_cut_child() {
        let Some(root) = std::env::var_os("RAVEL_TEST_CHECKOUT_PATH") else {
            return;
        };
        let operation = std::env::var("RAVEL_TEST_CHECKOUT_OPERATION")
            .unwrap()
            .parse()
            .unwrap();
        let tag = std::env::var("RAVEL_TEST_CHECKOUT_CUT").unwrap();
        let pos = std::env::var("RAVEL_TEST_CHECKOUT_POS")
            .unwrap()
            .parse::<usize>()
            .unwrap();
        let repo = Repository::open(Path::new(&root)).unwrap();
        repo.apply_switch_with(operation, |action, i| {
            if action == tag && i == pos {
                std::process::exit(71);
            }
        })
        .unwrap();
        panic!("requested process cut did not occur");
    }

    fn cut(root: &Path, operation: Uuid, tag: &str, pos: usize) {
        let out = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "checkout::tests::checkout_cut_child"])
            .env("RAVEL_TEST_CHECKOUT_PATH", root)
            .env("RAVEL_TEST_CHECKOUT_OPERATION", operation.to_string())
            .env("RAVEL_TEST_CHECKOUT_CUT", tag)
            .env("RAVEL_TEST_CHECKOUT_POS", pos.to_string())
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(71),
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn checked_link_switch_recovers_at_every_journal_cut() {
        use crate::format::{Commit, MetadataObject, TreeEntry};
        use std::os::unix::fs::symlink;
        // alias (add link), old-link (remove link), retarget (replace link).
        let events = [
            ("applying", 0),
            ("backup", 1),
            ("backup", 2),
            ("install", 0),
            ("install", 2),
            ("before-commit", 0),
            ("after-commit", 0),
        ];
        for (event, pos) in events {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path();
            let repo = Repository::initialize(root).unwrap();
            let main = "main".parse().unwrap();
            let target = "target".parse().unwrap();
            let who = Identity {
                name: b"A".to_vec(),
                email: b"a@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            };
            let pool = repo.pool();
            let blob = |bytes: &[u8]| pool.put_blob(bytes, bytes.len() as u64).unwrap();
            let entry = |name: &str, mode, child| TreeEntry {
                name: name.as_bytes().to_vec(),
                mode,
                child,
            };
            let commit = |entries: Vec<TreeEntry>, parents: Vec<ObjectId>| {
                let root = pool.put_metadata(&MetadataObject::Tree(entries)).unwrap();
                pool.put_metadata(&MetadataObject::Commit(Commit {
                    git_witness: None,
                    root,
                    parents,
                    message: b"links".to_vec(),
                    author: who.clone(),
                    committer: who.clone(),
                }))
                .unwrap()
            };
            let (a, b) = (blob(b"A\n"), blob(b"B\n"));
            let (to_a, to_b) = (blob(b"a"), blob(b"b"));
            let before = commit(
                vec![
                    entry("a", Mode::File, a),
                    entry("b", Mode::File, b),
                    entry("old-link", Mode::Symlink, to_a),
                    entry("retarget", Mode::Symlink, to_a),
                ],
                vec![],
            );
            let after = commit(
                vec![
                    entry("a", Mode::File, a),
                    entry("alias", Mode::Symlink, to_b),
                    entry("b", Mode::File, b),
                    entry("retarget", Mode::Symlink, to_b),
                ],
                vec![before],
            );
            fs::write(root.join("a"), b"A\n").unwrap();
            fs::write(root.join("b"), b"B\n").unwrap();
            symlink("a", root.join("old-link")).unwrap();
            symlink("a", root.join("retarget")).unwrap();
            fs::write(root.join("private-note"), b"keep").unwrap();
            repo.compare_and_set_branch(&main, None, before).unwrap();
            repo.compare_and_set_branch(&target, None, after).unwrap();
            assert!(repo.workspace_status(false).unwrap().is_empty());
            let operation = repo.record_switch_intent(&target).unwrap();
            if let Some(older) =
                std::env::var_os("RAVEL_PRELINK_SWITCH_CLI").filter(|_| event == "applying")
            {
                for action in ["--pending", "--resume", "--abort-prepared"] {
                    let attempt = std::process::Command::new(&older)
                        .arg("--at")
                        .arg(root)
                        .args(["switch", action])
                        .output()
                        .unwrap();
                    assert!(!attempt.status.success(), "{action}: {attempt:?}");
                    assert_eq!(repo.current_branch().unwrap(), main);
                    assert_eq!(
                        fs::read_link(root.join("old-link")).unwrap(),
                        Path::new("a")
                    );
                    assert_eq!(repo.pending_switch().unwrap().unwrap().operation, operation);
                    assert!(!root.join("alias").exists());
                }
            }
            cut(root, operation, event, pos);
            let reopened = Repository::open(root).unwrap();
            reopened.apply_pending_switch(operation).unwrap();
            assert_eq!(reopened.current_branch().unwrap(), target);
            assert_eq!(
                fs::read_link(root.join("alias")).unwrap(),
                Path::new("b"),
                "{event} {pos}"
            );
            assert_eq!(
                fs::read_link(root.join("retarget")).unwrap(),
                Path::new("b")
            );
            assert!(fs::symlink_metadata(root.join("old-link")).is_err());
            assert_eq!(fs::read(root.join("alias")).unwrap(), b"B\n");
            assert_eq!(fs::read(root.join("private-note")).unwrap(), b"keep");
            assert!(reopened.workspace_status(false).unwrap().is_empty());
            assert_eq!(reopened.verify(true).unwrap().pending_worktree, None);
            assert!(!root.join(format!(".ravel/switch-{operation}")).exists());
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn link_switch_never_replaces_a_changed_link_or_admits_an_escaping_target() {
        use crate::format::{Commit, MetadataObject, TreeEntry};
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let repo = Repository::initialize(root).unwrap();
        let main = "main".parse().unwrap();
        let who = Identity {
            name: b"A".to_vec(),
            email: b"a@example.test".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        };
        let pool = repo.pool();
        let blob = |bytes: &[u8]| pool.put_blob(bytes, bytes.len() as u64).unwrap();
        let commit = |entries: Vec<(&str, Mode, ObjectId)>, parents: Vec<ObjectId>| {
            let tree = entries
                .into_iter()
                .map(|(name, mode, child)| TreeEntry {
                    name: name.as_bytes().to_vec(),
                    mode,
                    child,
                })
                .collect();
            let root = pool.put_metadata(&MetadataObject::Tree(tree)).unwrap();
            pool.put_metadata(&MetadataObject::Commit(Commit {
                git_witness: None,
                root,
                parents,
                message: b"links".to_vec(),
                author: who.clone(),
                committer: who.clone(),
            }))
            .unwrap()
        };
        let a = blob(b"A\n");
        let before = commit(
            vec![("a", Mode::File, a), ("link", Mode::Symlink, blob(b"a"))],
            vec![],
        );
        let retarget = commit(
            vec![("a", Mode::File, a), ("link", Mode::Symlink, blob(b"./a"))],
            vec![before],
        );
        let escape = commit(
            vec![
                ("a", Mode::File, a),
                ("link", Mode::Symlink, blob(b"a")),
                ("out", Mode::Symlink, blob(b"../../etc/passwd")),
            ],
            vec![before],
        );
        fs::write(root.join("a"), b"A\n").unwrap();
        symlink("a", root.join("link")).unwrap();
        repo.compare_and_set_branch(&main, None, before).unwrap();
        let moved = "moved".parse().unwrap();
        let outside = "outside".parse().unwrap();
        repo.compare_and_set_branch(&moved, None, retarget).unwrap();
        repo.compare_and_set_branch(&outside, None, escape).unwrap();
        let refused = repo.record_switch_intent(&outside).unwrap_err();
        assert!(
            refused.to_string().contains("leaves the repository"),
            "{refused}"
        );
        assert!(!root.join("out").exists());
        // A locally retargeted link is user data and is never replaced.
        fs::remove_file(root.join("link")).unwrap();
        symlink("elsewhere", root.join("link")).unwrap();
        assert!(repo.record_switch_intent(&moved).is_err());
        assert_eq!(
            fs::read_link(root.join("link")).unwrap(),
            Path::new("elsewhere")
        );
        // The destination link already in place converges without a write.
        fs::remove_file(root.join("link")).unwrap();
        symlink("./a", root.join("link")).unwrap();
        let operation = repo.record_switch_intent(&moved).unwrap();
        repo.apply_pending_switch(operation).unwrap();
        assert_eq!(repo.current_branch().unwrap(), moved);
        assert!(repo.workspace_status(false).unwrap().is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn independent_case_leaf_switch_recovers_on_both_sides_of_backup_and_install() {
        use crate::format::{Commit, MetadataObject, TreeEntry};
        for (from, to) in [("Readme", "readme"), ("readme", "Readme")] {
            let backup = usize::from(from > to);
            let install = 1 - backup;
            for (event, pos) in [
                ("applying", 0),
                ("backup", backup),
                ("install", install),
                ("before-commit", 0),
                ("after-commit", 0),
            ] {
                let temp = tempfile::tempdir().unwrap();
                let root = temp.path();
                let repo = Repository::initialize(root).unwrap();
                let main = "main".parse().unwrap();
                let target = "target".parse().unwrap();
                let who = Identity {
                    name: b"A".to_vec(),
                    email: b"a@example.test".to_vec(),
                    seconds: 1,
                    offset_minutes: 0,
                };
                fs::write(root.join(from), b"old bytes").unwrap();
                fs::write(root.join("private-note"), b"keep").unwrap();
                repo.stage_files(vec![from.parse().unwrap()]).unwrap();
                let previous = repo
                    .commit_staged(&main, who.clone(), b"before".to_vec())
                    .unwrap();
                let pool = repo.pool();
                let bytes: &[u8] = b"new bytes";
                let node = pool.put_blob(bytes, bytes.len() as u64).unwrap();
                let tree = pool
                    .put_metadata(&MetadataObject::Tree(vec![TreeEntry {
                        name: to.as_bytes().to_vec(),
                        mode: Mode::File,
                        child: node,
                    }]))
                    .unwrap();
                let future = pool
                    .put_metadata(&MetadataObject::Commit(Commit {
                        git_witness: None,
                        root: tree,
                        parents: vec![previous],
                        message: b"after".to_vec(),
                        author: who.clone(),
                        committer: who,
                    }))
                    .unwrap();
                repo.compare_and_set_branch(&target, None, future).unwrap();
                let operation = repo.record_switch_intent(&target).unwrap();
                cut(root, operation, event, pos);
                let reopened = Repository::open(root).unwrap();
                reopened.apply_pending_switch(operation).unwrap();
                assert_eq!(reopened.current_branch().unwrap(), target);
                assert_eq!(reopened.read_branch(&target).unwrap(), Some(future));
                assert_eq!(reopened.read_branch(&main).unwrap(), Some(previous));
                assert!(!root.join(from).exists(), "{from} after {event}");
                assert_eq!(fs::read(root.join(to)).unwrap(), bytes);
                assert_eq!(fs::read(root.join("private-note")).unwrap(), b"keep");
            }
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn expansion_recovers_from_private_and_public_process_cuts_without_moving_either_ref() {
        for (phase, at) in [
            ("directory-stage-parent", "shape/nested/run"),
            ("directory-stage-entry", "shape/a"),
            ("applying", "shape"),
            ("directory-backup", "shape"),
            ("directory-install", "shape"),
            ("before-commit", "shape"),
            ("after-commit", "shape"),
            ("cleanup", "shape"),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path();
            let (repo, destination, old, new) = expansion_fixture(root);
            let op = repo.record_switch_intent(&destination).unwrap();
            let pending = repo.pending_switch().unwrap().unwrap();
            let pos = pending
                .plan
                .changes
                .iter()
                .position(|(p, _)| p.as_str() == at)
                .unwrap();
            cut(root, op, phase, pos);
            let present = repo.pending_switch().unwrap().is_some();
            assert_eq!(present, !matches!(phase, "after-commit" | "cleanup"));
            assert_eq!(
                repo.current_branch().unwrap().as_str(),
                if present { "main" } else { "expanded" }
            );
            assert_eq!(
                repo.read_branch(&"main".parse().unwrap()).unwrap(),
                Some(old)
            );
            assert_eq!(repo.read_branch(&destination).unwrap(), Some(new));
            repo.apply_pending_switch(op).unwrap();
            assert_eq!(repo.current_branch().unwrap(), destination);
            assert_eq!(fs::read(root.join("shape/a")).unwrap(), b"exact text");
            assert_eq!(
                fs::read(root.join("shape/nested/run")).unwrap(),
                b"#!/bin/sh\n"
            );
            assert_ne!(
                fs::metadata(root.join("shape/nested/run"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o111,
                0
            );
            assert_eq!(fs::read(root.join("shape-")).unwrap(), b"ordinary add");
            assert_eq!(fs::read(root.join("untouched")).unwrap(), b"keep");
            assert!(!root.join(format!(".ravel/switch-{op}")).exists());
            let back = repo.record_switch_intent(&"main".parse().unwrap()).unwrap();
            repo.apply_pending_switch(back).unwrap();
            assert_eq!(fs::read(root.join("shape")).unwrap(), b"old file");
            assert_eq!(repo.current_branch().unwrap().as_str(), "main");
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn topology_verification_checks_frozen_rows_without_requiring_live_tree_shape() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let (repo, expanded, old, new) = expansion_fixture(root);
        let main = "main".parse().unwrap();
        for (destination, prior) in [(&expanded, &main), (&main, &expanded)] {
            let op = repo.record_switch_intent(destination).unwrap();
            for deep in [false, true] {
                assert_eq!(repo.verify(deep).unwrap().pending_worktree, Some(op));
            }
            // At this cut neither of the old/new anchor shapes necessarily
            // exists. Verification checks immutable graph and rows, not a
            // partially advanced worktree's physical shape.
            cut(root, op, "directory-backup", 0);
            assert!(!root.join("shape").exists());
            for deep in [false, true] {
                assert_eq!(repo.verify(deep).unwrap().pending_worktree, Some(op));
            }
            assert_eq!(&repo.current_branch().unwrap(), prior);
            let db = crate::repository::database(&root.join(".ravel"), false).unwrap();
            let (position, good_id): (usize, Vec<u8>) = db.query_row(
                "SELECT position,new_id FROM switch_paths WHERE operation=?1 AND new_id IS NOT NULL ORDER BY position LIMIT 1",
                [op.to_string()], |row| Ok((row.get(0)?,row.get(1)?)),
            ).unwrap();
            let alternate = repo.pool().put_blob(b"alternate".as_slice(), 9).unwrap();
            db.execute(
                "UPDATE switch_paths SET new_id=? WHERE operation=? AND position=?",
                rusqlite::params![alternate.0.as_slice(), op.to_string(), position],
            )
            .unwrap();
            assert!(
                repo.verify(true)
                    .unwrap_err()
                    .to_string()
                    .contains("immutable trees")
            );
            assert!(repo.apply_pending_switch(op).is_err());
            assert!(!root.join("shape").exists());
            db.execute(
                "UPDATE switch_paths SET new_id=? WHERE operation=? AND position=?",
                rusqlite::params![good_id, op.to_string(), position],
            )
            .unwrap();
            drop(db);
            repo.apply_pending_switch(op).unwrap();
            assert_eq!(repo.verify(true).unwrap().pending_worktree, None);
        }
        assert_eq!(repo.read_branch(&main).unwrap(), Some(old));
        assert_eq!(repo.read_branch(&expanded).unwrap(), Some(new));
        assert_eq!(fs::read(root.join("shape")).unwrap(), b"old file");
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn ordinary_merge_advances_file_directory_topology_across_process_cuts() {
        use crate::{format::MetadataObject, selector::Revision};
        let make_author = || Identity {
            name: b"Merge fixture".to_vec(),
            email: b"merge@example.test".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        };
        for three_way in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path();
            let (repo, source, old, new) = expansion_fixture(root);
            let main = "main".parse().unwrap();
            let before = if three_way {
                fs::write(root.join("extra"), b"independent history").unwrap();
                repo.stage_files(vec!["extra".parse().unwrap()]).unwrap();
                repo.commit_staged(&main, make_author(), b"independent edit".to_vec())
                    .unwrap()
            } else {
                old
            };
            let target = Revision::Commit(new);
            assert!(repo.plan_cherry_pick(&target, None).is_err());
            fs::write(root.join("shape"), b"private dirt").unwrap();
            assert!(
                repo.prepare_merge(&target, Some((make_author(), b"merge tree".to_vec())))
                    .is_err()
            );
            assert!(repo.pending_switch().unwrap().is_none());
            assert_eq!(fs::read(root.join("shape")).unwrap(), b"private dirt");
            fs::write(root.join("shape"), b"old file").unwrap();
            let prepared = repo
                .prepare_merge(&target, Some((make_author(), b"merge tree".to_vec())))
                .unwrap();
            let result = prepared.resulting_commit;
            let operation = prepared.operation.unwrap();
            cut(root, operation, "directory-backup", 0);
            assert_eq!(repo.read_branch(&main).unwrap(), Some(before));
            assert_eq!(repo.verify(true).unwrap().pending_worktree, Some(operation));
            repo.apply_pending_switch(operation).unwrap();
            assert_eq!(repo.read_branch(&main).unwrap(), Some(result));
            assert_eq!(repo.current_branch().unwrap(), main);
            assert_eq!(repo.read_branch(&source).unwrap(), Some(new));
            assert_eq!(fs::read(root.join("shape/a")).unwrap(), b"exact text");
            if three_way {
                assert_eq!(
                    repo.inspect_revision(&Revision::Commit(result))
                        .unwrap()
                        .commit
                        .parents,
                    [before, new]
                );
                assert_eq!(
                    fs::read(root.join("extra")).unwrap(),
                    b"independent history"
                );
            } else {
                assert_eq!(result, new);
            }
            let mut next = repo
                .inspect_revision(&Revision::Commit(old))
                .unwrap()
                .commit;
            next.parents = vec![result];
            next.message = b"collapse descendant".to_vec();
            let collapse = repo
                .pool()
                .put_metadata(&MetadataObject::Commit(next))
                .unwrap();
            let target = Revision::Commit(collapse);
            let foreign = root.join("shape/preserve");
            fs::create_dir(&foreign).unwrap();
            assert!(repo.prepare_merge(&target, None).is_err());
            assert!(foreign.is_dir());
            fs::remove_dir(foreign).unwrap();
            let collapse_op = repo
                .prepare_merge(&target, None)
                .unwrap()
                .operation
                .unwrap();
            let anchor = repo
                .pending_switch()
                .unwrap()
                .unwrap()
                .plan
                .changes
                .iter()
                .position(|(path, _)| path.as_str() == "shape")
                .unwrap();
            cut(root, collapse_op, "directory-install", anchor);
            assert_eq!(repo.read_branch(&main).unwrap(), Some(result));
            assert_eq!(
                repo.verify(true).unwrap().pending_worktree,
                Some(collapse_op)
            );
            repo.apply_pending_switch(collapse_op).unwrap();
            assert_eq!(repo.current_branch().unwrap(), main);
            assert_eq!(repo.read_branch(&main).unwrap(), Some(collapse));
            assert_eq!(repo.read_branch(&source).unwrap(), Some(new));
            assert_eq!(fs::read(root.join("shape")).unwrap(), b"old file");
            assert_eq!(fs::read(root.join("untouched")).unwrap(), b"keep");
            assert!(repo.verify(true).unwrap().pending_worktree.is_none());
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn expansion_never_overwrites_dirty_or_newly_occupied_anchor() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let (repo, destination, _, _) = expansion_fixture(root);
        fs::write(root.join("shape"), b"local edit").unwrap();
        assert!(repo.record_switch_intent(&destination).is_err());
        assert_eq!(fs::read(root.join("shape")).unwrap(), b"local edit");
        fs::write(root.join("shape"), b"old file").unwrap();
        let op = repo.record_switch_intent(&destination).unwrap();
        cut(root, op, "directory-backup", 0);
        fs::create_dir(root.join("shape")).unwrap();
        fs::write(root.join("shape/foreign"), b"local foreign").unwrap();
        assert!(repo.apply_pending_switch(op).is_err());
        assert_eq!(
            fs::read(root.join("shape/foreign")).unwrap(),
            b"local foreign"
        );
        let backup = root.join(format!(".ravel/switch-{op}/old-0"));
        assert_eq!(fs::read(backup).unwrap(), b"old file");
        assert_eq!(repo.current_branch().unwrap().as_str(), "main");
        fs::remove_file(root.join("shape/foreign")).unwrap();
        fs::remove_dir(root.join("shape")).unwrap();
        repo.apply_pending_switch(op).unwrap();
        assert_eq!(fs::read(root.join("shape/a")).unwrap(), b"exact text");
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn expansion_rejects_new_leaf_with_identical_bytes_but_no_stage_identity() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let (repo, destination, _, _) = expansion_fixture(root);
        let op = repo.record_switch_intent(&destination).unwrap();
        let pending = repo.pending_switch().unwrap().unwrap();
        let index = pending
            .plan
            .changes
            .iter()
            .position(|(p, _)| p.as_str() == "shape/a")
            .unwrap();
        cut(root, op, "directory-install", 0);
        let leaf = root.join("shape/a");
        fs::rename(&leaf, root.join("retained-file")).unwrap();
        fs::write(&leaf, b"exact text").unwrap();
        assert!(repo.apply_pending_switch(op).is_err());
        assert_eq!(repo.current_branch().unwrap().as_str(), "main");
        assert_eq!(fs::read(&leaf).unwrap(), b"exact text");
        fs::remove_file(&leaf).unwrap();
        let staged = root.join(format!(".ravel/switch-{op}/tree-new-{index}"));
        fs::hard_link(&staged, &leaf).unwrap();
        repo.apply_pending_switch(op).unwrap();
        assert_eq!(fs::read(leaf).unwrap(), b"exact text");
        assert_eq!(fs::read(root.join("retained-file")).unwrap(), b"exact text");
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn expansion_cancels_only_recognized_prepared_entries() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let (repo, destination, _, _) = expansion_fixture(root);
        let op = repo.record_switch_intent(&destination).unwrap();
        let pending = repo.pending_switch().unwrap().unwrap();
        let index = pending
            .plan
            .changes
            .iter()
            .position(|(p, _)| p.as_str() == "shape/a")
            .unwrap();
        cut(root, op, "directory-stage-entry", index);
        let foreign = root.join(format!(".ravel/switch-{op}/directory-0/foreign"));
        fs::write(&foreign, b"do not remove").unwrap();
        assert!(repo.cancel_prepared_switch(op).is_err());
        assert_eq!(fs::read(&foreign).unwrap(), b"do not remove");
        assert!(repo.pending_switch().unwrap().is_some());
        fs::remove_file(foreign).unwrap();
        assert!(repo.cancel_prepared_switch(op).unwrap());
        assert_eq!(fs::read(root.join("shape")).unwrap(), b"old file");
        assert!(!root.join(format!(".ravel/switch-{op}")).exists());
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    #[ignore = "requires an independently built older Ravel CLI"]
    fn expansion_legacy_cli_cannot_apply_or_unlink_private_prepared_work() {
        let legacy = std::env::var_os("RAVEL_LEGACY_SWITCH_CLI").unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let (repo, destination, _, _) = expansion_fixture(root);
        let op = repo.record_switch_intent(&destination).unwrap();
        let pending = repo.pending_switch().unwrap().unwrap();
        let index = pending
            .plan
            .changes
            .iter()
            .position(|(p, _)| p.as_str() == "shape/a")
            .unwrap();
        cut(root, op, "directory-stage-entry", index);
        let scratch = root.join(format!(".ravel/switch-{op}"));
        let retained = scratch.join(format!("tree-new-{index}"));
        let inode = std::os::unix::fs::MetadataExt::ino(&fs::metadata(&retained).unwrap());
        for rejected in ["--resume", "--abort-prepared"] {
            let result = Command::new(&legacy)
                .arg("--at")
                .arg(root)
                .args(["switch", rejected])
                .output()
                .unwrap();
            assert!(!result.status.success(), "{rejected}: {result:?}");
            assert_eq!(fs::read(root.join("shape")).unwrap(), b"old file");
            assert_eq!(fs::read(&retained).unwrap(), b"exact text");
            assert_eq!(
                std::os::unix::fs::MetadataExt::ino(&fs::metadata(&retained).unwrap()),
                inode
            );
            assert!(repo.pending_switch().unwrap().is_some());
        }
        repo.apply_pending_switch(op).unwrap();
        assert_eq!(fs::read(root.join("shape/a")).unwrap(), b"exact text");
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn collapse_keeps_the_exact_old_tree_until_recovery_publishes_the_file() {
        for (phase, at) in [
            ("stage-durable", "shape"),
            ("applying", "shape"),
            ("directory-backup", "shape"),
            ("directory-install", "shape"),
            ("before-commit", "shape"),
            ("after-commit", "shape"),
            ("directory-cleanup", "shape/a"),
            ("cleanup", "shape"),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path();
            let (repo, branch, old, new) = expansion_fixture(root);
            let main = "main".parse().unwrap();
            repo.apply_pending_switch(repo.record_switch_intent(&branch).unwrap())
                .unwrap();
            let op = repo.record_switch_intent(&main).unwrap();
            let pending = repo.pending_switch().unwrap().unwrap();
            let pos = pending
                .plan
                .changes
                .iter()
                .position(|(path, _)| path.as_str() == at)
                .unwrap();
            cut(root, op, phase, pos);
            let published = matches!(phase, "after-commit" | "directory-cleanup" | "cleanup");
            assert_eq!(
                repo.current_branch().unwrap(),
                if published {
                    main.clone()
                } else {
                    branch.clone()
                }
            );
            let saved = root.join(format!(".ravel/switch-{op}/directory-old-0"));
            if matches!(
                phase,
                "directory-backup" | "directory-install" | "before-commit"
            ) {
                assert_eq!(fs::read(saved.join("a")).unwrap(), b"exact text");
                assert_eq!(fs::read(saved.join("nested/run")).unwrap(), b"#!/bin/sh\n");
            }
            repo.apply_pending_switch(op).unwrap();
            assert_eq!(fs::read(root.join("shape")).unwrap(), b"old file");
            assert_eq!(fs::read(root.join("untouched")).unwrap(), b"keep");
            assert!(!root.join(format!(".ravel/switch-{op}")).exists());
            assert_eq!(repo.current_branch().unwrap(), main);
            assert_eq!(repo.read_branch(&main).unwrap(), Some(old));
            assert_eq!(repo.read_branch(&branch).unwrap(), Some(new));
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn collapse_rejects_untracked_directories_dirty_payloads_and_late_occupants() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let (repo, branch, _, _) = expansion_fixture(root);
        let main = "main".parse().unwrap();
        repo.apply_pending_switch(repo.record_switch_intent(&branch).unwrap())
            .unwrap();
        let foreign = root.join("shape/local");
        fs::create_dir(&foreign).unwrap();
        assert!(repo.record_switch_intent(&main).is_err());
        assert!(repo.pending_switch().unwrap().is_none());
        assert!(foreign.is_dir());
        fs::remove_dir(foreign).unwrap();
        let dirty = root.join("shape/a");
        fs::write(&dirty, b"local dirty").unwrap();
        assert!(repo.record_switch_intent(&main).is_err());
        assert_eq!(fs::read(&dirty).unwrap(), b"local dirty");
        fs::write(&dirty, b"exact text").unwrap();
        let op = repo.record_switch_intent(&main).unwrap();
        cut(root, op, "directory-backup", 0);
        fs::write(root.join("shape"), b"newly occupied").unwrap();
        assert!(repo.apply_pending_switch(op).is_err());
        assert_eq!(fs::read(root.join("shape")).unwrap(), b"newly occupied");
        assert_eq!(
            fs::read(root.join(format!(".ravel/switch-{op}/directory-old-0/a"))).unwrap(),
            b"exact text"
        );
        assert_eq!(repo.current_branch().unwrap(), branch);
        fs::remove_file(root.join("shape")).unwrap();
        repo.apply_pending_switch(op).unwrap();
        assert_eq!(fs::read(root.join("shape")).unwrap(), b"old file");
    }

    #[test]
    fn resume_switch_after_cut_at_each_physical_boundary() {
        for (tag, pos) in [
            ("stage-durable", 0),
            ("applying", 0),
            ("install", 0),
            ("backup", 1),
            ("install", 1),
            ("backup", 2),
            ("mkdir", 3),
            ("install", 3),
            ("before-commit", 0),
            ("after-commit", 0),
            ("cleanup", 1),
            ("cleaned-directory", 0),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path();
            let (repo, operation) = fixture(root);
            assert!(!repo.pending_switch().unwrap().unwrap().applying);
            drop(repo);
            cut(root, operation, tag, pos);
            let reopened = Repository::open(root).unwrap();
            if matches!(tag, "after-commit" | "cleanup" | "cleaned-directory") {
                assert_eq!(reopened.current_branch().unwrap().as_str(), "main");
                assert!(reopened.pending_switch().unwrap().is_none());
            } else {
                assert_eq!(reopened.current_branch().unwrap().as_str(), "topic");
                assert_eq!(
                    reopened.pending_switch().unwrap().unwrap().applying,
                    tag != "stage-durable"
                );
                assert!(reopened.workspace_status(true).is_err());
            }
            if tag != "stage-durable" {
                assert!(!reopened.cancel_prepared_switch(operation).unwrap());
            }
            reopened.apply_pending_switch(operation).unwrap();
            assert!(reopened.pending_switch().unwrap().is_none());
            reopened.cleanup_completed_switch(operation).unwrap();
            assert!(!root.join(format!(".ravel/switch-{operation}")).exists());
            assert_eq!(reopened.current_branch().unwrap().as_str(), "main");
            assert_eq!(fs::read(root.join("a-added")).unwrap(), b"add back");
            assert_eq!(fs::read(root.join("b-replace")).unwrap(), b"main");
            assert_ne!(
                fs::metadata(root.join("b-replace"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o100,
                0
            );
            assert!(!root.join("c-remove").exists());
            assert_eq!(
                fs::read(root.join("d-deep/level/file")).unwrap(),
                b"nested add"
            );
            assert_eq!(
                fs::read(root.join("keep")).unwrap(),
                b"unrelated local edits"
            );

            let redo = reopened
                .record_switch_intent(&"topic".parse().unwrap())
                .unwrap();
            reopened.apply_pending_switch(redo).unwrap();
            assert_eq!(reopened.current_branch().unwrap().as_str(), "topic");
            assert!(!root.join("a-added").exists());
            assert_eq!(fs::read(root.join("b-replace")).unwrap(), b"topic");
            assert_eq!(fs::read(root.join("c-remove")).unwrap(), b"remove");
        }
    }

    #[test]
    fn clean_replay_preserves_exact_source_and_atomic_receipt_across_process_cuts() {
        use crate::selector::Revision;
        for tag in ["backup", "before-commit", "after-commit"] {
            let fixture = tempfile::tempdir().unwrap();
            let root = fixture.path();
            let repo = Repository::initialize(root).unwrap();
            let main = "main".parse().unwrap();
            let pick = "pick".parse().unwrap();
            let mut who = Identity {
                name: b"Original".to_vec(),
                email: b"original@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            };
            fs::write(root.join("p"), b"before").unwrap();
            repo.stage_files(vec!["p".parse().unwrap()]).unwrap();
            let base = repo
                .commit_staged(&main, who.clone(), b"base".to_vec())
                .unwrap();
            fs::write(root.join("p"), b"after").unwrap();
            repo.stage_files(vec!["p".parse().unwrap()]).unwrap();
            let source = repo
                .commit_staged(&main, who.clone(), b"source".to_vec())
                .unwrap();
            repo.compare_and_set_branch(&pick, None, base).unwrap();
            let select = repo.record_switch_intent(&pick).unwrap();
            repo.apply_pending_switch(select).unwrap();
            fs::write(root.join("unrelated"), b"keep").unwrap();
            who.name = b"New Committer".to_vec();
            let prepared = repo
                .prepare_cherry_pick(&Revision::Commit(source), None, who)
                .unwrap()
                .unwrap();
            let result = prepared.resulting_commit;
            assert_ne!(result, source);
            assert_eq!(
                repo.pending_switch().unwrap().unwrap().plan.replay_source(),
                Some(prepared.source)
            );
            if tag == "backup" {
                let mut db = crate::repository::database(&root.join(".ravel"), false).unwrap();
                db.execute(
                    "DELETE FROM replay_intents WHERE operation=?1",
                    [prepared.operation.to_string()],
                )
                .unwrap();
                assert!(
                    repo.apply_pending_switch(prepared.operation)
                        .unwrap_err()
                        .to_string()
                        .contains("missing its exact source")
                );
                assert_eq!(fs::read(root.join("p")).unwrap(), b"before");
                assert_eq!(repo.read_branch(&pick).unwrap(), Some(base));
                let tx = db.transaction().unwrap();
                crate::replay::record_intent(&tx, prepared.operation, prepared.source).unwrap();
                tx.commit().unwrap();
            }
            cut(root, prepared.operation, tag, 0);
            let reopened = Repository::open(root).unwrap();
            let observed = reopened.replay_provenance(prepared.operation).unwrap();
            if tag == "after-commit" {
                assert_eq!(observed, Some(prepared.source));
                assert_eq!(reopened.read_branch(&pick).unwrap(), Some(result));
            } else {
                assert!(observed.is_none());
                assert_eq!(reopened.read_branch(&pick).unwrap(), Some(base));
            }
            reopened.apply_pending_switch(prepared.operation).unwrap();
            assert_eq!(
                reopened.replay_provenance(prepared.operation).unwrap(),
                Some(prepared.source)
            );
            assert_eq!(reopened.read_branch(&pick).unwrap(), Some(result));
            assert_eq!(reopened.read_branch(&main).unwrap(), Some(source));
            assert!(reopened.pending_switch().unwrap().is_none());
            assert_eq!(fs::read(root.join("p")).unwrap(), b"after");
            assert_eq!(fs::read(root.join("unrelated")).unwrap(), b"keep");
            let op = reopened.operation(prepared.operation).unwrap().unwrap();
            assert_eq!(op.kind, crate::operations::OperationKind::Commit);
            assert_eq!(op.before, Some(base));
            assert_eq!(op.after, result);
        }
    }

    #[test]
    fn resolved_replay_rejects_changed_choices_and_recovers_exactly_across_process_cuts() {
        use crate::{merge_state::Choice, replay::ReplayChoices, selector::Revision};
        for tag in ["backup", "before-commit", "after-commit"] {
            let fixture = tempfile::tempdir().unwrap();
            let root = fixture.path();
            let repo = Repository::initialize(root).unwrap();
            let main = "main".parse().unwrap();
            let target = "target".parse().unwrap();
            let who = Identity {
                name: b"Original".to_vec(),
                email: b"original@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            };
            let commit = |branch, content: &[u8]| {
                fs::write(root.join("p"), content).unwrap();
                repo.stage_files(vec!["p".parse().unwrap()]).unwrap();
                repo.commit_staged(branch, who.clone(), content.to_vec())
                    .unwrap()
            };
            let base = commit(&main, b"base");
            let source = commit(&main, b"from source");
            repo.compare_and_set_branch(&target, None, base).unwrap();
            let change = repo.record_switch_intent(&target).unwrap();
            repo.apply_pending_switch(change).unwrap();
            let ours = commit(&target, b"from destination");
            fs::write(root.join("untracked"), b"do not overwrite").unwrap();
            let selector = Revision::Commit(source);
            assert!(
                repo.prepare_cherry_pick(&selector, None, who.clone())
                    .is_err()
            );
            let wrong = ReplayChoices::from([("other".parse().unwrap(), Choice::Theirs)]);
            assert!(
                repo.prepare_cherry_pick_with_choices(&selector, None, who.clone(), wrong)
                    .is_err()
            );
            assert!(repo.pending_switch().unwrap().is_none());
            let selected = ReplayChoices::from([("p".parse().unwrap(), Choice::Theirs)]);
            let prepared = repo
                .prepare_cherry_pick_with_choices(&selector, None, who, selected.clone())
                .unwrap()
                .unwrap();
            assert_eq!(
                repo.pending_switch()
                    .unwrap()
                    .unwrap()
                    .plan
                    .replay_choices(),
                &selected
            );
            if tag == "backup" {
                let db = crate::repository::database(&root.join(".ravel"), false).unwrap();
                for wrong in ["[]", r#"[["p",1]]"#] {
                    db.execute("UPDATE replay_intents SET choices=?1", [wrong])
                        .unwrap();
                    assert!(repo.apply_pending_switch(prepared.operation).is_err());
                    assert_eq!(repo.read_branch(&target).unwrap(), Some(ours));
                    assert_eq!(fs::read(root.join("p")).unwrap(), b"from destination");
                }
                db.execute(
                    "UPDATE replay_intents SET choices=?1",
                    [crate::replay::encode_choices(&selected).unwrap()],
                )
                .unwrap();
            }
            cut(root, prepared.operation, tag, 0);
            let reopened = Repository::open(root).unwrap();
            reopened.apply_pending_switch(prepared.operation).unwrap();
            assert_eq!(
                reopened.replay_choices(prepared.operation).unwrap(),
                selected
            );
            assert_eq!(
                reopened.replay_provenance(prepared.operation).unwrap(),
                Some(prepared.source)
            );
            assert_eq!(
                reopened.read_branch(&target).unwrap(),
                Some(prepared.resulting_commit)
            );
            assert_eq!(reopened.read_branch(&main).unwrap(), Some(source));
            assert_eq!(
                reopened
                    .inspect_revision(&Revision::Commit(prepared.resulting_commit))
                    .unwrap()
                    .commit
                    .parents,
                [ours]
            );
            assert_eq!(fs::read(root.join("p")).unwrap(), b"from source");
            assert_eq!(
                fs::read(root.join("untracked")).unwrap(),
                b"do not overwrite"
            );
            reopened.verify(true).unwrap();
        }
    }

    #[test]
    fn edited_merge_resolution_and_ref_survive_process_cuts_together() {
        use crate::{
            format::{Commit, MetadataObject, TreeEntry},
            merge::StartedMerge,
            selector::Revision,
        };
        for tag in ["backup", "before-commit", "after-commit"] {
            let fixture = tempfile::tempdir().unwrap();
            let root = fixture.path();
            let repo = Repository::initialize(root).unwrap();
            let branch = "main".parse().unwrap();
            let who = Identity {
                name: b"Fixture".to_vec(),
                email: b"fixture@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            };
            let make = |bytes: &[u8], parent| {
                let blob = repo.pool().put_blob(bytes, bytes.len() as u64).unwrap();
                let tree = repo
                    .pool()
                    .put_metadata(&MetadataObject::Tree(vec![TreeEntry {
                        name: b"file".to_vec(),
                        mode: Mode::File,
                        child: blob,
                    }]))
                    .unwrap();
                repo.pool()
                    .put_metadata(&MetadataObject::Commit(Commit {
                        git_witness: None,
                        root: tree,
                        parents: Option::into_iter(parent).collect(),
                        author: who.clone(),
                        committer: who.clone(),
                        message: bytes.to_vec(),
                    }))
                    .unwrap()
            };
            let base = make(b"base", None);
            let ours = make(b"ours", Some(base));
            let theirs = make(b"theirs", Some(base));
            repo.compare_and_set_branch(&branch, None, ours).unwrap();
            fs::write(root.join("file"), b"ours").unwrap();
            let StartedMerge::Conflicted(draft) =
                repo.start_merge(&Revision::Commit(theirs), None).unwrap()
            else {
                panic!("expected ordinary merge conflict")
            };
            repo.choose_merge_file(
                draft.operation,
                &"file".parse().unwrap(),
                b"edited exactly",
                false,
            )
            .unwrap();
            let prepared = repo
                .prepare_resolved_merge(draft.operation, (who, b"resolved".to_vec()))
                .unwrap();
            let operation = prepared.operation.unwrap();
            assert_eq!(operation, draft.operation);
            assert!(repo.pending_merge().unwrap().is_none());
            cut(root, operation, tag, 0);
            let reopened = Repository::open(root).unwrap();
            if tag == "after-commit" {
                assert_eq!(
                    reopened.read_branch(&branch).unwrap(),
                    Some(prepared.resulting_commit)
                );
                assert!(reopened.pending_switch().unwrap().is_none());
            } else {
                assert_eq!(reopened.read_branch(&branch).unwrap(), Some(ours));
                assert_eq!(
                    reopened.pending_switch().unwrap().unwrap().operation,
                    operation
                );
            }
            reopened.apply_pending_switch(operation).unwrap();
            assert_eq!(fs::read(root.join("file")).unwrap(), b"edited exactly");
            let result = reopened
                .inspect_revision(&Revision::Current)
                .unwrap()
                .commit;
            assert_eq!(result.parents, [ours, theirs]);
            assert!(reopened.verify(true).is_ok());
        }
    }

    #[test]
    fn recovery_preserves_an_unexpected_file_and_the_original_backup() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let (repo, operation) = fixture(root);
        cut(root, operation, "backup", 1);
        let target = root.join("b-replace");
        fs::write(&target, b"external local work").unwrap();
        assert_eq!(
            repo.apply_pending_switch(operation).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(fs::read(target).unwrap(), b"external local work");
        assert_eq!(
            fs::read(root.join(format!(".ravel/switch-{operation}/old-1"))).unwrap(),
            b"topic"
        );
        assert_eq!(repo.current_branch().unwrap().as_str(), "topic");
        assert!(repo.pending_switch().unwrap().unwrap().applying);
    }
    #[test]
    fn a_symlink_ancestor_is_refused_before_any_file_transition() {
        let temp = tempfile::tempdir().unwrap();
        let original = tempfile::tempdir().unwrap();
        let root = temp.path();
        let (repo, operation) = fixture(root);
        std::os::unix::fs::symlink(original.path(), root.join("d-deep")).unwrap();
        assert!(repo.apply_pending_switch(operation).is_err());
        assert!(!repo.pending_switch().unwrap().unwrap().applying);
        assert!(!root.join("a-added").exists());
        assert_eq!(fs::read(root.join("b-replace")).unwrap(), b"topic");
        assert_eq!(fs::read(root.join("c-remove")).unwrap(), b"remove");
        assert!(fs::read_dir(original.path()).unwrap().next().is_none());
    }
    #[test]
    fn cleanup_never_discards_unrecognized_backup_bytes() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let (repo, operation) = fixture(root);
        cut(root, operation, "after-commit", 0);
        let scratch = root.join(format!(".ravel/switch-{operation}"));
        let changed = scratch.join("old-1");
        fs::write(&changed, b"do not discard this").unwrap();
        assert!(repo.cleanup_completed_switch(operation).is_err());
        assert_eq!(fs::read(changed).unwrap(), b"do not discard this");
        assert_eq!(fs::read(root.join("b-replace")).unwrap(), b"main");
        assert_eq!(repo.current_branch().unwrap().as_str(), "main");
    }
    #[test]
    fn cancellation_cleans_interrupted_prepared_staging_but_not_the_worktree() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let (repo, operation) = fixture(root);
        cut(root, operation, "stage-durable", 0);
        let scratch = root.join(format!(".ravel/switch-{operation}"));
        assert!(scratch.join("partial-0").is_file());
        assert!(repo.cancel_prepared_switch(operation).unwrap());
        assert!(!scratch.exists());
        assert_eq!(repo.current_branch().unwrap().as_str(), "topic");
        assert_eq!(fs::read(root.join("b-replace")).unwrap(), b"topic");
        assert!(!root.join("a-added").exists());
    }
    #[test]
    fn interrupted_ref_advance_keeps_active_branch_and_old_tip_until_resume() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let (repo, switch) = fixture(root);
        assert!(repo.cancel_prepared_switch(switch).unwrap());
        let topic = "topic".parse().unwrap();
        let original = repo.read_branch(&topic).unwrap().unwrap();
        let mut forward = repo
            .inspect_revision(&"main".parse().unwrap())
            .unwrap()
            .commit;
        forward.parents = vec![original];
        forward.message = b"advance topic to new content".to_vec();
        let new = repo
            .pool()
            .put_metadata(&crate::format::MetadataObject::Commit(forward))
            .unwrap();
        let merge = repo
            .prepare_merge(&crate::selector::Revision::Commit(new), None)
            .unwrap();
        let operation = merge.operation.unwrap();
        assert!(
            repo.pending_switch()
                .unwrap()
                .unwrap()
                .plan
                .advances_branch()
        );
        assert!(
            repo.compare_and_set_branch(&topic, Some(original), new)
                .is_err()
        );
        cut(root, operation, "backup", 1);
        let reopened = Repository::open(root).unwrap();
        assert_eq!(reopened.current_branch().unwrap(), topic);
        assert_eq!(reopened.read_branch(&topic).unwrap(), Some(original));
        reopened.apply_pending_switch(operation).unwrap();
        assert_eq!(reopened.current_branch().unwrap(), topic);
        assert_eq!(reopened.read_branch(&topic).unwrap(), Some(new));
        assert_eq!(fs::read(root.join("b-replace")).unwrap(), b"main");
        assert_eq!(
            fs::read(root.join("keep")).unwrap(),
            b"unrelated local edits"
        );
        assert!(reopened.pending_switch().unwrap().is_none());
        assert!(!root.join(format!(".ravel/switch-{operation}")).exists());
    }
    #[test]
    fn undo_receipt_is_atomic_with_its_ref_and_recovers_once() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let (repo, switch) = fixture(root);
        assert!(repo.cancel_prepared_switch(switch).unwrap());
        let old = repo.operations(1).unwrap().remove(0);
        assert_eq!(old.kind, crate::operations::OperationKind::Commit);
        let reversal = repo
            .prepare_reversal(
                old.id,
                false,
                Identity {
                    name: b"A".to_vec(),
                    email: b"a@example.test".to_vec(),
                    seconds: 2,
                    offset_minutes: 0,
                },
            )
            .unwrap();
        cut(root, reversal.operation, "before-commit", 0);
        let reopened = Repository::open(root).unwrap();
        assert!(reopened.operation(reversal.operation).unwrap().is_none());
        assert_eq!(
            reopened.read_branch(&"topic".parse().unwrap()).unwrap(),
            Some(old.after)
        );
        reopened.apply_pending_switch(reversal.operation).unwrap();
        reopened.apply_pending_switch(reversal.operation).unwrap();
        let row = reopened.operation(reversal.operation).unwrap().unwrap();
        assert_eq!(row.kind, crate::operations::OperationKind::Undo);
        assert_eq!(row.related, Some(old.id));
        assert_eq!(row.after, reversal.commit);
        assert_eq!(
            reopened
                .operations(20)
                .unwrap()
                .iter()
                .filter(|op| op.id == row.id)
                .count(),
            1
        );
        assert_eq!(
            fs::read(root.join("keep")).unwrap(),
            b"unrelated local edits"
        );
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    use crate::{
        format::{Commit, Identity, Kind, MetadataObject, TreeEntry},
        refs::BranchName,
    };
    use std::{fs, path::Path, process::Command};

    fn who() -> Identity {
        Identity {
            name: b"Fixture".to_vec(),
            email: b"fixture@example.test".to_vec(),
            seconds: 65700,
            offset_minutes: 0,
        }
    }

    fn ordinary_commit(repo: &Repository, root: &Path, bytes: &[u8]) -> ObjectId {
        fs::write(root.join("tracked"), bytes).unwrap();
        repo.stage_files(vec!["tracked".parse().unwrap()]).unwrap();
        repo.commit_staged(
            &"main".parse().unwrap(),
            who(),
            b"native Windows fixture".to_vec(),
        )
        .unwrap()
    }

    fn fixture(root: &Path) -> (Repository, ObjectId, ObjectId, BranchName) {
        let repo = Repository::initialize(root).unwrap();
        let before = ordinary_commit(&repo, root, b"earlier exact bytes");
        let after = ordinary_commit(&repo, root, b"later exact bytes");
        let destination = "earlier".parse().unwrap();
        repo.compare_and_set_branch(&destination, None, before)
            .unwrap();
        (repo, before, after, destination)
    }

    #[test]
    fn native_windows_checkout_cut_child() {
        let Some(root) = std::env::var_os("RAVEL_WINDOWS_SWITCH_CUT_ROOT") else {
            return;
        };
        let operation = std::env::var("RAVEL_WINDOWS_SWITCH_CUT_OP")
            .unwrap()
            .parse()
            .unwrap();
        let phase = std::env::var("RAVEL_WINDOWS_SWITCH_CUT_PHASE").unwrap();
        let repo = Repository::open(Path::new(&root)).unwrap();
        repo.apply_switch_with(operation, |point, _| {
            if point == phase {
                std::process::exit(89);
            }
        })
        .unwrap();
        panic!("Windows checkout cut boundary not reached");
    }

    fn case_fixture(root: &Path) -> (Repository, BranchName, ObjectId, ObjectId) {
        let repo = Repository::initialize(root).unwrap();
        let main = "main".parse().unwrap();
        let target = "retitled".parse().unwrap();
        fs::create_dir(root.join("docs")).unwrap();
        fs::write(root.join("docs/Guide.md"), b"original article").unwrap();
        fs::write(root.join("docs/untracked"), b"private neighbor").unwrap();
        repo.stage_files(vec!["docs/Guide.md".parse().unwrap()])
            .unwrap();
        let old = repo
            .commit_staged(&main, who(), b"old spelling".to_vec())
            .unwrap();
        let pool = repo.pool();
        let new_bytes: &[u8] = b"revised article";
        let body = pool.put_blob(new_bytes, new_bytes.len() as u64).unwrap();
        let docs = pool
            .put_metadata(&MetadataObject::Tree(vec![TreeEntry {
                name: b"guide.md".to_vec(),
                mode: Mode::File,
                child: body,
            }]))
            .unwrap();
        let tree = pool
            .put_metadata(&MetadataObject::Tree(vec![TreeEntry {
                name: b"docs".to_vec(),
                mode: Mode::Directory,
                child: docs,
            }]))
            .unwrap();
        let new = pool
            .put_metadata(&MetadataObject::Commit(Commit {
                git_witness: None,
                root: tree,
                parents: vec![old],
                author: who(),
                committer: who(),
                message: b"new spelling".to_vec(),
            }))
            .unwrap();
        repo.compare_and_set_branch(&target, None, new).unwrap();
        (repo, target, old, new)
    }

    fn case_cut(root: &Path, operation: Uuid, phase: &str) {
        let cut = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "checkout::windows_tests::native_windows_checkout_cut_child",
            ])
            .env("RAVEL_WINDOWS_SWITCH_CUT_ROOT", root)
            .env("RAVEL_WINDOWS_SWITCH_CUT_OP", operation.to_string())
            .env("RAVEL_WINDOWS_SWITCH_CUT_PHASE", phase)
            .output()
            .unwrap();
        assert_eq!(cut.status.code(), Some(89), "{phase}: {cut:?}");
    }

    fn check_physical_spelling(root: &Path, expected: &str) {
        let mut observed: Vec<_> = fs::read_dir(root.join("docs"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        observed.sort_unstable();
        assert_eq!(observed, [expected, "untracked"]);
    }

    #[test]
    fn windows_case_leaf_switch_binds_the_two_physical_names_and_recovers() {
        for phase in [
            "stage-durable",
            "applying",
            "case-leaf-backup",
            "case-leaf-install",
            "before-commit",
            "after-commit",
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path();
            let (repo, other, old, new) = case_fixture(root);
            let main: BranchName = "main".parse().unwrap();
            for (before, target, spelling, contents) in [
                (&main, &other, "guide.md", b"revised article".as_slice()),
                (&other, &main, "Guide.md", b"original article".as_slice()),
            ] {
                let operation = repo.record_switch_intent(target).unwrap();
                case_cut(root, operation, phase);
                let fresh = Repository::open(root).unwrap();
                if phase != "after-commit" {
                    assert_eq!(&fresh.current_branch().unwrap(), before);
                    assert_eq!(
                        fresh.verify(true).unwrap().pending_worktree,
                        Some(operation)
                    );
                }
                fresh.apply_pending_switch(operation).unwrap();
                assert_eq!(&fresh.current_branch().unwrap(), target);
                assert_eq!(fresh.read_branch(&main).unwrap(), Some(old));
                assert_eq!(fresh.read_branch(&other).unwrap(), Some(new));
                assert!(fresh.workspace_status(false).unwrap().is_empty());
                assert!(fresh.pending_switch().unwrap().is_none());
                assert!(!root.join(format!(".ravel/switch-{operation}")).exists());
                check_physical_spelling(root, spelling);
                assert_eq!(
                    fs::read(root.join("docs").join(spelling)).unwrap(),
                    contents
                );
                assert_eq!(
                    fs::read(root.join("docs/untracked")).unwrap(),
                    b"private neighbor"
                );
            }
        }
    }

    #[test]
    fn windows_case_leaf_reversal_preserves_exact_operation_ancestry_and_spelling() {
        use crate::{operations::OperationKind, selector::Revision};
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let (repo, topic, base, advanced) = case_fixture(root);
        let main: BranchName = "main".parse().unwrap();
        let merge = repo
            .prepare_merge(&Revision::Commit(advanced), None)
            .unwrap()
            .operation
            .unwrap();
        repo.apply_pending_switch(merge).unwrap();
        assert_eq!(repo.current_branch().unwrap(), main);
        assert_eq!(repo.read_branch(&main).unwrap(), Some(advanced));
        check_physical_spelling(root, "guide.md");
        // An operation receipt is not permission to overwrite a new local edit.
        let work = root.join("docs/guide.md");
        fs::write(&work, b"new local bytes").unwrap();
        assert!(repo.prepare_reversal(merge, false, who()).is_err());
        assert!(repo.pending_switch().unwrap().is_none());
        assert_eq!(fs::read(&work).unwrap(), b"new local bytes");
        fs::write(&work, b"revised article").unwrap();

        let undo = repo.prepare_reversal(merge, false, who()).unwrap();
        case_cut(root, undo.operation, "case-leaf-backup");
        let reopen = Repository::open(root).unwrap();
        assert_eq!(reopen.read_branch(&main).unwrap(), Some(advanced));
        assert_eq!(
            reopen.verify(true).unwrap().pending_worktree,
            Some(undo.operation)
        );
        reopen.apply_pending_switch(undo.operation).unwrap();
        check_physical_spelling(root, "Guide.md");
        assert_eq!(
            fs::read(root.join("docs/Guide.md")).unwrap(),
            b"original article"
        );
        let start = crate::history::load_commit(&reopen, base).unwrap();
        let undone = crate::history::load_commit(&reopen, undo.commit).unwrap();
        assert_eq!(undone.root, start.root);
        assert_eq!(undone.parents, [advanced]);
        let record = reopen.operation(undo.operation).unwrap().unwrap();
        assert_eq!(record.kind, OperationKind::Undo);
        assert_eq!(record.related, Some(merge));

        let redo = reopen
            .prepare_reversal(undo.operation, true, who())
            .unwrap();
        case_cut(root, redo.operation, "case-leaf-install");
        let recover = Repository::open(root).unwrap();
        assert_eq!(recover.read_branch(&main).unwrap(), Some(undo.commit));
        assert_eq!(
            recover.verify(true).unwrap().pending_worktree,
            Some(redo.operation)
        );
        recover.apply_pending_switch(redo.operation).unwrap();
        check_physical_spelling(root, "guide.md");
        let current = crate::history::load_commit(&recover, redo.commit).unwrap();
        assert_eq!(current.parents, [undo.commit]);
        assert_eq!(
            current.root,
            crate::history::load_commit(&recover, advanced)
                .unwrap()
                .root
        );
        assert_eq!(recover.read_branch(&topic).unwrap(), Some(advanced));
        let record = recover.operation(redo.operation).unwrap().unwrap();
        assert_eq!(record.kind, OperationKind::Redo);
        assert_eq!(record.related, Some(undo.operation));
        assert_eq!(
            fs::read(root.join("docs/untracked")).unwrap(),
            b"private neighbor"
        );
        assert!(recover.workspace_status(false).unwrap().is_empty());
        assert!(recover.verify(true).unwrap().pending_worktree.is_none());
    }

    #[test]
    fn windows_case_leaf_resume_does_not_replace_an_unknown_alias() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let (repo, target, _, _) = case_fixture(root);
        let work = root.join("docs/Guide.md");
        fs::write(&work, b"dirty original").unwrap();
        assert!(repo.record_switch_intent(&target).is_err());
        assert_eq!(fs::read(&work).unwrap(), b"dirty original");
        assert!(repo.pending_switch().unwrap().is_none());
        fs::write(&work, b"original article").unwrap();
        let mut permissions = fs::metadata(&work).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&work, permissions.clone()).unwrap();
        assert!(repo.record_switch_intent(&target).is_err());
        permissions.set_readonly(false);
        fs::set_permissions(&work, permissions).unwrap();
        let operation = repo.record_switch_intent(&target).unwrap();
        case_cut(root, operation, "case-leaf-backup");
        let foreign = root.join("docs/Guide.MD");
        fs::write(&foreign, b"keep this unplanned entry").unwrap();
        let fresh = Repository::open(root).unwrap();
        assert!(fresh.apply_pending_switch(operation).is_err());
        assert_eq!(fs::read(&foreign).unwrap(), b"keep this unplanned entry");
        assert_eq!(fresh.current_branch().unwrap().as_str(), "main");
        assert_eq!(
            fresh.verify(true).unwrap().pending_worktree,
            Some(operation)
        );
        fs::remove_file(&foreign).unwrap();
        fresh.apply_pending_switch(operation).unwrap();
        check_physical_spelling(root, "guide.md");
    }

    #[test]
    fn windows_regular_switch_recovers_after_backup_install_and_ref_commit() {
        for phase in ["stage-durable", "backup", "install", "after-commit"] {
            let tmp = tempfile::tempdir().unwrap();
            let (repo, before, after, destination) = fixture(tmp.path());
            let operation = repo.record_switch_intent(&destination).unwrap();
            let cut = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "checkout::windows_tests::native_windows_checkout_cut_child",
                ])
                .env("RAVEL_WINDOWS_SWITCH_CUT_ROOT", tmp.path())
                .env("RAVEL_WINDOWS_SWITCH_CUT_OP", operation.to_string())
                .env("RAVEL_WINDOWS_SWITCH_CUT_PHASE", phase)
                .status()
                .unwrap();
            assert_eq!(cut.code(), Some(89), "{phase}");
            let fresh = Repository::open(tmp.path()).unwrap();
            fresh.apply_pending_switch(operation).unwrap();
            assert_eq!(fresh.current_branch().unwrap(), destination, "{phase}");
            assert_eq!(fresh.read_branch(&destination).unwrap(), Some(before));
            assert_eq!(
                fresh.read_branch(&"main".parse().unwrap()).unwrap(),
                Some(after)
            );
            assert_eq!(
                fs::read(tmp.path().join("tracked")).unwrap(),
                b"earlier exact bytes"
            );
            assert!(fresh.pending_switch().unwrap().is_none());
            fresh.cleanup_completed_switch(operation).unwrap();
            assert!(
                !tmp.path()
                    .join(".ravel")
                    .join(format!("switch-{operation}"))
                    .exists()
            );
            fresh.verify(true).unwrap();
        }
    }

    #[test]
    fn windows_topology_recovers_both_directions_from_the_exact_journal() {
        use super::topology_test_fixture::expansion_fixture;

        for phase in [
            "applying",
            "directory-backup",
            "directory-install",
            "after-commit",
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path();
            let (repo, expanded, old, new) = expansion_fixture(root);
            let main = "main".parse().unwrap();
            for (target, before) in [(&expanded, &main), (&main, &expanded)] {
                let operation = repo.record_switch_intent(target).unwrap();
                let cut = Command::new(std::env::current_exe().unwrap())
                    .args([
                        "--exact",
                        "checkout::windows_tests::native_windows_checkout_cut_child",
                    ])
                    .env("RAVEL_WINDOWS_SWITCH_CUT_ROOT", root)
                    .env("RAVEL_WINDOWS_SWITCH_CUT_OP", operation.to_string())
                    .env("RAVEL_WINDOWS_SWITCH_CUT_PHASE", phase)
                    .output()
                    .unwrap();
                assert_eq!(cut.status.code(), Some(89), "{phase}: {cut:?}");
                let fresh = Repository::open(root).unwrap();
                if phase != "after-commit" {
                    assert_eq!(&fresh.current_branch().unwrap(), before);
                    assert_eq!(
                        fresh.verify(true).unwrap().pending_worktree,
                        Some(operation)
                    );
                }
                fresh.apply_pending_switch(operation).unwrap();
                assert_eq!(&fresh.current_branch().unwrap(), target);
                assert_eq!(fresh.read_branch(&main).unwrap(), Some(old));
                assert_eq!(fresh.read_branch(&expanded).unwrap(), Some(new));
                assert!(fresh.pending_switch().unwrap().is_none());
                assert!(!root.join(format!(".ravel/switch-{operation}")).exists());
                assert_eq!(fs::read(root.join("untouched")).unwrap(), b"keep");
                if target == &expanded {
                    assert_eq!(fs::read(root.join("shape/a")).unwrap(), b"exact text");
                    assert_eq!(
                        fs::read(root.join("shape/nested/run")).unwrap(),
                        b"#!/bin/sh\n"
                    );
                } else {
                    assert_eq!(fs::read(root.join("shape")).unwrap(), b"old file");
                }
                assert!(fresh.workspace_status(false).unwrap().is_empty());
            }
        }
    }

    #[test]
    fn windows_topology_blocks_unknown_shapes_and_resumes_after_locked_descendant() {
        use super::topology_test_fixture::expansion_fixture;

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let (repo, expanded, old, new) = expansion_fixture(root);
        let main = "main".parse().unwrap();
        let expand = repo.record_switch_intent(&expanded).unwrap();
        repo.apply_pending_switch(expand).unwrap();
        fs::write(root.join("shape/foreign"), b"preserve").unwrap();
        assert!(repo.record_switch_intent(&main).is_err());
        assert_eq!(fs::read(root.join("shape/foreign")).unwrap(), b"preserve");
        assert!(repo.pending_switch().unwrap().is_none());
        fs::remove_file(root.join("shape/foreign")).unwrap();

        let original_name = root.join("shape/a");
        let renamed = root.join("shape/intermediate");
        let alias = root.join("shape/A");
        fs::rename(&original_name, &renamed).unwrap();
        fs::rename(&renamed, &alias).unwrap();
        assert!(repo.record_switch_intent(&main).is_err());
        assert_eq!(fs::read(&alias).unwrap(), b"exact text");
        fs::rename(&alias, &renamed).unwrap();
        fs::rename(&renamed, &original_name).unwrap();

        let path = root.join("shape/a");
        let original = fs::metadata(&path).unwrap().permissions();
        let mut readonly = original.clone();
        readonly.set_readonly(true);
        fs::set_permissions(&path, readonly).unwrap();
        let outcome = repo.record_switch_intent(&main);
        fs::set_permissions(&path, original).unwrap();
        assert!(outcome.is_err());
        assert!(repo.pending_switch().unwrap().is_none());

        let collapse = repo.record_switch_intent(&main).unwrap();
        let locked = fs::File::open(path).unwrap();
        assert!(repo.apply_pending_switch(collapse).is_err());
        assert_eq!(repo.current_branch().unwrap(), expanded);
        assert_eq!(repo.read_branch(&main).unwrap(), Some(old));
        assert_eq!(repo.read_branch(&expanded).unwrap(), Some(new));
        assert_eq!(repo.pending_switch().unwrap().unwrap().operation, collapse);
        assert_eq!(fs::read(root.join("shape/a")).unwrap(), b"exact text");
        drop(locked);
        repo.apply_pending_switch(collapse).unwrap();
        assert_eq!(repo.current_branch().unwrap(), main);
        assert_eq!(fs::read(root.join("shape")).unwrap(), b"old file");
    }

    #[test]
    fn windows_fast_forward_adopts_topology_without_moving_source_ref() {
        use super::topology_test_fixture::expansion_fixture;
        use crate::selector::Revision;

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let (repo, expanded, old, new) = expansion_fixture(root);
        let main = "main".parse().unwrap();
        let prepared = repo.prepare_merge(&Revision::Commit(new), None).unwrap();
        let operation = prepared.operation.unwrap();
        assert_eq!(repo.read_branch(&main).unwrap(), Some(old));
        repo.apply_pending_switch(operation).unwrap();
        assert_eq!(repo.current_branch().unwrap(), main);
        assert_eq!(repo.read_branch(&main).unwrap(), Some(new));
        assert_eq!(repo.read_branch(&expanded).unwrap(), Some(new));
        assert_eq!(fs::read(root.join("shape/a")).unwrap(), b"exact text");
        assert!(repo.verify(true).unwrap().pending_worktree.is_none());
    }

    #[test]
    fn windows_exact_checkout_spelling_does_not_enumerate_unrelated_siblings() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("MiXeD");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("Payload.txt"), b"exact").unwrap();
        fs::write(dir.join("not-in-the-plan"), b"untouched").unwrap();
        let root = Dir::open_ambient_dir(tmp.path(), ambient_authority()).unwrap();
        let device = root.dir_metadata().unwrap().dev();
        let mut proof = WindowsSpelling::new();
        proof.remaining = 0;
        windows_exact_path(
            &root,
            &"MiXeD/Payload.txt".parse().unwrap(),
            device,
            &mut proof,
        )
        .unwrap();
        assert!(proof.directories.is_empty());
        let mut alias_proof = WindowsSpelling::new();
        for alias in ["mixed/Payload.txt", "MiXeD/payload.TXT"] {
            if tmp.path().join(alias).exists() {
                let error =
                    windows_exact_path(&root, &alias.parse().unwrap(), device, &mut alias_proof)
                        .unwrap_err();
                assert!(error.to_string().contains("casing"), "{error}");
            }
        }
        assert_eq!(fs::read(dir.join("not-in-the-plan")).unwrap(), b"untouched");
    }

    #[test]
    fn windows_checkout_rejects_aliases_and_readonly_but_retains_logical_mode() {
        let tmp = tempfile::tempdir().unwrap();
        let (repo, _, after, destination) = fixture(tmp.path());
        let exact = tmp.path().join("tracked");
        let renamed = tmp.path().join("renaming-intermediate");
        let alias = tmp.path().join("Tracked");
        fs::rename(&exact, &renamed).unwrap();
        fs::rename(&renamed, &alias).unwrap();
        let resolves_alias = exact.is_file();
        let error = repo.record_switch_intent(&destination).unwrap_err();
        if resolves_alias {
            assert!(error.to_string().contains("casing"), "{error}");
        }
        assert!(repo.pending_switch().unwrap().is_none());
        assert_eq!(fs::read(&alias).unwrap(), b"later exact bytes");
        fs::rename(&alias, &renamed).unwrap();
        fs::rename(&renamed, &exact).unwrap();
        let original = fs::metadata(&exact).unwrap().permissions();
        let mut readonly = original.clone();
        readonly.set_readonly(true);
        fs::set_permissions(&exact, readonly).unwrap();
        let error = repo.record_switch_intent(&destination).unwrap_err();
        fs::set_permissions(&exact, original).unwrap();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(repo.pending_switch().unwrap().is_none());

        let current = repo.pool().get_metadata(after, Kind::Commit).unwrap();
        let MetadataObject::Commit(c) = current else {
            panic!("fixture missing commit");
        };
        let MetadataObject::Tree(tree) = repo.pool().get_metadata(c.root, Kind::Tree).unwrap()
        else {
            panic!("fixture missing tree");
        };
        let unchanged_blob = tree[0].child;
        let tree = repo
            .pool()
            .put_metadata(&MetadataObject::Tree(vec![TreeEntry {
                name: b"tracked".to_vec(),
                mode: Mode::Executable,
                child: unchanged_blob,
            }]))
            .unwrap();
        let foreign = repo
            .pool()
            .put_metadata(&MetadataObject::Commit(Commit {
                git_witness: None,
                root: tree,
                parents: vec![after],
                author: who(),
                committer: who(),
                message: b"foreign executable".to_vec(),
            }))
            .unwrap();
        let special = "foreign".parse().unwrap();
        repo.compare_and_set_branch(&special, None, foreign)
            .unwrap();
        let operation = repo.record_switch_intent(&special).unwrap();
        repo.apply_pending_switch(operation).unwrap();
        repo.cleanup_completed_switch(operation).unwrap();
        assert!(repo.pending_switch().unwrap().is_none());
        assert_eq!(fs::read(&exact).unwrap(), b"later exact bytes");
        assert_eq!(repo.current_branch().unwrap().as_str(), "foreign");
        let tracked = "tracked".parse().unwrap();
        assert!(
            crate::status::compare_file(
                &Dir::open_ambient_dir(tmp.path(), ambient_authority()).unwrap(),
                &tracked,
                (Mode::Executable, unchanged_blob)
            )
            .unwrap()
            .is_none()
        );
        fs::write(&exact, b"edited on Windows").unwrap();
        assert_eq!(
            repo.stage_files(vec![tracked]).unwrap()[0].mode,
            Mode::Executable
        );
        repo.verify(true).unwrap();
    }
    #[test]
    fn windows_fast_forward_merge_finishes_exactly_after_a_worktree_cut() {
        let tmp = tempfile::tempdir().unwrap();
        let (repo, before, after, branch) = fixture(tmp.path());
        repo.apply_pending_switch(repo.record_switch_intent(&branch).unwrap())
            .unwrap();
        assert_eq!(repo.read_branch(&branch).unwrap(), Some(before));
        let prepared = repo
            .prepare_merge(&crate::selector::Revision::Commit(after), None)
            .unwrap();
        let op = prepared.operation.unwrap();
        let cut = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "checkout::windows_tests::native_windows_checkout_cut_child",
            ])
            .env("RAVEL_WINDOWS_SWITCH_CUT_ROOT", tmp.path())
            .env("RAVEL_WINDOWS_SWITCH_CUT_OP", op.to_string())
            .env("RAVEL_WINDOWS_SWITCH_CUT_PHASE", "backup")
            .status()
            .unwrap();
        assert_eq!(cut.code(), Some(89));
        let reopened = Repository::open(tmp.path()).unwrap();
        assert_eq!(reopened.read_branch(&branch).unwrap(), Some(before));
        reopened.apply_pending_switch(op).unwrap();
        reopened.cleanup_completed_switch(op).unwrap();
        assert_eq!(reopened.read_branch(&branch).unwrap(), Some(after));
        assert_eq!(
            reopened.read_branch(&"main".parse().unwrap()).unwrap(),
            Some(after)
        );
        assert_eq!(
            fs::read(tmp.path().join("tracked")).unwrap(),
            b"later exact bytes"
        );
        reopened.verify(true).unwrap();
    }
}

#[cfg(all(test, any(unix, windows)))]
mod history_recovery_tests {
    use super::*;
    use crate::{format::Identity, refs::BranchName};
    use std::{fs, path::Path, process::Command};

    fn who() -> Identity {
        Identity {
            name: b"Fixture".to_vec(),
            email: b"fixture@example.test".to_vec(),
            seconds: 65700,
            offset_minutes: 0,
        }
    }

    fn ordinary_commit(repo: &Repository, root: &Path, bytes: &[u8]) -> ObjectId {
        fs::write(root.join("tracked"), bytes).unwrap();
        repo.stage_files(vec!["tracked".parse().unwrap()]).unwrap();
        repo.commit_staged(
            &"main".parse().unwrap(),
            who(),
            b"native writable history fixture".to_vec(),
        )
        .unwrap()
    }

    fn fixture(root: &Path) -> (Repository, ObjectId, ObjectId, BranchName) {
        let repo = Repository::initialize(root).unwrap();
        let before = ordinary_commit(&repo, root, b"earlier exact bytes");
        let after = ordinary_commit(&repo, root, b"later exact bytes");
        let destination = "earlier".parse().unwrap();
        repo.compare_and_set_branch(&destination, None, before)
            .unwrap();
        (repo, before, after, destination)
    }

    #[test]
    fn history_cut_child() {
        let Some(root) = std::env::var_os("RAVEL_HISTORY_OP_CUT_ROOT") else {
            return;
        };
        let operation = std::env::var("RAVEL_HISTORY_OP_CUT_OP")
            .unwrap()
            .parse()
            .unwrap();
        let target = std::env::var("RAVEL_HISTORY_OP_CUT_PHASE").unwrap();
        Repository::open(Path::new(&root))
            .unwrap()
            .apply_switch_with(operation, |phase, _| {
                if phase == target {
                    std::process::exit(91);
                }
            })
            .unwrap();
        panic!("native operation did not reach its process cut");
    }

    fn native_cut(root: &Path, operation: Uuid, phase: &str) {
        let cut = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "checkout::history_recovery_tests::history_cut_child",
            ])
            .env("RAVEL_HISTORY_OP_CUT_ROOT", root)
            .env("RAVEL_HISTORY_OP_CUT_OP", operation.to_string())
            .env("RAVEL_HISTORY_OP_CUT_PHASE", phase)
            .status()
            .unwrap();
        assert_eq!(cut.code(), Some(91), "{phase}");
    }

    #[test]
    fn resolved_replay_preserves_source_history_across_real_cuts() {
        use crate::{
            replay::{Choice, ReplayChoices},
            selector::Revision,
        };
        for phase in [
            "stage-durable",
            "backup",
            "install",
            "before-commit",
            "after-commit",
        ] {
            let root = tempfile::tempdir().unwrap();
            let path = root.path();
            let (repo, before, source, destination) = fixture(path);
            repo.apply_pending_switch(repo.record_switch_intent(&destination).unwrap())
                .unwrap();
            fs::write(path.join("tracked"), b"independent competing destination").unwrap();
            fs::write(path.join("unrelated"), b"leave me alone").unwrap();
            let tracked: RepoPath = "tracked".parse().unwrap();
            repo.stage_files(vec![tracked.clone()]).unwrap();
            let old_tip = repo
                .commit_staged(&destination, who(), b"destination-only change".to_vec())
                .unwrap();
            let pick = Revision::Commit(source);
            assert!(repo.prepare_cherry_pick(&pick, None, who()).is_err());
            assert!(repo.pending_switch().unwrap().is_none());
            assert_eq!(
                fs::read(path.join("tracked")).unwrap(),
                b"independent competing destination"
            );
            let mut choices = ReplayChoices::new();
            choices.insert(tracked, Choice::Theirs);
            let planned = repo
                .prepare_cherry_pick_with_choices(&pick, None, who(), choices.clone())
                .unwrap()
                .unwrap();
            assert_eq!(planned.source.parent, Some(before));
            assert_eq!(planned.source.commit, source);
            native_cut(path, planned.operation, phase);
            let reopened = Repository::open(path).unwrap();
            if phase != "after-commit" {
                assert_eq!(reopened.read_branch(&destination).unwrap(), Some(old_tip));
                assert!(
                    reopened
                        .replay_provenance(planned.operation)
                        .unwrap()
                        .is_none()
                );
            }
            reopened.apply_pending_switch(planned.operation).unwrap();
            reopened.apply_pending_switch(planned.operation).unwrap();
            reopened
                .cleanup_completed_switch(planned.operation)
                .unwrap();
            assert_eq!(
                reopened.read_branch(&destination).unwrap(),
                Some(planned.resulting_commit)
            );
            assert_eq!(
                reopened.read_branch(&"main".parse().unwrap()).unwrap(),
                Some(source)
            );
            assert_eq!(
                crate::history::load_commit(&reopened, planned.resulting_commit)
                    .unwrap()
                    .parents,
                [old_tip]
            );
            assert_eq!(
                reopened.replay_provenance(planned.operation).unwrap(),
                Some(planned.source)
            );
            assert_eq!(reopened.replay_choices(planned.operation).unwrap(), choices);
            assert_eq!(
                fs::read(path.join("tracked")).unwrap(),
                b"later exact bytes"
            );
            assert_eq!(fs::read(path.join("unrelated")).unwrap(), b"leave me alone");
            assert!(reopened.pending_switch().unwrap().is_none());
            reopened.verify(true).unwrap();
        }
    }

    #[test]
    fn undo_and_redo_continue_with_exact_ancestry_and_refuse_tampered_provenance() {
        use crate::operations::OperationKind;
        for phase in ["backup", "install", "before-commit", "after-commit"] {
            let root = tempfile::tempdir().unwrap();
            let path = root.path();
            let (repo, before, after, _) = fixture(path);
            let main = "main".parse().unwrap();
            let original = repo.reflog(&main, 1).unwrap().remove(0);
            assert_eq!(original.after, after);
            assert_eq!(original.before, Some(before));
            let undo = repo.prepare_reversal(original.id, false, who()).unwrap();
            let db = crate::repository::database(&path.join(".ravel"), false).unwrap();
            db.execute(
                "UPDATE operation_events SET subject='wrong' WHERE id=?1",
                [original.id.to_string()],
            )
            .unwrap();
            assert_eq!(
                repo.apply_pending_switch(undo.operation)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::InvalidData
            );
            assert_eq!(
                fs::read(path.join("tracked")).unwrap(),
                b"later exact bytes"
            );
            assert_eq!(repo.read_branch(&main).unwrap(), Some(after));
            db.execute(
                "UPDATE operation_events SET subject='main' WHERE id=?1",
                [original.id.to_string()],
            )
            .unwrap();
            drop(db);
            native_cut(path, undo.operation, phase);
            let reopened = Repository::open(path).unwrap();
            reopened.apply_pending_switch(undo.operation).unwrap();
            let receipt = reopened.operation(undo.operation).unwrap().unwrap();
            assert_eq!(receipt.kind, OperationKind::Undo);
            assert_eq!(receipt.related, Some(original.id));
            assert_eq!(
                crate::history::load_commit(&reopened, undo.commit)
                    .unwrap()
                    .parents,
                [after]
            );
            assert_eq!(
                fs::read(path.join("tracked")).unwrap(),
                b"earlier exact bytes"
            );
            let redo = reopened
                .prepare_reversal(undo.operation, true, who())
                .unwrap();
            native_cut(path, redo.operation, phase);
            let final_view = Repository::open(path).unwrap();
            final_view.apply_pending_switch(redo.operation).unwrap();
            final_view.apply_pending_switch(redo.operation).unwrap();
            final_view.cleanup_completed_switch(redo.operation).unwrap();
            let receipt = final_view.operation(redo.operation).unwrap().unwrap();
            assert_eq!(receipt.kind, OperationKind::Redo);
            assert_eq!(receipt.related, Some(undo.operation));
            assert_eq!(final_view.read_branch(&main).unwrap(), Some(redo.commit));
            assert_eq!(
                crate::history::load_commit(&final_view, redo.commit)
                    .unwrap()
                    .parents,
                [undo.commit]
            );
            assert_eq!(
                fs::read(path.join("tracked")).unwrap(),
                b"later exact bytes"
            );
            final_view.verify(true).unwrap();
        }
    }
}

#[cfg(test)]
mod stage_remove_cut_tests {
    use super::*;
    use crate::format::Identity;
    use std::{fs, path::Path, process::Command};

    #[test]
    fn remove_child() {
        let Some(root) = std::env::var_os("RAVEL_RM_CUT_REPO") else {
            return;
        };
        let operation = std::env::var("RAVEL_RM_CUT_OPERATION")
            .unwrap()
            .parse()
            .unwrap();
        let phase = std::env::var("RAVEL_RM_CUT_PHASE").unwrap();
        let repo = Repository::open(Path::new(&root)).unwrap();
        repo.apply_switch_with(operation, |at, i| {
            if at == phase && i == 0 {
                std::process::exit(95);
            }
        })
        .unwrap();
        panic!("did not reach the exact worktree removal cut");
    }

    #[test]
    fn interrupted_removal_preserves_foreign_edits_and_recovers_stage_without_moving_tip() {
        for phase in ["backup", "after-commit"] {
            let t = tempfile::tempdir().unwrap();
            let repo = Repository::initialize(t.path()).unwrap();
            let main = "main".parse().unwrap();
            for path in ["a", "b"] {
                fs::write(t.path().join(path), path.as_bytes()).unwrap();
            }
            repo.stage_files(vec!["a".parse().unwrap(), "b".parse().unwrap()])
                .unwrap();
            let tip = repo
                .commit_staged(
                    &main,
                    Identity {
                        name: b"Fixture".to_vec(),
                        email: b"fixture@example.test".to_vec(),
                        seconds: 12,
                        offset_minutes: 0,
                    },
                    b"tracked before process cut".to_vec(),
                )
                .unwrap();
            let (operation, _) = repo
                .record_worktree_removal(vec!["a".parse().unwrap(), "b".parse().unwrap()])
                .unwrap();
            if let Some(previous) = std::env::var_os("RAVEL_TEST_LEGACY_REMOVE") {
                let failed = Command::new(previous)
                    .arg("--at")
                    .arg(t.path())
                    .args(["switch", "--resume"])
                    .output()
                    .unwrap();
                assert!(!failed.status.success(), "{failed:?}");
                assert!(
                    String::from_utf8_lossy(&failed.stderr)
                        .contains("switch journal differs from its immutable trees"),
                    "{failed:?}"
                );
                assert_eq!(fs::read(t.path().join("a")).unwrap(), b"a");
                assert_eq!(fs::read(t.path().join("b")).unwrap(), b"b");
                assert!(!repo.pending_switch().unwrap().unwrap().applying);
            }
            let code = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "checkout::stage_remove_cut_tests::remove_child"])
                .env("RAVEL_RM_CUT_REPO", t.path())
                .env("RAVEL_RM_CUT_OPERATION", operation.to_string())
                .env("RAVEL_RM_CUT_PHASE", phase)
                .status()
                .unwrap()
                .code();
            assert_eq!(code, Some(95));
            assert_eq!(repo.read_branch(&main).unwrap(), Some(tip));
            assert_eq!(repo.current_branch().unwrap(), main);
            assert!(!t.path().join("a").exists());
            if phase == "backup" {
                assert!(repo.pending_switch().unwrap().unwrap().applying);
                assert_eq!(repo.verify(true).unwrap().pending_worktree, Some(operation));
                assert_eq!(fs::read(t.path().join("b")).unwrap(), b"b");
                fs::write(t.path().join("a"), b"new foreign bytes").unwrap();
                assert!(repo.apply_pending_switch(operation).is_err());
                assert_eq!(fs::read(t.path().join("a")).unwrap(), b"new foreign bytes");
                assert_eq!(fs::read(t.path().join("b")).unwrap(), b"b");
                fs::remove_file(t.path().join("a")).unwrap(); // disposable competing file only
            } else {
                assert!(repo.pending_switch().unwrap().is_none());
                assert!(!t.path().join("b").exists());
                let id = crate::object::blob_id(b"a").to_string();
                let native = t
                    .path()
                    .join(".ravel/pool/objects")
                    .join(&id[..2])
                    .join(&id[2..]);
                let spare = t.path().join("fixture-withheld-native-blob");
                fs::rename(&native, &spare).unwrap();
                assert!(repo.cleanup_completed_switch(operation).is_err());
                assert!(
                    t.path()
                        .join(".ravel")
                        .join(format!("switch-{operation}"))
                        .is_dir()
                );
                fs::rename(&spare, &native).unwrap();
            }
            repo.apply_pending_switch(operation).unwrap();
            assert!(repo.pending_switch().unwrap().is_none());
            assert_eq!(repo.read_branch(&main).unwrap(), Some(tip));
            for row in repo.workspace_status(false).unwrap() {
                assert_eq!(row.staged, Some(crate::status::Change::Deleted));
                assert_eq!(row.working, None);
            }
            assert_eq!(repo.workspace_status(false).unwrap().len(), 2);
            let scratch = t.path().join(".ravel").join(format!("switch-{operation}"));
            assert!(!scratch.exists());
            repo.verify(true).unwrap();
        }
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn clean_mixed_link_removal_recovers_and_older_reader_leaves_files_alone() {
        use std::os::unix::fs::symlink;
        let previous = std::env::var_os("RAVEL_TEST_PRE_LINK_REMOVAL");
        for phase in ["backup", "after-commit", "cleanup"] {
            let t = tempfile::tempdir().unwrap();
            let repo = Repository::initialize(t.path()).unwrap();
            let main = "main".parse().unwrap();
            let writable = "writable".parse().unwrap();
            let original_target = b"original target";
            let dirty_target = b"unrelated unstaged target edit";
            fs::write(t.path().join("target"), original_target).unwrap();
            fs::write(t.path().join("z-file"), b"ordinary file").unwrap();
            let who = Identity {
                name: b"Fixture".to_vec(),
                email: b"fixture@example.test".to_vec(),
                seconds: 12,
                offset_minutes: 0,
            };
            repo.stage_files(vec!["target".parse().unwrap(), "z-file".parse().unwrap()])
                .unwrap();
            let baseline = repo
                .commit_staged(&main, who.clone(), b"base".to_vec())
                .unwrap();
            repo.compare_and_set_branch(&writable, None, baseline)
                .unwrap();
            let alias = "alias".parse().unwrap();
            repo.record_inactive_link(crate::native_link::LinkRecordRequest {
                branch: &writable,
                expect_native: baseline,
                expect_link: None,
                path: &alias,
                target: "target",
                author: who,
                message: b"add checked link".to_vec(),
                object_budget: None,
            })
            .unwrap();
            let bound = repo.record_switch_intent(&writable).unwrap();
            repo.apply_pending_switch(bound).unwrap();
            let pinned = repo.read_branch(&writable).unwrap();
            let link = t.path().join("alias");
            assert_eq!(fs::read_link(&link).unwrap(), Path::new("target"));
            fs::write(t.path().join("target"), dirty_target).unwrap();
            fs::remove_file(&link).unwrap();
            symlink("different", &link).unwrap();
            assert!(repo.record_worktree_removal(vec![alias.clone()]).is_err());
            assert!(repo.pending_switch().unwrap().is_none());
            fs::remove_file(&link).unwrap();
            symlink("target", &link).unwrap();
            let (operation, _) = repo
                .record_worktree_removal(vec![alias, "z-file".parse().unwrap()])
                .unwrap();
            if let Some(ref previous) = previous {
                let refused = Command::new(previous)
                    .arg("--at")
                    .arg(t.path())
                    .args(["switch", "--resume"])
                    .output()
                    .unwrap();
                assert!(!refused.status.success(), "{refused:?}");
                assert!(
                    String::from_utf8_lossy(&refused.stderr).contains("switch journal differs"),
                    "{refused:?}"
                );
                assert!(!repo.pending_switch().unwrap().unwrap().applying);
                assert_eq!(fs::read_link(&link).unwrap(), Path::new("target"));
                assert!(t.path().join("z-file").is_file());
            }
            let code = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "checkout::stage_remove_cut_tests::remove_child"])
                .env("RAVEL_RM_CUT_REPO", t.path())
                .env("RAVEL_RM_CUT_OPERATION", operation.to_string())
                .env("RAVEL_RM_CUT_PHASE", phase)
                .status()
                .unwrap()
                .code();
            assert_eq!(code, Some(95));
            assert!(link.symlink_metadata().is_err());
            let scratch = t.path().join(".ravel").join(format!("switch-{operation}"));
            assert!(scratch.is_dir());
            if phase == "backup" {
                assert!(repo.pending_switch().unwrap().unwrap().applying);
                symlink("independent-new-target", &link).unwrap();
                assert!(repo.apply_pending_switch(operation).is_err());
                assert_eq!(
                    fs::read_link(&link).unwrap(),
                    Path::new("independent-new-target")
                );
                assert!(t.path().join("z-file").is_file());
                repo.verify(true).unwrap();
                fs::remove_file(&link).unwrap();
            } else {
                assert!(repo.pending_switch().unwrap().is_none());
                if let Some(ref previous) = previous {
                    let blocked = Command::new(previous)
                        .arg("--at")
                        .arg(t.path())
                        .args(["switch", "--cleanup", &operation.to_string()])
                        .output()
                        .unwrap();
                    assert!(!blocked.status.success(), "{blocked:?}");
                    assert!(
                        {
                            let error = String::from_utf8_lossy(&blocked.stderr);
                            error.contains("backup inventory is incomplete")
                                || error.contains("invalid completed removal path sequence")
                        },
                        "{blocked:?}"
                    );
                    assert!(scratch.is_dir());
                }
            }
            repo.apply_pending_switch(operation).unwrap();
            assert!(!scratch.exists());
            assert!(repo.pending_switch().unwrap().is_none());
            assert_eq!(repo.read_branch(&writable).unwrap(), pinned);
            assert_eq!(repo.current_branch().unwrap(), writable);
            assert_eq!(fs::read(t.path().join("target")).unwrap(), dirty_target);
            assert!(link.symlink_metadata().is_err() && !t.path().join("z-file").exists());
            let staged = repo.workspace_status(false).unwrap();
            assert_eq!(
                staged
                    .iter()
                    .filter(|row| row.staged == Some(crate::status::Change::Deleted))
                    .count(),
                2
            );
            repo.verify(true).unwrap();
        }
    }
}

#[cfg(all(test, any(unix, windows)))]
mod rebase_cut_tests {
    use super::*;
    use crate::{format::Identity, object::ObjectId, selector::Revision};
    use std::{fs, path::Path, process::Command};

    fn commit(repo: &Repository, path: &str, bytes: &[u8], who: &Identity) -> ObjectId {
        fs::write(repo.info().root.join(path), bytes).unwrap();
        repo.stage_files(vec![path.parse().unwrap()]).unwrap();
        repo.commit_staged(&repo.current_branch().unwrap(), who.clone(), bytes.to_vec())
            .unwrap()
    }

    #[test]
    fn rebase_process_child() {
        let Some(root) = std::env::var_os("RAVEL_TEST_REBASE_PATH") else {
            return;
        };
        let operation = std::env::var("RAVEL_TEST_REBASE_OP")
            .unwrap()
            .parse()
            .unwrap();
        let boundary = std::env::var("RAVEL_TEST_REBASE_CUT").unwrap();
        Repository::open(Path::new(&root))
            .unwrap()
            .apply_switch_with(operation, |tag, _| {
                if tag == boundary {
                    std::process::exit(93);
                }
            })
            .unwrap();
        panic!("rebase did not reach the requested process boundary");
    }

    #[test]
    fn exact_rebase_reconciles_real_cuts_and_missing_provenance_refuses_first() {
        for boundary in ["stage-durable", "install", "before-commit", "after-commit"] {
            let area = tempfile::tempdir().unwrap();
            let root = area.path();
            let repo = Repository::initialize(root).unwrap();
            let who = Identity {
                name: b"Fixture".to_vec(),
                email: b"fixture@example.test".to_vec(),
                seconds: 1876,
                offset_minutes: 0,
            };
            let main = "main".parse().unwrap();
            let upstream = "upstream".parse().unwrap();
            let base = commit(&repo, "baseline", b"base", &who);
            repo.compare_and_set_branch(&upstream, None, base).unwrap();
            commit(&repo, "a", b"topic one", &who);
            let old = commit(&repo, "b", b"topic two", &who);
            let operation = repo.record_switch_intent(&upstream).unwrap();
            repo.apply_pending_switch(operation).unwrap();
            let onto = commit(&repo, "c", b"upstream", &who);
            let operation = repo.record_switch_intent(&main).unwrap();
            repo.apply_pending_switch(operation).unwrap();
            fs::write(root.join("unrelated"), b"keep local data").unwrap();
            let prepared = repo
                .prepare_rebase(
                    &Revision::Commit(base),
                    &Revision::Commit(onto),
                    who,
                    crate::stack_replay::StackChoices::new(),
                )
                .unwrap();
            let head = prepared.receipt.head.parse::<ObjectId>().unwrap();
            let (id, receipt) = (prepared.operation, prepared.receipt);
            assert_eq!(repo.read_branch(&main).unwrap(), Some(old));
            assert!(!root.join("c").exists());
            if boundary == "stage-durable" {
                let mut db = crate::repository::database(&root.join(".ravel"), false).unwrap();
                db.execute(
                    "DELETE FROM rebase_intents WHERE operation=?1",
                    [id.to_string()],
                )
                .unwrap();
                let refusal = repo.apply_pending_switch(id).unwrap_err();
                assert!(refusal.to_string().contains("inconsistent rebase journal"));
                assert_eq!(repo.read_branch(&main).unwrap(), Some(old));
                assert!(!root.join("c").exists());
                let tx = db.transaction().unwrap();
                crate::rebase::write_recipe(&tx, id, &receipt, false).unwrap();
                tx.commit().unwrap();
            }
            drop(repo);
            let cut = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "checkout::rebase_cut_tests::rebase_process_child",
                ])
                .env("RAVEL_TEST_REBASE_PATH", root)
                .env("RAVEL_TEST_REBASE_OP", id.to_string())
                .env("RAVEL_TEST_REBASE_CUT", boundary)
                .output()
                .unwrap();
            assert_eq!(cut.status.code(), Some(93), "{cut:?}");
            let reopened = Repository::open(root).unwrap();
            if boundary == "after-commit" {
                assert_eq!(reopened.read_branch(&main).unwrap(), Some(head));
                assert_eq!(
                    reopened.rebase_provenance(id).unwrap(),
                    Some(receipt.clone())
                );
            } else {
                assert_eq!(reopened.read_branch(&main).unwrap(), Some(old));
                assert!(reopened.rebase_provenance(id).unwrap().is_none());
                assert_eq!(
                    reopened
                        .pending_switch()
                        .unwrap()
                        .unwrap()
                        .plan
                        .rebase_recipe(),
                    Some(&receipt)
                );
            }
            reopened.apply_pending_switch(id).unwrap();
            assert_eq!(reopened.read_branch(&main).unwrap(), Some(head));
            assert_eq!(reopened.read_branch(&upstream).unwrap(), Some(onto));
            assert_eq!(reopened.rebase_provenance(id).unwrap(), Some(receipt));
            assert!(reopened.pending_switch().unwrap().is_none());
            assert_eq!(fs::read(root.join("c")).unwrap(), b"upstream");
            assert_eq!(fs::read(root.join("a")).unwrap(), b"topic one");
            assert_eq!(fs::read(root.join("b")).unwrap(), b"topic two");
            assert_eq!(
                fs::read(root.join("unrelated")).unwrap(),
                b"keep local data"
            );
            reopened.verify(true).unwrap();
        }
    }
}
