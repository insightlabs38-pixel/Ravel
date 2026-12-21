use crate::{io::publish_new, pool::LoosePool, shared_pool::SharedPool};
use fs2::FileExt;
use rusqlite::{Connection, OpenFlags, params};
use serde::Serialize;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read},
    path::{Path, PathBuf},
    time::Duration,
};
use uuid::Uuid;

const READY: &[u8] = b"RAVEL-REPOSITORY 1\n";
pub(crate) const GROUPED_METADATA_SCHEMA: u32 = 18;
pub(crate) const GROUPED_METADATA_CATALOG_SCHEMA: u32 = 19;
pub(crate) const TYPED_INDEX_SCHEMA: u32 = 20;
pub(crate) const MAX_REPOSITORY_SCHEMA: u32 = TYPED_INDEX_SCHEMA;
const DB: &str = "state.sqlite";
const LOCK: &str = "init.lock";
const DEFAULT_BRANCH: &str = "main";

#[derive(Debug, Clone, Eq, PartialEq, Serialize)]
pub struct RepositoryInfo {
    pub id: Uuid,
    pub pool_id: Uuid,
    pub default_branch: String,
    pub root: PathBuf,
}

#[derive(Debug, Serialize)]
pub struct PoolRebinding {
    pub repository: Uuid,
    pub pool: Uuid,
    pub path: PathBuf,
    pub changed: bool,
    pub verified_retained_objects: usize,
}

pub(crate) struct RepositoryFileLock(File);

impl Drop for RepositoryFileLock {
    fn drop(&mut self) {
        let _ = FileExt::unlock(&self.0);
    }
}

#[derive(Clone, Copy)]
enum Initialization {
    Ordinary,
    GitImport,
    BundleRestore,
}

impl Initialization {
    fn guard(self) -> Option<(&'static str, &'static [u8], &'static str)> {
        match self {
            Self::Ordinary => None,
            Self::GitImport => Some((
                "GIT_IMPORT",
                b"Ravel Git import v1\n",
                "incomplete Git import; retry into a new directory",
            )),
            Self::BundleRestore => Some((
                "BUNDLE_RESTORE",
                b"Ravel bundle restore v1\n",
                "incomplete bundle restore; retry into a new directory",
            )),
        }
    }
}

pub struct Repository {
    info: RepositoryInfo,
    pool: LoosePool,
}

impl Repository {
    /// Initialize an ordinary directory without mutating tracked workspace files.
    /// The ready marker is published only after the independent pool and committed SQLite schema.
    pub fn initialize(root: &Path) -> io::Result<Self> {
        Self::initialize_at(root, None, None)
    }

    pub fn initialize_shared(root: &Path, pool: &SharedPool) -> io::Result<Self> {
        Self::initialize_at(root, None, Some(pool))
    }

    /// Restore one independent member while its initialization lock is still
    /// held and before its READY marker exists.
    pub(crate) fn initialize_restored(
        root: &Path,
        restored: Uuid,
        populate: impl FnOnce(&Self) -> io::Result<()>,
    ) -> io::Result<Self> {
        Self::initialize_at_with(
            root,
            Some(restored),
            None,
            Initialization::Ordinary,
            populate,
        )
    }

    /// Initialize a new private Git migration destination without exposing it
    /// or allowing ordinary init to resume it if translation is interrupted.
    pub(crate) fn initialize_git_import(
        root: &Path,
        populate: impl FnOnce(&Self) -> io::Result<()>,
    ) -> io::Result<Self> {
        Self::initialize_at_with(root, None, None, Initialization::GitImport, populate)
    }

    /// Fail closed if the transient guard was removed or READY already exists.
    pub(crate) fn require_pending_git_import(&self) -> io::Result<()> {
        self.require_pending_initialization(Initialization::GitImport)
    }

    pub(crate) fn require_pending_bundle_restore(&self) -> io::Result<()> {
        self.require_pending_initialization(Initialization::BundleRestore)
    }

