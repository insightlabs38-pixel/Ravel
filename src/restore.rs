use crate::{
    format::{Kind, MetadataObject, Mode, TreeEntry},
    object::ObjectId,
    path::RepoPath,
    refs::{BranchName, read_branch},
    repository::{Repository, database, sql_error},
    selector::Revision,
};
use cap_fs_ext::DirExt;
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use std::{io, path::Path};
use uuid::Uuid;

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod checked_link;

/// An explicitly selected source for recreating one missing working file.
#[derive(Clone, Copy)]
pub enum RestoreFileSource<'a> {
    Branch(&'a BranchName),
    Revision(&'a Revision),
    Index,
}

impl Repository {
    /// Restore a missing supported committed entry without overwriting.
    pub fn restore_missing(&self, from: &BranchName, path: &RepoPath) -> io::Result<ObjectId> {
        self.restore_missing_from(RestoreFileSource::Branch(from), path)
    }

    /// Authorize one exact source and verify the file before it can become
    /// visible. Index restoring leaves the staging state untouched.
    pub fn restore_missing_from(
        &self,
        source: RestoreFileSource<'_>,
        path: &RepoPath,
    ) -> io::Result<ObjectId> {
        self.restore_missing_with(source, path, || {})
    }

    fn restore_missing_with(
        &self,
        source: RestoreFileSource<'_>,
        path: &RepoPath,
        before_publish: impl FnOnce(),
    ) -> io::Result<ObjectId> {
        let _worktree = self.lock_worktree(true)?;
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let initial = db.transaction().map_err(sql_error)?;
        crate::journal::ensure_idle(&initial)?;
        let (mode, id, index_guard, committed) = match source {
            RestoreFileSource::Branch(from) => {
                let tip = read_branch(&initial, from)?.ok_or_else(|| {
                    io::Error::new(io::ErrorKind::NotFound, "source branch has no commits")
                })?;
                let (mode, id) = locate_file(self, tip, path)?;
                (mode, id, None, Some(tip))
            }
            RestoreFileSource::Revision(revision) => {
                let tip = self.inspect_revision(revision)?.id;
                let (mode, id) = locate_file(self, tip, path)?;
                (mode, id, None, Some(tip))
            }
            RestoreFileSource::Index => {
                let active = crate::workspace::active_branch(&initial)?;
                let tip = read_branch(&initial, &active)?;
                let generation = crate::index::existing_generation(&initial)?;
                let (mode, id) = match crate::index::restore_overlay(&initial, path)? {
                    crate::index::RestoreOverlay::File(mode, id) => (mode, id),
                    crate::index::RestoreOverlay::Removed => {
                        return Err(io::Error::new(
                            io::ErrorKind::NotFound,
                            "path is explicitly removed from the staged index",
                        ));
                    }
                    crate::index::RestoreOverlay::Unchanged => {
                        let commit = tip.ok_or_else(|| {
                            io::Error::new(
                                io::ErrorKind::NotFound,
                                "path has no staged or committed file",
                            )
                        })?;
                        locate_file(self, commit, path)?
                    }
                };
                (mode, id, Some((active, tip, generation)), None)
            }
        };
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        let overlay = if mode == Mode::Symlink && index_guard.is_some() {
            let (_, staged) = crate::index::snapshot(&initial)?;
            Some((staged, crate::index::removals(&initial)?))
        } else {
            None
        };
        initial.commit().map_err(sql_error)?;
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        if mode == Mode::Symlink {
            let files = if let Some((staged, removed)) = overlay {
                let (_, tip, _) = index_guard.as_ref().ok_or_else(|| {
                    io::Error::other("staged link restore lacks its exact index generation")
                })?;
                checked_link::overlay_files(self, *tip, staged, removed)?
            } else {
                self.tree_files(committed)?
            };
            let prepared = checked_link::prepare(self, path, id, &files, before_publish)?;
            let guard = restore_guard(&mut db, index_guard)?;
            prepared.publish()?;
            drop(guard);
            return Ok(id);
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        let _ = committed;
        ensure_supported(mode)?;
        let root = Dir::open_ambient_dir(&self.info().root, ambient_authority())?;
        let mut parts = path.as_str().rsplitn(2, '/');
        let file = parts
            .next()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing file name"))?;
        let dir = match parts.next() {
            None => root,
            Some(parent) => open_parent(root, parent)?,
        };
        match dir.symlink_metadata(file) {
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "refusing to overwrite an existing worktree entry",
                ));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        let temporary = format!(".ravel-restore-{}", Uuid::new_v4());
        let mut staging = dir
            .open_with(&temporary, OpenOptions::new().write(true).create_new(true))?
            .into_std();
        let result = (|| {
            self.pool().copy_blob(id, &mut staging)?;
            apply_mode(&staging, mode)?;
            staging.sync_all()?;
            drop(staging);
            before_publish();
            let index_authority = restore_guard(&mut db, index_guard)?;
            dir.hard_link(&temporary, &dir, file)?;
            // No database rows are changed by restoring a working file.
            drop(index_authority);
            dir.remove_file(&temporary)?;
            #[cfg(unix)]
            dir.open(".")?.into_std().sync_all()?;
            Ok(id)
        })();
        if result.is_err() {
            let _ = dir.remove_file(&temporary);
        }
        result
    }
}

fn restore_guard(
    database: &mut rusqlite::Connection,
    guard: Option<(BranchName, Option<ObjectId>, i64)>,
) -> io::Result<Option<rusqlite::Transaction<'_>>> {
    let Some((active, tip, generation)) = guard else {
        return Ok(None);
    };
    // Hold the exact staged authority only across the no-clobber publish,
    // not across hashing, a temporary overlay, or physical target checks.
    let tx = database
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(sql_error)?;
    crate::journal::ensure_idle(&tx)?;
    if crate::workspace::active_branch(&tx)? != active
        || read_branch(&tx, &active)? != tip
        || crate::index::existing_generation(&tx)? != generation
    {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "staged index changed before restore; no entry was published",
        ));
    }
    Ok(Some(tx))
}

