//! Private staging model for exact transitions between a file and regular descendants.
//! No worktree paths are interpreted as instructions; the exact journal rows
//! derived from the two independently verified immutable Trees define groups.
use super::{
    FileState, Forward, Item, Transition, invalid, matches_file, open_directory, parent_of,
    present, same_file, sync_dir,
};
use crate::{path::RepoPath, repository::Repository};
#[cfg(windows)]
use cap_fs_ext::MetadataExt as _;
use cap_std::fs::{Dir, MetadataExt};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Direction {
    Expand,
    Collapse,
}

pub(crate) struct Group {
    direction: Direction,
    file: FileState,
    pub(super) leaves: BTreeMap<RepoPath, (usize, FileState)>,
    directories: BTreeSet<String>,
}

#[derive(Default)]
pub(crate) struct Groups {
    by_anchor: BTreeMap<usize, Group>,
    members: BTreeSet<usize>,
}

impl Groups {
    pub(crate) fn from_rows(rows: &[(RepoPath, Transition)]) -> io::Result<Self> {
        let mut result = Self::default();
        if !rows
            .iter()
            .any(|(_, step)| matches!(step, Transition::Remove { .. }))
        {
            return Ok(result);
        }
        if !rows
            .iter()
            .any(|(_, step)| matches!(step, Transition::Add { .. }))
        {
            return Ok(result);
        }
        for (i, (path, step)) in rows.iter().enumerate() {
            let (direction, state) = match step {
                Transition::Add { new } => (Direction::Expand, *new),
                Transition::Remove { old } => (Direction::Collapse, *old),
                Transition::Replace { .. } => continue,
            };
            let Some((offset, anchor, file)) =
                path.as_str().match_indices('/').find_map(|(offset, _)| {
                    let entry = rows
                        .binary_search_by(|(p, _)| p.as_str().cmp(&path.as_str()[..offset]))
                        .ok()?;
                    match (&rows[entry].1, direction) {
                        (Transition::Remove { old }, Direction::Expand) => {
                            Some((offset, entry, *old))
                        }
                        (Transition::Add { new }, Direction::Collapse) => {
                            Some((offset, entry, *new))
                        }
                        _ => None,
                    }
                })
            else {
                continue;
            };
            let suffix: RepoPath = path.as_str()[offset + 1..]
                .parse()
                .map_err(io::Error::other)?;
            let group = result.by_anchor.entry(anchor).or_insert_with(|| Group {
                direction,
                file,
                leaves: BTreeMap::new(),
                directories: BTreeSet::new(),
            });
            if group.direction != direction
                || group.leaves.insert(suffix.clone(), (i, state)).is_some()
                || !result.members.insert(i)
            {
                return Err(invalid(
                    "worktree topology has inconsistent directions or members",
                ));
            }
            for (n, _) in suffix.as_str().match_indices('/') {
                group.directories.insert(suffix.as_str()[..n].to_owned());
            }
        }
        Ok(result)
    }

    pub(crate) fn is_member(&self, i: usize) -> bool {
        self.members.contains(&i)
    }

    pub(super) fn anchors(&self) -> impl Iterator<Item = (usize, &Group)> {
        self.by_anchor.iter().map(|(&i, group)| (i, group))
    }

    pub(crate) fn anchor(&self, i: usize) -> Option<&Group> {
        self.by_anchor.get(&i)
    }

    pub(super) fn uses_private_file_stage(&self, i: usize, action: &Transition) -> bool {
        (matches!(action, Transition::Add { .. }) && self.is_member(i))
            || self.anchor(i).is_some_and(Group::collapses)
    }
}

impl Group {
    pub(crate) fn collapses(&self) -> bool {
        self.direction == Direction::Collapse
    }

    pub(crate) fn check_initial_directory(&self, root: &Dir, path: &RepoPath) -> io::Result<bool> {
        let dev = root.dir_metadata()?.dev();
        let (parent, leaf) = parent_of(root, path, dev, None)?;
        let Some(parent) = parent else {
            return Ok(false);
        };
        self.check(&open_directory(parent, leaf)?, dev, None, true)
    }

    fn backup_name(&self, anchor: usize) -> String {
        if self.collapses() {
            format!("directory-old-{anchor}")
        } else {
            format!("old-{anchor}")
        }
    }

