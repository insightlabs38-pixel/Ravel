use crate::{io::publish_new, pool::LoosePool};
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

pub(crate) struct WorktreeLock(File);

impl Drop for WorktreeLock {
    fn drop(&mut self) {
        let _ = FileExt::unlock(&self.0);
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
        Self::initialize_as(root, None)
    }

    // Only verified Project restore uses the original logical repository
    // identity. The object pool still gets a fresh, machine-local identity.
    pub(crate) fn initialize_as(root: &Path, restored: Option<Uuid>) -> io::Result<Self> {
        let root = fs::canonicalize(root)?;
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
        let _lock = WorktreeLock(lock);
        if fs::symlink_metadata(metadata.join("READY")).is_ok() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "repository already initialized",
            ));
        }
        let pool_dir = metadata.join("pool");
        ensure_directory(&pool_dir)?;
        let pool_id = if metadata.join(DB).try_exists()? {
            read_pool_id(&pool_dir)?
        } else {
            ensure_pool_id(&pool_dir)?
        };
        let pool = LoosePool::open(&pool_dir)?;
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
            1..=12 => (),
            _ => return invalid("unknown SQLite repository schema version"),
        }
        txn.commit().map_err(sql_error)?;
        let info = load_info(&connection, root, pool_id)?;
        if restored.is_some_and(|id| id != info.id) {
            return invalid("interrupted repository restore has a different identity");
        }
        publish_new(&metadata.join("READY"), READY)?;
        #[cfg(unix)]
        File::open(&info.root)?.sync_all()?;
        Ok(Self { info, pool })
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
        let pool_dir = metadata.join("pool");
        if !fs::symlink_metadata(&pool_dir)?.is_dir() {
            return invalid("private pool path is not an ordinary directory");
        }
        let pool_id = read_pool_id(&pool_dir)?;
        let connection = database(&metadata, false)?;
        let version: u32 = connection
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(sql_error)?;
        if !matches!(version, 1..=12) {
            return invalid("unknown SQLite repository schema version");
        }
        let info = load_info(&connection, root, pool_id)?;
        let pool = LoosePool::open_existing(&pool_dir)?;
        Ok(Self { info, pool })
    }

    pub fn info(&self) -> &RepositoryInfo {
        &self.info
    }

    /// Serialize cooperating worktree readers and writers on the stable
    /// repository lock inode. Drop the handle to release the OS lock.
    pub(crate) fn lock_worktree(&self, exclusive: bool) -> io::Result<WorktreeLock> {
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
        Ok(WorktreeLock(file))
    }

    pub fn pool(&self) -> &LoosePool {
        &self.pool
    }
}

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
    c.busy_timeout(Duration::from_secs(2)).map_err(sql_error)?;
    c.execute_batch("PRAGMA foreign_keys = ON; PRAGMA synchronous = FULL;")
        .map_err(sql_error)?;
    Ok(c)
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
        return invalid(
            "repository metadata has a mismatched private pool or invalid default branch",
        );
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

fn read_pool_id(dir: &Path) -> io::Result<Uuid> {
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