fn locate_file(repo: &Repository, tip: ObjectId, path: &RepoPath) -> io::Result<(Mode, ObjectId)> {
    let commit = crate::history::load_commit(repo, tip)?;
    tree_entry(repo, commit.root, path)?.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "path is not tracked by the selected revision",
        )
    })
}

pub(crate) fn tree_entry(
    repo: &Repository,
    mut tree: ObjectId,
    path: &RepoPath,
) -> io::Result<Option<(Mode, ObjectId)>> {
    let mut parts = path.as_str().split('/').peekable();
    for depth in 1..=256 {
        let Some(part) = parts.next() else {
            return Ok(None);
        };
        let MetadataObject::Tree(entries) = repo.pool().get_metadata(tree, Kind::Tree)? else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "expected a Tree",
            ));
        };
        let Ok(offset) =
            entries.binary_search_by(|entry| entry.name.as_slice().cmp(part.as_bytes()))
        else {
            return Ok(None);
        };
        let entry = &entries[offset];
        if parts.peek().is_none() {
            return Ok(Some((entry.mode, entry.child)));
        }
        if entry.mode != Mode::Directory {
            return Ok(None);
        }
        if depth == 256 {
            break;
        }
        tree = entry.child;
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        "tree path exceeds depth 256",
    ))
}

/// Resolve independent exact paths with one verified decode per visited directory
/// occurrence. The frontier holds only slices of requests, not decoded Trees.
pub(crate) fn tree_entries(
    repo: &Repository,
    root: ObjectId,
    paths: &[&RepoPath],
) -> io::Result<Vec<Option<(Mode, ObjectId)>>> {
    if let [path] = paths {
        return Ok(vec![tree_entry(repo, root, path)?]);
    }
    tree_entries_with(root, paths, |id| {
        match repo.pool().get_metadata(id, Kind::Tree)? {
            MetadataObject::Tree(entries) => Ok(entries),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "expected a Tree",
            )),
        }
    })
}

fn tree_entries_with(
    root: ObjectId,
    paths: &[&RepoPath],
    mut load: impl FnMut(ObjectId) -> io::Result<Vec<TreeEntry>>,
) -> io::Result<Vec<Option<(Mode, ObjectId)>>> {
    let mut output = vec![None; paths.len()];
    if paths.is_empty() {
        return Ok(output);
    }
    let mut ordered = paths
        .iter()
        .enumerate()
        .map(|(i, p)| (i, p.as_str()))
        .collect::<Vec<_>>();
    // A directory's exact name and all its descendants must be adjacent, even
    // when another root name sorts between that name and its slash in byte order.
    ordered.sort_unstable_by(|a, b| a.1.split('/').cmp(b.1.split('/')));
    let mut pending = vec![(root, ordered.as_slice(), 0, 1)];
    fn piece(path: &str, start: usize) -> &str {
        let suffix = &path[start..];
        suffix.split_once('/').map_or(suffix, |(part, _)| part)
    }
    while let Some((tree, scope, start, depth)) = pending.pop() {
        let entries = load(tree)?;
        for group in scope.chunk_by(|a, b| piece(a.1, start) == piece(b.1, start)) {
            let part = piece(group[0].1, start);
            let Ok(offset) =
                entries.binary_search_by(|entry| entry.name.as_slice().cmp(part.as_bytes()))
            else {
                continue;
            };
            let entry = &entries[offset];
            let last = start + part.len();
            let exact = group.partition_point(|(_, path)| path.len() == last);
            for &(index, _) in &group[..exact] {
                output[index] = Some((entry.mode, entry.child));
            }
            if entry.mode == Mode::Directory && exact < group.len() {
                if depth == 256 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "tree path exceeds depth 256",
                    ));
                }
                pending.push((entry.child, &group[exact..], last + 1, depth + 1));
            }
        }
    }
    Ok(output)
}

