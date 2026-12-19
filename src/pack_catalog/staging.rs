//! A private namespace that catalog locators cannot name. All writers take
//! the shelf's shared lease before creating a stage; cleanup takes it exclusively.
use super::{directory, invalid};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use fs2::FileExt;
use serde::Serialize;
use std::{
    fs::File,
    io,
    path::{Path, PathBuf},
};

pub(super) const SHELF: &str = "staging-attach-v1";
const LEASE: &str = "writers.lock";
const PREFIX: &str = "attach-";
const SUFFIX_LEN: usize = 24;
const MAX_ENTRIES: usize = 4096;

#[derive(Debug, Default, Serialize)]
pub struct StagedPacks {
    pub staged_files: usize,
    pub staged_bytes: u64,
    pub unrecognized_entries: usize,
    pub removed_files: usize,
    pub removed_bytes: u64,
}

struct Shelf {
    path: PathBuf,
    directory: Dir,
    lease: File,
}

pub(super) struct HeldLease(File);

impl Drop for HeldLease {
    fn drop(&mut self) {
        // Release the lease even if a concurrently forked child has not yet
        // closed its inherited copy of this descriptor during exec.
        let _ = FileExt::unlock(&self.0);
    }
}

impl Shelf {
    fn open(pack_root: &Path, create: bool) -> io::Result<Option<Self>> {
        let parent = Dir::open_ambient_dir(pack_root, ambient_authority())?;
        if create {
            match parent.create_dir(SHELF) {
                Ok(()) => (),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
                Err(error) => return Err(error),
            }
        }
        let directory = match parent.open_dir_nofollow(SHELF) {
            Ok(dir) => dir,
            Err(error) if !create && error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let mut options = OpenOptions::new();
        options.read(true).write(true).follow(FollowSymlinks::No);
        #[cfg(unix)]
        {
            use cap_std::fs::OpenOptionsExt;
            options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
        }
        let opened = match directory.open_with(LEASE, &options) {
            Err(error) if create && error.kind() == io::ErrorKind::NotFound => {
                // Avoid a nonexclusive openat(O_CREAT) on the first lease:
                // concurrent APFS calls on the same absent name can return
                // a spurious ENOENT. One exclusive creator, then nofollow
                // open of the winner's inode, keeps both the race and the
                // lease identity out of the ordinary create path.
                let mut exclusive = options.clone();
                exclusive.create_new(true);
                match directory.open_with(LEASE, &exclusive) {
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                        directory.open_with(LEASE, &options)
                    }
                    result => result,
                }
            }
            result => result,
        };
        let lease = match opened {
            Ok(file) => file.into_std(),
            Err(error) if !create && error.kind() == io::ErrorKind::NotFound => {
                return invalid("pack staging shelf lacks its writer lease");
            }
            Err(error) => {
                return Err(io::Error::new(
                    error.kind(),
                    format!("open pack staging lease: {error}"),
                ));
            }
        };
        if !lease.metadata()?.is_file() {
            return invalid("pack staging writer lease is not an ordinary file");
        }
        Ok(Some(Self {
            path: pack_root.join(SHELF),
            directory,
            lease,
        }))
    }
}

/// The lease remains held by the caller until after the temporary file is
/// linked or dropped, including all verification and existing-target checks.
pub(super) fn writer(pack_root: &Path) -> io::Result<(HeldLease, tempfile::NamedTempFile)> {
    let shelf = Shelf::open(pack_root, true)?
        .ok_or_else(|| io::Error::other("cannot open pack staging shelf"))?;
    FileExt::try_lock_shared(&shelf.lease)
        .map_err(|error| busy(error, "pack staging is being inspected or cleaned"))?;
    let lease = HeldLease(shelf.lease);
    let stage = tempfile::Builder::new()
        .prefix(PREFIX)
        .rand_bytes(SUFFIX_LEN)
        .tempfile_in(shelf.path)?;
    Ok((lease, stage))
}