    fn stage_name(anchor: usize) -> String {
        format!("directory-{anchor}")
    }

    /// Refuse foreign files instead of cleaning or adopting them. With
    /// complete=false this is also the recoverable prepared-tree subset check.
    fn check(
        &self,
        root: &Dir,
        device: u64,
        stage: Option<&Dir>,
        complete: bool,
    ) -> io::Result<bool> {
        // Queue only expected path spellings, not open handles. A wide
        // directory must not spend one file descriptor per sibling.
        let mut stack = vec![String::new()];
        let mut leaves = 0;
        while let Some(prefix) = stack.pop() {
            let directory = if prefix.is_empty() {
                root.try_clone()?
            } else {
                let path: RepoPath = prefix.parse().map_err(io::Error::other)?;
                let (parent, leaf) = parent_of(root, &path, device, None)?;
                let Some(parent) = parent else {
                    return Ok(false);
                };
                open_directory(parent, leaf)?
            };
            if directory.dir_metadata()?.dev() != device {
                return Ok(false);
            }
            for entry in directory.entries()? {
                let entry = entry?;
                let Ok(name) = entry.file_name().into_string() else {
                    return Ok(false);
                };
                let full = if prefix.is_empty() {
                    name.clone()
                } else {
                    format!("{prefix}/{name}")
                };
                let meta = directory.symlink_metadata(&name)?;
                #[cfg(windows)]
                if meta.file_attributes() & 0x0400 != 0
                    || (meta.is_file() && meta.permissions().readonly())
                {
                    return Ok(false);
                }
                if meta.is_dir() && self.directories.contains(&full) {
                    stack.push(full);
                } else if meta.is_file() {
                    let Some(&(index, expect)) = self.leaves.get(full.as_str()) else {
                        return Ok(false);
                    };
                    if let Some(stage) = stage {
                        if !same_file(&directory, &name, stage, &format!("tree-new-{index}"))? {
                            return Ok(false);
                        }
                    }
                    if !matches_file(&directory, &name, expect)? {
                        return Ok(false);
                    }
                    leaves += 1;
                } else {
                    return Ok(false);
                }
            }
        }
        Ok(!complete || leaves == self.leaves.len())
    }