pub(crate) fn open_parent(mut current: Dir, path: &str) -> io::Result<Dir> {
    for part in path.split('/') {
        current = open_directory(current, part)?;
    }
    Ok(current)
}

pub(crate) fn open_directory(current: Dir, component: &str) -> io::Result<Dir> {
    current.open_dir_nofollow(Path::new(component))
}

fn ensure_supported(mode: Mode) -> io::Result<()> {
    if mode == Mode::File || cfg!(any(unix, windows)) && mode == Mode::Executable {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "only locally supported regular file modes can be restored",
        ))
    }
}

#[cfg(unix)]
pub(crate) fn apply_mode(file: &std::fs::File, mode: Mode) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    if mode == Mode::Executable {
        let mut perm = file.metadata()?.permissions();
        let bits = perm.mode();
        perm.set_mode(bits | ((bits & 0o444) >> 2));
        file.set_permissions(perm)?;
    }
    Ok(())
}

#[cfg(not(unix))]
pub(crate) fn apply_mode(_: &std::fs::File, _: Mode) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod batched_tree_tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn exact_batch_resolves_aliases_prefixes_and_misses_without_reloading_directories() {
        let root = ObjectId([1; 32]);
        let child = ObjectId([2; 32]);
        let deeper = ObjectId([3; 32]);
        let object = ObjectId([4; 32]);
        let file = |name: &str| TreeEntry {
            name: name.as_bytes().to_owned(),
            mode: Mode::Executable,
            child: object,
        };
        let dir = |name: &str, child| TreeEntry {
            name: name.as_bytes().to_owned(),
            mode: Mode::Directory,
            child,
        };
        let trees = BTreeMap::from([
            (root, vec![dir("a", child), file("a-else")]),
            (child, vec![dir("more", deeper), file("x"), file("y")]),
            (deeper, vec![file("file")]),
        ]);
        let paths = [
            "a/y",
            "a-else",
            "a",
            "a/more/file",
            "A",
            "a/x/missing",
            "a/x",
            "a/y",
        ]
        .map(|path| path.parse::<RepoPath>().unwrap());
        let mut loads = BTreeMap::new();
        let got = tree_entries_with(root, &paths.iter().collect::<Vec<_>>(), |id| {
            *loads.entry(id).or_insert(0) += 1;
            Ok(trees[&id].clone())
        })
        .unwrap();
        let executable = Some((Mode::Executable, object));
        assert_eq!(
            got,
            vec![
                executable,
                executable,
                Some((Mode::Directory, child)),
                executable,
                None,
                None,
                executable,
                executable
            ]
        );
        assert_eq!(loads, BTreeMap::from([(root, 1), (child, 1), (deeper, 1)]));
    }
}

#[cfg(test)]
mod exact_restore_tests {
    use super::*;
    use crate::{format::Identity, index::StagedEntry, selector::Revision};
    use std::fs;

    fn commit(repository: &Repository, branch: &BranchName, message: &[u8]) -> ObjectId {
        repository
            .commit_staged(
                branch,
                Identity {
                    name: b"Fixture".to_vec(),
                    email: b"fixture@example.test".to_vec(),
                    seconds: 1,
                    offset_minutes: 0,
                },
                message.to_vec(),
            )
            .unwrap()
    }

    #[test]
    fn restore_exact_staged_and_historical_bytes_without_touching_index_or_later_edits() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path();
        let repo = Repository::initialize(root).unwrap();
        let main: BranchName = "main".parse().unwrap();
        let name: RepoPath = "file".parse().unwrap();
        let working = root.join("file");