    fn require_pending_initialization(&self, initialization: Initialization) -> io::Result<()> {
        let metadata = self.info().root.join(".ravel");
        let (guard, _, _) = initialization
            .guard()
            .expect("private initialization guard");
        if !fs::symlink_metadata(metadata.join(guard))?.is_file() {
            return invalid("private materialization requires its pending initialization");
        }
        match fs::symlink_metadata(metadata.join("READY")) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
            Ok(_) => invalid("an initialized repository cannot use private import materialization"),
        }
    }

    pub(crate) fn initialize_bundle_restore(
        root: &Path,
        identity: Option<Uuid>,
        populate: impl FnOnce(&Self) -> io::Result<()>,
    ) -> io::Result<Self> {
        Self::initialize_at_with(
            root,
            identity,
            None,
            Initialization::BundleRestore,
            populate,
        )
    }

    fn initialize_at(
        root: &Path,
        restored: Option<Uuid>,
        requested: Option<&SharedPool>,
    ) -> io::Result<Self> {
        Self::initialize_at_with(root, restored, requested, Initialization::Ordinary, |_| {
            Ok(())
        })
    }
    fn initialize_at_with(
        root: &Path,
        restored: Option<Uuid>,
        requested: Option<&SharedPool>,
        initialization: Initialization,
        before_ready: impl FnOnce(&Self) -> io::Result<()>,
    ) -> io::Result<Self> {
        let root = fs::canonicalize(root)?;
        if let Some(pool) = requested {
            pool.require_independent(&root)?;
        }
        let metadata = root.join(".ravel");
        match fs::create_dir(&metadata) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                if !fs::symlink_metadata(&metadata)?.is_dir() {
                    return invalid("repository metadata path is not an ordinary directory");
                }
                if !metadata.join(LOCK).is_file() {
                    return invalid(
                        "existing metadata directory has no Ravel initialization marker",
                    );
                }
            }
            Err(e) => return Err(e),
        }
        if let Ok(meta) = fs::symlink_metadata(metadata.join(LOCK)) {
            if !meta.is_file() {
                return invalid("repository lock is not an ordinary file");
            }
        }
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(metadata.join(LOCK))?;
        FileExt::try_lock_exclusive(&lock)?;
        let _lock = RepositoryFileLock(lock);
        if fs::symlink_metadata(metadata.join("READY")).is_ok() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "repository already initialized",
            ));
        }
        for (name, _, message) in [Initialization::GitImport, Initialization::BundleRestore]
            .into_iter()
            .filter_map(Initialization::guard)
        {
            match fs::symlink_metadata(metadata.join(name)) {
                Ok(_) => return invalid(message),
                Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                Err(error) => return Err(error),
            }
        }
        if let Some((name, bytes, _)) = initialization.guard() {
            // A failed or interrupted import must not be reinterpreted as
            // ordinary initialization, which could expose provisional refs.
            publish_new(&metadata.join(name), bytes)?;
        }
        let pool_dir = metadata.join("pool");
        let bound = SharedPool::binding(&metadata, &root)?;
        let shared = match (bound.as_ref(), requested) {
            (Some(old), Some(new)) if old.id() != new.id() || old.root() != new.root() => {
                return invalid("interrupted initialization already names a different shared pool");
            }
            (Some(old), _) if restored.is_none() => Some(old),
            (Some(_), _) => return invalid("Project restore cannot reuse a shared pool binding"),
            (None, Some(new)) => {
                if metadata.join(DB).try_exists()? || pool_dir.try_exists()? {
                    return invalid("cannot replace an existing initialization with a shared pool");
                }
                new.write_binding(&metadata, &root)?;
                Some(new)
            }
            (None, None) => None,
        };
        let (pool_id, pool) = if let Some(shared) = shared {
            (shared.id(), shared.objects()?)
        } else {
            ensure_directory(&pool_dir)?;
            let id = if metadata.join(DB).try_exists()? {
                read_pool_id(&pool_dir)?
            } else {
                ensure_pool_id(&pool_dir)?
            };
            (id, LoosePool::open(&pool_dir)?)
        };
        let mut connection = database(&metadata, true)?;
        connection
            .pragma_update(None, "journal_mode", "WAL")
            .map_err(sql_error)?;
        let txn = connection.transaction().map_err(sql_error)?;
        let version: u32 = txn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(sql_error)?;
        match version {
            0 => {
                txn.execute_batch(
                    "CREATE TABLE repository (
                        singleton INTEGER PRIMARY KEY CHECK(singleton=1),
                        uuid TEXT NOT NULL, pool_uuid TEXT NOT NULL, default_branch TEXT NOT NULL
                    ) STRICT;
                    CREATE TABLE refs (
                        namespace TEXT NOT NULL,
                        name TEXT NOT NULL,
                        object_id BLOB NOT NULL CHECK(length(object_id)=32),
                        PRIMARY KEY(namespace,name)
                    ) WITHOUT ROWID, STRICT;
                    PRAGMA user_version = 1;",
                )
                .map_err(sql_error)?;
                txn.execute(
                    "INSERT INTO repository VALUES(1, ?1, ?2, ?3)",
                    params![
                        restored.unwrap_or_else(Uuid::new_v4).to_string(),
                        pool_id.to_string(),
                        DEFAULT_BRANCH
                    ],
                )
                .map_err(sql_error)?;
            }
            1..=MAX_REPOSITORY_SCHEMA => (),
            _ => return invalid("unknown SQLite repository schema version"),
        }
        txn.commit().map_err(sql_error)?;
        let info = load_info(&connection, root, pool_id)?;
        if restored.is_some_and(|id| id != info.id) {
            return invalid("interrupted repository restore has a different identity");
        }
        if let Some(shared) = shared {
            shared.enroll(info.id, &info.root)?;
        }
        let repo = Self { info, pool };
        before_ready(&repo)?;
        publish_new(&metadata.join("READY"), READY)?;
        #[cfg(unix)]
        File::open(&repo.info.root)?.sync_all()?;
        Ok(repo)
    }

    pub fn open(root: &Path) -> io::Result<Self> {
        let root = fs::canonicalize(root)?;
        let metadata = root.join(".ravel");
        if !fs::symlink_metadata(&metadata)?.is_dir() {
            return invalid("repository metadata path is not an ordinary directory");
        }
        if read_small(&metadata.join("READY"))? != READY {
            return invalid("unrecognized or incomplete repository marker");
        }
        let shared = SharedPool::binding(&metadata, &root)?;
        let (pool_id, pool) = if let Some(shared) = &shared {
            (shared.id(), shared.objects()?)
        } else {
            let pool_dir = metadata.join("pool");
            if !fs::symlink_metadata(&pool_dir)?.is_dir() {
                return invalid("private pool path is not an ordinary directory");
            }
            (
                read_pool_id(&pool_dir)?,
                LoosePool::open_existing(&pool_dir)?,
            )
        };
        Self::open_validated_root(root, &metadata, pool_id, pool, shared.as_ref())
    }

    /// Reuse the caller's exact exclusive pool lease when auditing enrolled
    /// roots. A normal opener always acquires its own shared lease instead.
    pub(crate) fn open_for_guarded_audit(root: &Path, pool: &SharedPool) -> io::Result<Self> {
        if !pool.is_maintenance_owner() {
            return invalid("guarded audit needs an exclusive pool lease");
        }
        let root = fs::canonicalize(root)?;
        let metadata = root.join(".ravel");
        if !fs::symlink_metadata(&metadata)?.is_dir()
            || read_small(&metadata.join("READY"))? != READY
        {
            return invalid("guarded audit requires a ready enrolled repository");
        }
        let (bound, _) = SharedPool::observed_binding(&metadata)?.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "guarded member is not bound to its pool",
            )
        })?;
        if bound.id != pool.id() || bound.path != pool.root() {
            return invalid("guarded member binding refers to another pool");
        }
        Self::open_validated_root(root, &metadata, pool.id(), pool.objects()?, Some(pool))
    }

    fn open_validated_root(
        root: PathBuf,
        metadata: &Path,
        pool_id: Uuid,
        pool: LoosePool,
        shared: Option<&SharedPool>,
    ) -> io::Result<Self> {
        let connection = database(metadata, false)?;
        let version: u32 = connection
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(sql_error)?;
        if !matches!(version, 1..=MAX_REPOSITORY_SCHEMA) {
            return invalid("unknown SQLite repository schema version");
        }
        // The index feature floor must not erase the physical metadata
        // decoder required by earlier repositories. Record it explicitly so
        // loss of a catalog can never turn a packed repo into a loose one.
        let (single_group, grouped_catalog) = if version == TYPED_INDEX_SCHEMA {
            let layout: u8 = connection
                .query_row(
                    "SELECT metadata_layout FROM typed_index_storage WHERE singleton=1",
                    [],
                    |row| row.get(0),
                )
                .map_err(sql_error)?;
            match layout {
                0 => (false, false),
                1 => (true, false),
                2 => (false, true),
                _ => return invalid("unknown metadata layout for typed index"),
            }
        } else {
            (
                version == GROUPED_METADATA_SCHEMA,
                version == GROUPED_METADATA_CATALOG_SCHEMA,
            )
        };
        if single_group {
            if shared.is_some() {
                return invalid("grouped metadata requires a private repository pool");
            }
            let storage = connection
                .query_row(
                    "SELECT records, bytes FROM packed_metadata_storage WHERE singleton=1",
                    [],
                    |r| {
                        Ok(crate::pool::GroupedMetadataStorage {
                            records: r.get(0)?,
                            bytes: r.get(1)?,
                        })
                    },
                )
                .map_err(sql_error)?;
            pool.attach_declared_metadata_group(storage)?;
        }
        if grouped_catalog {
            if shared.is_some() {
                return invalid("grouped metadata requires a private repository pool");
            }
            let mut query = connection.prepare(
                "SELECT ordinal, records, bytes FROM packed_metadata_groups ORDER BY ordinal LIMIT ?1",
            ).map_err(sql_error)?;
            let mut rows = query
                .query([crate::pool::MAX_METADATA_GROUPS + 1])
                .map_err(sql_error)?;
            let mut storage = Vec::new();
            while let Some(row) = rows.next().map_err(sql_error)? {
                if row.get::<_, usize>(0).map_err(sql_error)? != storage.len() {
                    return invalid("metadata group catalog ordinals must be contiguous");
                }
                storage.push(crate::pool::GroupedMetadataStorage {
                    records: row.get(1).map_err(sql_error)?,
                    bytes: row.get(2).map_err(sql_error)?,
                });
            }
            pool.attach_declared_metadata_groups(&storage)?;
        }
        let info = load_info(&connection, root, pool_id)?;
        if let Some(shared) = shared {
            shared.require_member(info.id, &info.root)?;
        }
        Ok(Self { info, pool })
    }

    /// Point an enrolled repository at the same verified pool after it moved.
    /// Does not move, delete, or republish any objects, refs, or Project pins.
    pub fn rebind_shared_pool(
        root: &Path,
        moved: &Path,
        expected: Uuid,
    ) -> io::Result<PoolRebinding> {
        let root = fs::canonicalize(root)?;
        let metadata = root.join(".ravel");
        if !fs::symlink_metadata(&metadata)?.is_dir()
            || read_small(&metadata.join("READY"))? != READY
        {
            return invalid("pool rebinding needs an ordinary ready repository root");
        }
        let Some((old, captured)) = SharedPool::observed_binding(&metadata)? else {
            return invalid("repository has no shared pool binding");
        };
        let new = SharedPool::open(moved)?;
        new.require_independent(&root)?;
        let root_handle =
            cap_std::fs::Dir::open_ambient_dir(new.root(), cap_std::ambient_authority())?;
        let verified_location = pool_directory_identity(&root_handle)?;
        if old.id != expected || new.id() != expected {
            return invalid("relocated pool does not match the exact registered pool identity");
        }
        let changed = old.path != new.root();
        if changed {
            prior_pool_must_be_unavailable(&old.path)?;
        }
        let candidate =
            Self::open_validated_root(root, &metadata, new.id(), new.objects()?, Some(&new))?;
        let _worktree = candidate.lock_worktree(true)?;
        let Some((_, current)) = SharedPool::observed_binding(&metadata)? else {
            return invalid("shared pool binding disappeared while acquiring relocation lock");
        };
        if current != captured {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "shared pool binding changed while acquiring relocation lock",
            ));
        }
        let db = database(&metadata, false)?;
        crate::journal::ensure_idle(&db)?;
        let retained = candidate.retained_object_ids(true)?;
        // Format-1 pools cannot acquire a packed-only dependency merely
        // by changing path. Compact and guarded pools fence older readers
        // via READY/schema, and every retained record was checked above.
        if !new.allows_packed_rebind() {
            for id in &retained {
                if !candidate.pool().contains_loose_record(*id)? {
                    return invalid(
                        "relocated pool lacks a retained loose object; packed-only relocation is not enabled",
                    );
                }
            }
        }
        let verified_retained_objects = retained.len();
        let current_location =
            cap_std::fs::Dir::open_ambient_dir(new.root(), cap_std::ambient_authority())?;
        if pool_directory_identity(&current_location)? != verified_location {
            return invalid("relocated pool directory changed during verification");
        }
        if changed {
            prior_pool_must_be_unavailable(&old.path)?;
            let current_pool = SharedPool::open(new.root())?;
            if current_pool.id() != expected
                || current_pool.root() != new.root()
                || !current_pool.same_storage_layout(&new)
            {
                return invalid("relocated pool marker changed during verification");
            }
            current_pool.require_member(candidate.info.id, &candidate.info.root)?;
            current_pool.replace_binding(&metadata, &captured)?;
        }
        Ok(PoolRebinding {
            repository: candidate.info.id,
            pool: expected,
            path: new.root().to_path_buf(),
            changed,
            verified_retained_objects,
        })
    }

    pub fn info(&self) -> &RepositoryInfo {
        &self.info
    }

    /// Serialize cooperating worktree readers and writers on the stable
    /// repository lock inode. Drop the handle to release the OS lock.
    pub(crate) fn lock_worktree(&self, exclusive: bool) -> io::Result<RepositoryFileLock> {
        let path = self.info.root.join(".ravel").join(LOCK);
        if !fs::symlink_metadata(&path)?.is_file() {
            return invalid("repository lock is not an ordinary file");
        }
        let file = OpenOptions::new().read(true).write(exclusive).open(path)?;
        if exclusive {
            FileExt::try_lock_exclusive(&file)?;
        } else {
            FileExt::try_lock_shared(&file)?;
        }
        Ok(RepositoryFileLock(file))
    }

    pub fn pool(&self) -> &LoosePool {
        &self.pool
    }
}

