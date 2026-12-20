//! A format-fenced compatibility lease. This neither enumerates roots nor
//! grants permission to delete anything from a pool.
use super::{READY_GUARDED, READY_GUARDED_METADATA, invalid, read_pool_id};
use crate::io::{publish_new, read_bounded};
use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use std::{fs::File, io, path::Path, sync::Arc};
use uuid::Uuid;

const LEASE: &str = "maintenance-v1.lock";

pub(crate) struct SharedLease {
    file: File,
    root: same_file::Handle,
    exclusive: bool,
}
impl SharedLease {
    pub(super) fn exclusive(&self) -> bool {
        self.exclusive
    }
    pub(crate) fn covers(&self, root: &Path) -> io::Result<bool> {
        Ok(self.root == same_file::Handle::from_path(root)?)
    }
    #[cfg(unix)]
    pub(super) fn covers_directory(&self, root: &Dir) -> io::Result<bool> {
        Ok(self.root == same_file::Handle::from_file(root.try_clone()?.into_std_file())?)
    }
}
impl Drop for SharedLease {
    fn drop(&mut self) {
        let _ = fs2::FileExt::unlock(&self.file);
    }
}

pub(super) fn create(root: &Path) -> io::Result<()> {
    publish_new(&root.join(LEASE), b"RAVEL-SHARED-MAINTENANCE 1\n")
}

fn open(root: &Path) -> io::Result<File> {
    let directory = Dir::open_ambient_dir(root, ambient_authority())?;
    let mut options = OpenOptions::new();
    options.read(true).write(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
    }
    let file = directory.open_with(LEASE, &options)?.into_std();
    if !file.metadata()?.is_file() {
        return Err(invalid(
            "shared-pool maintenance lease is not an ordinary file",
        ));
    }
    Ok(file)
}

fn busy(err: io::Error) -> io::Error {
    if err.kind() == io::ErrorKind::WouldBlock
        || err
            .raw_os_error()
            .is_some_and(|code| Some(code) == fs2::lock_contended_error().raw_os_error())
    {
        io::Error::new(
            io::ErrorKind::WouldBlock,
            "shared pool has a conflicting compatible handle",
        )
    } else {
        err
    }
}

pub(super) fn shared(root: &Path) -> io::Result<Arc<SharedLease>> {
    let physical_root = same_file::Handle::from_path(root)?;
    let file = open(root)?;
    fs2::FileExt::try_lock_shared(&file).map_err(busy)?;
    let lease = SharedLease {
        file,
        root: physical_root,
        exclusive: false,
    };
    if !lease.covers(root)? {
        return Err(invalid("guarded pool moved during lease acquisition"));
    }
    Ok(Arc::new(lease))
}

fn guarded_marker_version(root: &Path) -> io::Result<Option<u32>> {
    let path = root.join("READY");
    let entry = match std::fs::symlink_metadata(&path) {
        Ok(entry) => entry,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    // Private repositories do not use the fixed shared pool markers.
    if !entry.is_file() || entry.len() != READY_GUARDED.len() as u64 {
        return Ok(None);
    }
    let marker = read_bounded(File::open(path)?, READY_GUARDED.len() as u64)?;
    Ok(match marker.as_slice() {
        READY_GUARDED => Some(4),
        READY_GUARDED_METADATA => Some(5),
        _ => None,
    })
}

pub(crate) fn requires_lease(root: &Path) -> io::Result<bool> {
    Ok(guarded_marker_version(root)?.is_some())
}

fn identity(root: &Path, expected: Uuid) -> io::Result<u32> {
    let version = guarded_marker_version(root)?
        .ok_or_else(|| invalid("maintenance checks require a guarded shared pool"))?;
    let observed = read_pool_id(root)?;
    if observed != expected {
        return Err(invalid(
            "guarded shared pool identity differs from the expected pool",
        ));
    }
    Ok(version)
}

pub(super) fn check(root: &Path, expected: Uuid) -> io::Result<()> {
    exclusive(root, expected).map(|_| ())
}

pub(super) fn exclusive(root: &Path, expected: Uuid) -> io::Result<Arc<SharedLease>> {
    let root = std::fs::canonicalize(root)?;
    let expected_version = identity(&root, expected)?;
    let physical_root = same_file::Handle::from_path(&root)?;
    let file = open(&root)?;
    fs2::FileExt::try_lock_exclusive(&file).map_err(busy)?;
    let guard = SharedLease {
        file,
        root: physical_root,
        exclusive: true,
    };
    if identity(&root, expected)? != expected_version {
        return Err(invalid(
            "guarded shared pool marker changed during lease acquisition",
        ));
    }
    let db = crate::repository::database_read_only(&root)?;
    let version: u32 = db
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(crate::repository::sql_error)?;
    let uid: String = db
        .query_row("SELECT uid FROM shared_pool WHERE singleton=1", [], |row| {
            row.get(0)
        })
        .map_err(crate::repository::sql_error)?;
    if version != expected_version || uid != expected.to_string() || !guard.covers(&root)? {
        return Err(invalid("guarded shared pool registry and marker disagree"));
    }
    Ok(Arc::new(guard))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{repository::Repository, shared_pool::SharedPool};
    use std::fs;

    #[test]
    fn exclusive_guard_blocks_an_ordinary_open_and_scopes_the_internal_view() {
        let temp = tempfile::tempdir().unwrap();
        let at = temp.path();
        let shared = at.join("guarded");
        let other = at.join("other");
        let member = at.join("member");
        let stranger = at.join("stranger");
        fs::create_dir(&member).unwrap();
        fs::create_dir(&stranger).unwrap();
        let pool = SharedPool::initialize_guarded(&shared).unwrap();
        let ignored = SharedPool::initialize_guarded(&other).unwrap();
        let expected = pool.id();
        let native = Repository::initialize_shared(&member, &pool)
            .unwrap()
            .info()
            .id;
        drop(Repository::initialize_shared(&stranger, &ignored).unwrap());
        drop(pool);
        let lease = exclusive(&shared, expected).unwrap();
        let held = SharedPool::open_with_lease(&shared, Some(lease.clone())).unwrap();
        assert!(
            Repository::open(&member)
                .err()
                .is_some_and(|error| error.kind() == io::ErrorKind::WouldBlock)
        );
        let internal = Repository::open_for_guarded_audit(&member, &held).unwrap();
        assert_eq!(internal.info().id, native);
        assert!(Repository::open_for_guarded_audit(&stranger, &held).is_err());
        drop(lease);
        drop(held);
        assert!(SharedPool::check_maintenance_idle(&shared, expected).is_err());
        drop(internal);
        SharedPool::check_maintenance_idle(&shared, expected).unwrap();
        assert_eq!(Repository::open(&member).unwrap().info().id, native);
    }
}
