use crate::{
    format::{Kind, MetadataObject, Mode},
    object::ObjectId,
    path::RepoPath,
    refs::BranchName,
    repository::Repository,
};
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
    let MetadataObject::Commit(commit) = repo.pool().get_metadata(tip, Kind::Commit)? else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected a Commit",
        ));
    };
    let mut tree = commit.root;
    let mut parts = path.as_str().split('/').peekable();
    let not_found = || {
        io::Error::new(
            io::ErrorKind::NotFound,
            "path is not tracked by the source branch",
        )
    };
    for depth in 1..=256 {
        let part = parts.next().ok_or_else(not_found)?;
        let MetadataObject::Tree(entries) = repo.pool().get_metadata(tree, Kind::Tree)? else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "expected a Tree",
            ));
        };
        let offset = entries
            .binary_search_by(|entry| entry.name.as_slice().cmp(part.as_bytes()))
            .map_err(|_| not_found())?;
        let entry = &entries[offset];
        if parts.peek().is_none() {
            return Ok((entry.mode, entry.child));
        }
        if entry.mode != Mode::Directory {
            return Err(not_found());
        }
        if depth == 256 {
            break;
        }
        tree = entry.child;
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        "restore path exceeds depth 256",
    ))
}

pub(crate) fn open_parent(mut current: Dir, path: &str) -> io::Result<Dir> {
    for part in path.split('/') {
        if !current.symlink_metadata(part)?.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "restore parent is not an ordinary directory",
            ));
        }
        current = current.open_dir(Path::new(part))?;
    }
    Ok(current)
}

fn ensure_supported(mode: Mode) -> io::Result<()> {
    if mode == Mode::File || cfg!(unix) && mode == Mode::Executable {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "only locally supported regular file modes can be restored",
        ))
    }
}

#[cfg(unix)]
fn apply_mode(file: &std::fs::File, mode: Mode) -> io::Result<()> {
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
fn apply_mode(_: &std::fs::File, _: Mode) -> io::Result<()> {
    Ok(())
}