fn pool_directory_identity(directory: &cap_std::fs::Dir) -> io::Result<(u64, u64)> {
    use cap_fs_ext::MetadataExt;
    let metadata = directory.dir_metadata()?;
    Ok((metadata.dev(), metadata.ino()))
}

fn prior_pool_must_be_unavailable(prior: &Path) -> io::Result<()> {
    match fs::symlink_metadata(prior) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "old shared pool path still exists; refusing a split binding",
        )),
        Err(error) => Err(error),
    }
}

/// Coordinate cooperating Windows metadata writers before entering SQLite's
/// cold WAL admission path. This is not an authority to update a ref; the
/// original SQLite preconditions and transaction still decide publication.
#[cfg(windows)]
pub(crate) fn lock_metadata_writer(metadata: &Path) -> io::Result<RepositoryFileLock> {
    use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
    use cap_std::{
        ambient_authority,
        fs::{Dir, OpenOptions, OpenOptionsExt},
    };
    use std::time::Instant;

    let directory = Dir::open_ambient_dir(metadata, ambient_authority())?;
    // Allow cooperating handles to open concurrently, but do not let the
    // lock inode be deleted or replaced while an admission handle is open.
    const FILE_SHARE_READ_WRITE: u32 = 1 | 2;
    let mut options = OpenOptions::new();
    options
        .read(true)
        .write(true)
        .create(true)
        .share_mode(FILE_SHARE_READ_WRITE)
        .follow(FollowSymlinks::No);
    let file = directory
        .open_with("metadata-writer.lock", &options)?
        .into_std();
    if !file.metadata()?.is_file() {
        return invalid("metadata writer lock is not an ordinary file");
    }
    let busy = fs2::lock_contended_error().raw_os_error();
    let deadline = Instant::now() + METADATA_BUSY_TIMEOUT;
    loop {
        match FileExt::try_lock_exclusive(&file) {
            Ok(()) => return Ok(RepositoryFileLock(file)),
            Err(error)
                if busy.is_some_and(|code| error.raw_os_error() == Some(code))
                    || error.kind() == io::ErrorKind::WouldBlock =>
            {
                let now = Instant::now();
                if now >= deadline {
                    return Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        "timed out waiting for the Windows metadata writer",
                    ));
                }
                // Wait for the explicit writer lock. Never retry a SQL
                // mutation, retry COMMIT, or extend SQLite's busy timeout.
                std::thread::sleep((deadline - now).min(Duration::from_millis(5)));
            }
            Err(error) => return Err(error),
        }
    }
}