/// Only inspect/remove abandoned files in the reserved unpublished namespace.
/// No active writer can hold the shared lease while this test or sweep runs.
pub(crate) fn inspect(root: &Path, apply: bool) -> io::Result<StagedPacks> {
    let Some(pack_root) = directory(root, false)? else {
        return Ok(StagedPacks::default());
    };
    let Some(shelf) = Shelf::open(&pack_root, false)? else {
        return Ok(StagedPacks::default());
    };
    FileExt::try_lock_exclusive(&shelf.lease)
        .map_err(|error| busy(error, "pack staging still has an active attachment writer"))?;
    let _lease = HeldLease(shelf.lease);
    let mut report = StagedPacks::default();
    let mut garbage = Vec::new();
    for (index, entry) in shelf.directory.entries()?.enumerate() {
        if index >= MAX_ENTRIES {
            return invalid("pack staging observation exceeds its entry bound");
        }
        let entry = entry?;
        let name = entry.file_name();
        if name == LEASE {
            continue;
        }
        let recognized = name
            .to_str()
            .and_then(|name| name.strip_prefix(PREFIX))
            .is_some_and(|tail| {
                tail.len() == SUFFIX_LEN && tail.bytes().all(|b| b.is_ascii_alphanumeric())
            });
        let metadata = shelf.directory.symlink_metadata(&name)?;
        if !recognized || !metadata.is_file() {
            report.unrecognized_entries += 1;
            continue;
        }
        let bytes = metadata.len();
        report.staged_files += 1;
        report.staged_bytes = super::add_bytes(report.staged_bytes, bytes)?;
        garbage.push((name, bytes));
    }
    if apply {
        if report.unrecognized_entries != 0 {
            return invalid("unrecognized entries in pack staging shelf; no files removed");
        }
        #[cfg(unix)]
        let sync_target = {
            // Capability directories can be backed by Linux O_PATH, which
            // cannot fsync. Acquire an ordinary handle to the same directory
            // before touching any entries.
            let ordinary = File::open(&shelf.path)?;
            let physical =
                same_file::Handle::from_file(shelf.directory.try_clone()?.into_std_file())?;
            if same_file::Handle::from_file(ordinary.try_clone()?)? != physical {
                return invalid("pack staging shelf changed during cleanup");
            }
            ordinary
        };
        for (name, bytes) in garbage {
            shelf.directory.remove_file(&name)?;
            report.removed_files += 1;
            report.removed_bytes = super::add_bytes(report.removed_bytes, bytes)?;
        }
        #[cfg(unix)]
        sync_target.sync_all()?;
    }
    Ok(report)
}

fn busy(error: io::Error, message: &'static str) -> io::Error {
    if error.kind() == io::ErrorKind::WouldBlock
        || error
            .raw_os_error()
            .is_some_and(|code| Some(code) == fs2::lock_contended_error().raw_os_error())
    {
        io::Error::new(io::ErrorKind::WouldBlock, message)
    } else {
        error
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;

    #[test]
    fn concurrent_first_writers_share_one_initialized_lease() {
        for _ in 0..32 {
            let root = tempfile::tempdir().unwrap();
            let rendezvous = Barrier::new(4);
            let active = std::thread::scope(|scope| {
                (0..4)
                    .map(|_| {
                        let path = root.path();
                        let ready = &rendezvous;
                        scope.spawn(move || {
                            ready.wait();
                            writer(path).unwrap()
                        })
                    })
                    .collect::<Vec<_>>()
                    .into_iter()
                    .map(|job| job.join().unwrap())
                    .collect::<Vec<_>>()
            });
            let named = same_file::Handle::from_path(root.path().join(SHELF).join(LEASE)).unwrap();
            for (lease, _) in &active {
                let opened = same_file::Handle::from_file(lease.0.try_clone().unwrap()).unwrap();
                assert_eq!(opened, named);
            }
            // All first writers hold the same lease, so no cleanup can
            // run now (even if it races the first attachment elsewhere).
            let lock = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(root.path().join(SHELF).join(LEASE))
                .unwrap();
            assert!(FileExt::try_lock_exclusive(&lock).is_err());
            drop(active);
            FileExt::try_lock_exclusive(&lock).unwrap();
            FileExt::unlock(&lock).unwrap();
        }
    }
}