        fs::write(&working, b"first committed bytes").unwrap();
        repo.stage_files(vec![name.clone()]).unwrap();
        let first = commit(&repo, &main, b"base");
        fs::write(&working, b"second committed bytes").unwrap();
        repo.stage_files(vec![name.clone()]).unwrap();
        let second = commit(&repo, &main, b"updated base");
        assert_ne!(first, second);
        fs::write(&working, b"exact distinct staged bytes").unwrap();
        let expected: Vec<StagedEntry> = repo.stage_files(vec![name.clone()]).unwrap();
        fs::write(&working, b"later dirty bytes").unwrap();
        let refusal = repo
            .restore_missing_from(RestoreFileSource::Index, &name)
            .unwrap_err();
        assert_eq!(refusal.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&working).unwrap(), b"later dirty bytes");

        fs::remove_file(&working).unwrap();
        assert_eq!(
            repo.restore_missing_from(RestoreFileSource::Index, &name)
                .unwrap(),
            expected[0].id
        );
        assert_eq!(fs::read(&working).unwrap(), b"exact distinct staged bytes");
        assert_eq!(repo.staged_entries().unwrap(), expected);
        fs::remove_file(&working).unwrap();
        repo.restore_missing_from(RestoreFileSource::Revision(&Revision::Commit(first)), &name)
            .unwrap();
        assert_eq!(fs::read(&working).unwrap(), b"first committed bytes");
        assert_eq!(repo.staged_entries().unwrap(), expected);
        assert_eq!(repo.read_branch(&main).unwrap(), Some(second));

        repo.stage_removals(&main, vec![name.clone()]).unwrap();
        fs::remove_file(&working).unwrap();
        assert!(
            repo.restore_missing_from(RestoreFileSource::Index, &name)
                .unwrap_err()
                .to_string()
                .contains("explicitly removed")
        );
        assert!(!working.exists());
        repo.unstage(vec![name.clone()]).unwrap();
        repo.restore_missing_from(RestoreFileSource::Index, &name)
            .unwrap();
        assert_eq!(fs::read(&working).unwrap(), b"second committed bytes");
        assert!(repo.staged_entries().unwrap().is_empty());
    }

    #[test]
    fn staged_index_change_during_prepare_leaves_no_restored_path() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path();
        let repo = Repository::initialize(root).unwrap();
        let name: RepoPath = "new".parse().unwrap();
        fs::write(root.join("new"), b"not yet committed").unwrap();
        repo.stage_files(vec![name.clone()]).unwrap();
        fs::remove_file(root.join("new")).unwrap();

        let rejected = repo
            .restore_missing_with(RestoreFileSource::Index, &name, || {
                let mut connection = database(&root.join(".ravel"), false).unwrap();
                let tx = connection.transaction().unwrap();
                tx.execute("DELETE FROM staged WHERE path='new'", [])
                    .unwrap();
                crate::index::bump(&tx).unwrap();
                tx.commit().unwrap();
            })
            .unwrap_err();
        assert_eq!(rejected.kind(), io::ErrorKind::WouldBlock);
        assert!(!root.join("new").exists());
        assert!(repo.staged_entries().unwrap().is_empty());
        assert_eq!(fs::read_dir(root).unwrap().count(), 1);

        let staged = root.join("another");
        let another = "another".parse().unwrap();
        fs::write(&staged, b"ready staged bytes").unwrap();
        repo.stage_files(vec![another]).unwrap();
        assert!(
            repo.restore_missing_from(RestoreFileSource::Index, &name)
                .is_err()
        );
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn staged_link_rechecks_index_after_validating_the_overlay() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path();
        let repo = Repository::initialize(root).unwrap();
        let path: RepoPath = "new-link".parse().unwrap();
        fs::write(root.join("new-file"), b"ready ordinary target").unwrap();
        std::os::unix::fs::symlink("new-file", root.join("new-link")).unwrap();
        repo.stage_files_and_links(vec![path.clone(), "new-file".parse().unwrap()])
            .unwrap();
        fs::remove_file(root.join("new-link")).unwrap();

        let rejected = repo
            .restore_missing_with(RestoreFileSource::Index, &path, || {
                let mut c = database(&root.join(".ravel"), false).unwrap();
                let tx = c.transaction().unwrap();
                tx.execute("DELETE FROM staged WHERE path='new-file'", [])
                    .unwrap();
                crate::index::bump(&tx).unwrap();
                tx.commit().unwrap();
            })
            .unwrap_err();
        assert_eq!(rejected.kind(), io::ErrorKind::WouldBlock);
        assert!(root.join("new-link").symlink_metadata().is_err());
        assert_eq!(
            fs::read(root.join("new-file")).unwrap(),
            b"ready ordinary target"
        );
        assert_eq!(repo.staged_entries().unwrap().len(), 1);
    }

    #[test]
    fn index_restore_does_not_replace_a_competing_new_worktree_entry() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path();
        let repo = Repository::initialize(root).unwrap();
        let name: RepoPath = "new".parse().unwrap();
        fs::write(root.join("new"), b"known staged bytes").unwrap();
        let staged = repo.stage_files(vec![name.clone()]).unwrap();
        fs::remove_file(root.join("new")).unwrap();

        let refused = repo
            .restore_missing_with(RestoreFileSource::Index, &name, || {
                fs::write(root.join("new"), b"other writer now owns that name").unwrap();
            })
            .unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(
            fs::read(root.join("new")).unwrap(),
            b"other writer now owns that name"
        );
        assert_eq!(repo.staged_entries().unwrap(), staged);
        assert_eq!(fs::read_dir(root).unwrap().count(), 2);
    }
}