const METADATA_BUSY_TIMEOUT: Duration = Duration::from_secs(2);

pub(crate) fn database(metadata: &Path, create: bool) -> io::Result<Connection> {
    let path = metadata.join(DB);
    for name in [DB, "state.sqlite-wal", "state.sqlite-shm"] {
        match fs::symlink_metadata(metadata.join(name)) {
            Ok(meta) if !meta.is_file() => {
                return invalid("SQLite metadata is not an ordinary file");
            }
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => (),
        }
    }
    let mut flags = OpenFlags::SQLITE_OPEN_READ_WRITE;
    if create {
        flags |= OpenFlags::SQLITE_OPEN_CREATE;
    }
    let c = Connection::open_with_flags(path, flags).map_err(sql_error)?;
    c.busy_timeout(METADATA_BUSY_TIMEOUT).map_err(sql_error)?;
    c.execute_batch("PRAGMA foreign_keys = ON; PRAGMA synchronous = FULL;")
        .map_err(sql_error)?;
    Ok(c)
}

pub(crate) fn database_read_only(metadata: &Path) -> io::Result<Connection> {
    for name in [
        DB,
        "state.sqlite-wal",
        "state.sqlite-shm",
        "state.sqlite-journal",
    ] {
        match fs::symlink_metadata(metadata.join(name)) {
            Ok(meta) if meta.is_file() => (),
            Ok(_) => return invalid("SQLite metadata is not an ordinary file"),
            Err(error) if error.kind() == io::ErrorKind::NotFound && name != DB => {}
            Err(error) => return Err(error),
        }
    }
    let connection =
        Connection::open_with_flags(metadata.join(DB), OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(sql_error)?;
    connection
        .busy_timeout(METADATA_BUSY_TIMEOUT)
        .map_err(sql_error)?;
    Ok(connection)
}

fn load_info(c: &Connection, root: PathBuf, pool_id: Uuid) -> io::Result<RepositoryInfo> {
    let (id, bound, default_branch): (String, String, String) = c
        .query_row(
            "SELECT uuid,pool_uuid,default_branch FROM repository WHERE singleton=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .map_err(sql_error)?;
    if parse_uuid(&bound)? != pool_id || default_branch.parse::<crate::refs::BranchName>().is_err()
    {
        return invalid("repository metadata has a mismatched pool or invalid default branch");
    }
    Ok(RepositoryInfo {
        id: parse_uuid(&id)?,
        pool_id,
        default_branch,
        root,
    })
}

fn ensure_pool_id(dir: &Path) -> io::Result<Uuid> {
    let path = dir.join("ID");
    match read_pool_id(dir) {
        Ok(id) => Ok(id),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let id = Uuid::new_v4();
            publish_new(&path, id.to_string().as_bytes())?;
            Ok(id)
        }
        Err(e) => Err(e),
    }
}

pub(crate) fn read_pool_id(dir: &Path) -> io::Result<Uuid> {
    let data = read_small(&dir.join("ID"))?;
    let s = std::str::from_utf8(&data).map_err(io::Error::other)?;
    parse_uuid(s)
}

fn parse_uuid(s: &str) -> io::Result<Uuid> {
    let id = Uuid::parse_str(s).map_err(io::Error::other)?;
    if id.get_version_num() != 4 || id.to_string() != s {
        return invalid("noncanonical repository or pool identifier");
    }
    Ok(id)
}

fn read_small(path: &Path) -> io::Result<Vec<u8>> {
    if !fs::symlink_metadata(path)?.is_file() {
        return invalid("repository metadata file is not an ordinary file");
    }
    let file = File::open(path)?;
    let mut bytes = Vec::new();
    file.take(128).read_to_end(&mut bytes)?;
    if bytes.len() == 128 {
        return invalid("repository metadata file exceeds its limit");
    }
    Ok(bytes)
}

fn ensure_directory(path: &Path) -> io::Result<()> {
    match fs::create_dir(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            if fs::symlink_metadata(path)?.is_dir() {
                Ok(())
            } else {
                invalid("private pool path is not an ordinary directory")
            }
        }
        Err(e) => Err(e),
    }
}