    pub(super) fn prepare(
        &self,
        repo: &Repository,
        scratch: &Dir,
        i: usize,
        cut: &mut impl FnMut(&str, usize),
    ) -> io::Result<()> {
        if self.collapses() {
            return Item::for_expansion(i, &Transition::Add { new: self.file }).prepare(
                repo,
                scratch,
                || cut("stage-durable", i),
            );
        }
        for &(index, new) in self.leaves.values() {
            Item::for_expansion(index, &Transition::Add { new })
                .prepare(repo, scratch, || cut("stage-durable", index))?;
        }
        let name = Self::stage_name(i);
        match scratch.create_dir(&name) {
            Ok(()) => sync_dir(scratch)?,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e),
        }
        let stage = open_directory(scratch.try_clone()?, &name)?;
        if !self.check(&stage, scratch.dir_metadata()?.dev(), Some(scratch), false)? {
            return Err(invalid("unknown entry in private checkout subtree"));
        }
        for (path, &(index, _)) in &self.leaves {
            let mut made = || cut("directory-stage-parent", index);
            let (dir, leaf) =
                parent_of(&stage, path, scratch.dir_metadata()?.dev(), Some(&mut made))?;
            let dir = dir.ok_or_else(|| invalid("checkout stage parent was not created"))?;
            if !present(&dir, leaf)? {
                scratch.hard_link(format!("tree-new-{index}"), &dir, leaf)?;
                sync_dir(&dir)?;
                cut("directory-stage-entry", index);
            }
        }
        Ok(())
    }

    pub(super) fn observe(
        &self,
        parent: &Dir,
        leaf: &str,
        scratch: &Dir,
        i: usize,
    ) -> io::Result<Forward> {
        if self.collapses() {
            return self.observe_collapse(parent, leaf, scratch, i);
        }
        let stage = Self::stage_name(i);
        let backup = self.backup_name(i);
        let dev = scratch.dir_metadata()?.dev();
        let stage_exists = present(scratch, &stage)?;
        let backup_exists = present(scratch, &backup)?;
        let working = parent.symlink_metadata(leaf);
        if backup_exists && !matches_file(scratch, &backup, self.file)? {
            return Ok(Forward::Conflict);
        }
        if stage_exists
            && !self.check(
                &open_directory(scratch.try_clone()?, &stage)?,
                dev,
                Some(scratch),
                true,
            )?
        {
            return Ok(Forward::Conflict);
        }
        match working {
            Ok(meta) if meta.is_file() && stage_exists && !backup_exists => {
                if matches_file(parent, leaf, self.file)? {
                    Ok(Forward::BackUpOld)
                } else {
                    Ok(Forward::Conflict)
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                Ok(if stage_exists && backup_exists {
                    Forward::InstallNew
                } else {
                    Forward::Conflict
                })
            }
            Ok(meta) if meta.is_dir() && !stage_exists && backup_exists => {
                if self.check(
                    &open_directory(parent.try_clone()?, leaf)?,
                    dev,
                    Some(scratch),
                    true,
                )? {
                    Ok(Forward::Verified)
                } else {
                    Ok(Forward::Conflict)
                }
            }
            Err(error) => Err(error),
            _ => Ok(Forward::Conflict),
        }
    }

    fn observe_collapse(
        &self,
        parent: &Dir,
        leaf: &str,
        scratch: &Dir,
        i: usize,
    ) -> io::Result<Forward> {
        let stage = format!("tree-new-{i}");
        if !matches_file(scratch, &stage, self.file)? {
            return Ok(Forward::Conflict);
        }
        let backup = self.backup_name(i);
        let backed_up = present(scratch, &backup)?;
        let dev = scratch.dir_metadata()?.dev();
        if backed_up
            && !self.check(
                &open_directory(scratch.try_clone()?, &backup)?,
                dev,
                None,
                true,
            )?
        {
            return Ok(Forward::Conflict);
        }
        match parent.symlink_metadata(leaf) {
            Ok(meta) if meta.is_dir() && !backed_up => Ok(
                if self.check(&open_directory(parent.try_clone()?, leaf)?, dev, None, true)? {
                    Forward::BackUpOld
                } else {
                    Forward::Conflict
                },
            ),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(if backed_up {
                Forward::InstallNew
            } else {
                Forward::Conflict
            }),
            Ok(meta) if meta.is_file() && backed_up => Ok(
                if same_file(parent, leaf, scratch, &stage)?
                    && matches_file(parent, leaf, self.file)?
                {
                    Forward::Verified
                } else {
                    Forward::Conflict
                },
            ),
            Err(error) => Err(error),
            _ => Ok(Forward::Conflict),
        }
    }

    pub(super) fn apply(
        &self,
        parent: &Dir,
        leaf: &str,
        scratch: &Dir,
        i: usize,
        cut: &mut impl FnMut(&str, usize),
    ) -> io::Result<bool> {
        for _ in 0..=2 {
            match self.observe(parent, leaf, scratch, i)? {
                Forward::Verified => return Ok(true),
                Forward::BackUpOld => {
                    move_no_replace(parent, leaf, scratch, &self.backup_name(i))?;
                    sync_dir(scratch)?;
                    sync_dir(parent)?;
                    cut("directory-backup", i);
                }
                Forward::InstallNew => {
                    if self.collapses() {
                        scratch.hard_link(format!("tree-new-{i}"), parent, leaf)?;
                    } else {
                        move_no_replace(scratch, &Self::stage_name(i), parent, leaf)?;
                    }
                    sync_dir(parent)?;
                    sync_dir(scratch)?;
                    cut("directory-install", i);
                }
                Forward::Conflict => return Ok(false),
            }
        }
        Ok(false)
    }

    /// Remove a prepared staging tree only after its existing leaves and
    /// directories are known. A mid-cleanup exit leaves another safe subset.
    pub(super) fn clean_stage(&self, scratch: &Dir, i: usize) -> io::Result<()> {
        if self.collapses() {
            return Ok(());
        }
        self.clean_directory(scratch, &Self::stage_name(i), Some(scratch), |_| {})
    }

    pub(super) fn clean_backup(
        &self,
        scratch: &Dir,
        i: usize,
        mut cut: impl FnMut(&str, usize),
    ) -> io::Result<()> {
        if self.collapses() {
            self.clean_directory(scratch, &self.backup_name(i), None, |row| {
                cut("directory-cleanup", row)
            })?;
        }
        Ok(())
    }

    fn clean_directory(
        &self,
        scratch: &Dir,
        name: &str,
        identity: Option<&Dir>,
        mut removed: impl FnMut(usize),
    ) -> io::Result<()> {
        let stage = match open_directory(scratch.try_clone()?, name) {
            Ok(stage) => stage,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        let dev = scratch.dir_metadata()?.dev();
        if !self.check(&stage, dev, identity, false)? {
            return Err(invalid(
                "refusing to remove an unknown private checkout entry",
            ));
        }
        for (path, &(index, expect)) in &self.leaves {
            let (parent, leaf) = parent_of(&stage, path, dev, None)?;
            if let Some(parent) = parent {
                if present(&parent, leaf)? {
                    if let Some(identity) = identity {
                        if !same_file(&parent, leaf, identity, &format!("tree-new-{index}"))? {
                            return Err(invalid("private checkout entry changed before cleanup"));
                        }
                    }
                    if !matches_file(&parent, leaf, expect)? {
                        return Err(invalid("private checkout entry changed before cleanup"));
                    }
                    parent.remove_file(leaf)?;
                    sync_dir(&parent)?;
                    removed(index);
                }
            }
        }
        // A descendant sorts after its own prefix; reverse order removes
        // children first, including when only some directories were staged.
        for path in self.directories.iter().rev() {
            let path: RepoPath = path.parse().map_err(io::Error::other)?;
            let (parent, leaf) = parent_of(&stage, &path, dev, None)?;
            if let Some(parent) = parent {
                if present(&parent, leaf)? {
                    parent.remove_dir(leaf)?;
                    sync_dir(&parent)?;
                }
            }
        }
        drop(stage);
        scratch.remove_dir(name)?;
        sync_dir(scratch)
    }
}

#[cfg(not(windows))]
fn move_no_replace(from: &Dir, leaf: &str, to: &Dir, target: &str) -> io::Result<()> {
    use rustix::fs::{RenameFlags, renameat_with};
    renameat_with(from, leaf, to, target, RenameFlags::NOREPLACE).map_err(Into::into)
}

#[cfg(windows)]
fn move_no_replace(from: &Dir, leaf: &str, to: &Dir, target: &str) -> io::Result<()> {
    use winx::file::get_file_path;

    let observed = from.symlink_metadata(leaf)?;
    let source_parent = from.try_clone()?.into_std_file();
    let target_parent = to.try_clone()?.into_std_file();
    let source = ravel_windows_anchored_move::MoveSource::open(&source_parent, leaf)?;
    let opened = cap_std::fs::File::from_std(source.file().try_clone()?).metadata()?;
    let actual = get_file_path(source.file())?;
    if actual.file_name() != Some(std::ffi::OsStr::new(leaf))
        || (observed.dev(), observed.ino()) != (opened.dev(), opened.ino())
        || opened.dev() != to.dir_metadata()?.dev()
    {
        return Err(invalid(
            "Windows topology source changed or is not on the target volume",
        ));
    }
    source.move_no_replace(&target_parent, target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{format::Mode, object::ObjectId};

    #[test]
    fn nonconsecutive_rows_are_grouped_by_exact_ancestor_not_lexicographic_neighbor() {
        let old = (Mode::File, ObjectId([1; 32]));
        let new = (Mode::File, ObjectId([2; 32]));
        let rows = [
            ("dir", Transition::Remove { old }),
            ("dir-", Transition::Add { new }),
            ("dir/a", Transition::Add { new }),
            ("dir/b/nested", Transition::Add { new }),
            ("dir0", Transition::Add { new }),
        ]
        .map(|(path, step)| (path.parse().unwrap(), step));
        let groups = Groups::from_rows(&rows).unwrap();
        assert_eq!(groups.anchor(0).unwrap().file, old);
        assert!(groups.is_member(2));
        assert!(groups.is_member(3));
        assert!(!groups.is_member(1));
        assert!(!groups.is_member(4));
        assert_eq!(
            groups.anchor(0).unwrap().directories,
            BTreeSet::from(["b".to_string()])
        );
    }
}
