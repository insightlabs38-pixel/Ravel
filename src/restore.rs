use crate::{
    format::{Kind, MetadataObject, Mode, TreeEntry},
    object::ObjectId,
    path::RepoPath,
    refs::BranchName,
    repository::Repository,
};
use cap_fs_ext::DirExt;
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use std::{io, path::Path};
use uuid::Uuid;

impl Repository {
    /// Restore a missing ordinary tracked file. Never overwrite a working entry.
    /// The file is completely verified before the destination can become visible.
    pub fn restore_missing(&self, from: &BranchName, path: &RepoPath) -> io::Result<ObjectId> {
        let _worktree = self.lock_worktree(true)?;
        let db = crate::repository::database(&self.info().root.join(".ravel"), false)?;
        crate::journal::ensure_idle(&db)?;
        let tip = self.read_branch(from)?.ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "source branch has no commits")
        })?;
        let (mode, id) = locate_file(self, tip, path)?;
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
            dir.hard_link(&temporary, &dir, file)?;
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

fn locate_file(repo: &Repository, tip: ObjectId, path: &RepoPath) -> io::Result<(Mode, ObjectId)> {
    let commit = crate::history::load_commit(repo, tip)?;
    tree_entry(repo, commit.root, path)?.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "path is not tracked by the source branch",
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