fn invalid<T>(why: &'static str) -> io::Result<T> {
    Err(io::Error::new(io::ErrorKind::InvalidData, why))
}

pub(crate) fn sql_error(e: rusqlite::Error) -> io::Error {
    io::Error::other(e)
}

#[cfg(test)]
mod shared_initialization_tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn enrollment_cut_child() {
        let Some(root) = std::env::var_os("RAVEL_SHARED_CUT_REPO") else {
            return;
        };
        let pool_path = std::env::var_os("RAVEL_SHARED_CUT_POOL").unwrap();
        let pool = SharedPool::open(Path::new(&pool_path)).unwrap();
        Repository::initialize_at_with(
            Path::new(&root),
            None,
            Some(&pool),
            Initialization::Ordinary,
            |_| {
                std::process::exit(74);
            },
        )
        .unwrap();
        panic!("did not reach the enrollment cut");
    }

    #[test]
    fn interrupted_enrollment_resumes_exact_identity_before_ready() {
        let t = tempfile::tempdir().unwrap();
        let pool = SharedPool::initialize(&t.path().join("shared")).unwrap();
        let root = t.path().join("repo");
        fs::create_dir(&root).unwrap();
        let out = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "repository::shared_initialization_tests::enrollment_cut_child",
            ])
            .env("RAVEL_SHARED_CUT_REPO", &root)
            .env("RAVEL_SHARED_CUT_POOL", pool.root())
            .status()
            .unwrap();
        assert_eq!(out.code(), Some(74));
        assert!(Repository::open(&root).is_err());
        let members = pool.members().unwrap();
        assert_eq!(members.len(), 1);
        assert_eq!(members[0].root, root.canonicalize().unwrap());
        let resumed = Repository::initialize(&root).unwrap();
        assert_eq!(resumed.info().id, members[0].repository);
        assert_eq!(Repository::open(&root).unwrap().info().pool_id, pool.id());
        assert_eq!(pool.members().unwrap().len(), 1);
    }
}

#[cfg(test)]
mod restore_population_tests {
    use super::*;
    use std::process::Command;

    const DATA: &[u8] = b"verified staged member content";

    #[test]
    fn population_cut_child() {
        let Some(root) = std::env::var_os("RAVEL_POPULATION_CUT") else {
            return;
        };
        let root = Path::new(&root);
        let identity = Uuid::from_u128(0x4987_5954_98bd_4c44_85d2_e967_8c16_9361);
        Repository::initialize_restored(root, identity, |repo| {
            repo.pool().populate_provisional(|pool| -> io::Result<()> {
                pool.put_blob(DATA, DATA.len() as u64, crate::object::blob_id(DATA))?;
                assert!(Repository::open(root).is_err());
                assert!(Repository::initialize(root).is_err());
                std::process::exit(76);
            })
        })
        .unwrap();
        panic!("did not reach the deferred directory barrier");
    }

    #[test]
    fn interrupted_population_cannot_open_as_a_ready_repository() {
        let t = tempfile::tempdir().unwrap();
        let original = t.path().join("abrupt");
        fs::create_dir(&original).unwrap();
        let result = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "repository::restore_population_tests::population_cut_child",
            ])
            .env("RAVEL_POPULATION_CUT", &original)
            .status()
            .unwrap();
        assert_eq!(result.code(), Some(76));
        assert!(!original.join(".ravel/READY").exists());
        assert!(Repository::open(&original).is_err());

        let retry = t.path().join("retry");
        fs::create_dir(&retry).unwrap();
        let id = crate::object::blob_id(DATA);
        let same_identity = Uuid::from_u128(0x4987_5954_98bd_4c44_85d2_e967_8c16_9361);
        Repository::initialize_restored(&retry, same_identity, |repo| {
            repo.pool().populate_provisional(|pool| {
                pool.put_blob(DATA, DATA.len() as u64, id)?;
                Ok(())
            })?;
            assert!(Repository::open(&retry).is_err());
            Ok(())
        })
        .unwrap();
        let reopened = Repository::open(&retry).unwrap();
        assert_eq!(reopened.info().id, same_identity);
        assert_eq!(reopened.content(id).unwrap().unwrap(), DATA);
        assert!(reopened.branches().unwrap().is_empty());
    }
}
