//! An explicit machine-local immutable object pool with durable repository
//! enrollment. The registry is not yet a garbage-collection authority.
use crate::{
    io::{publish_new, read_bounded},
    pool::LoosePool,
    repository::{database, read_pool_id, sql_error},
};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
};
use uuid::Uuid;

const READY: &[u8] = b"RAVEL-SHARED-POOL 1\n";
const BINDING: &str = "POOL_BINDING";

pub struct SharedPool {
    root: PathBuf,
    id: Uuid,
}

#[derive(Debug, Serialize)]
pub struct PoolMember {
    pub repository: Uuid,
    pub root: PathBuf,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    schema: u8,
    id: Uuid,
    path: PathBuf,
}

impl SharedPool {
    pub fn initialize(into: &Path) -> io::Result<Self> {
        fs::create_dir(into)?;
        let root = fs::canonicalize(into)?;
        let id = Uuid::new_v4();
        publish_new(&root.join("ID"), id.to_string().as_bytes())?;
        LoosePool::open(&root)?;
        let mut c = database(&root, true)?;
        c.pragma_update(None, "journal_mode", "WAL")
            .map_err(sql_error)?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        tx.execute_batch(
            "CREATE TABLE shared_pool(
            singleton INTEGER PRIMARY KEY CHECK(singleton=1), uid TEXT NOT NULL
         ) STRICT;
         CREATE TABLE members(
            repository TEXT PRIMARY KEY, root TEXT NOT NULL UNIQUE
         ) WITHOUT ROWID, STRICT;
         PRAGMA user_version=1;",
        )
        .map_err(sql_error)?;
        tx.execute("INSERT INTO shared_pool VALUES(1,?1)", [id.to_string()])
            .map_err(sql_error)?;
        tx.commit().map_err(sql_error)?;
        publish_new(&root.join("READY"), READY)?;
        #[cfg(unix)]
        File::open(nonempty_parent(into))?.sync_all()?;
        Ok(Self { root, id })
    }
    pub fn open(path: &Path) -> io::Result<Self> {
        let root = fs::canonicalize(path)?;
        let ready = root.join("READY");
        if !fs::symlink_metadata(&ready)?.is_file()
            || read_bounded(File::open(ready)?, READY.len() as u64)? != READY
        {
            return Err(invalid("not a ready Ravel shared pool"));
        }
        let id = read_pool_id(&root)?;
        LoosePool::open_existing(&root)?;
        let c = database(&root, false)?;
        let version: u32 = c
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(sql_error)?;
        if version != 1 {
            return Err(invalid("unsupported shared pool registry version"));
        }
        let recorded: String = c
            .query_row("SELECT uid FROM shared_pool WHERE singleton=1", [], |r| {
                r.get(0)
            })
            .map_err(sql_error)?;
        if recorded != id.to_string() {
            return Err(invalid("shared pool registry does not match its identity"));
        }
        Ok(Self { root, id })
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn id(&self) -> Uuid {
        self.id
    }
    pub fn members(&self) -> io::Result<Vec<PoolMember>> {
        let c = database(&self.root, false)?;
        let mut query = c
            .prepare("SELECT repository,root FROM members ORDER BY repository")
            .map_err(sql_error)?;
        query
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(sql_error)?
            .map(|row| {
                let (id, path) = row.map_err(sql_error)?;
                let repository = Uuid::parse_str(&id).map_err(io::Error::other)?;
                let root = PathBuf::from(path);
                if repository.is_nil() || repository.to_string() != id || !root.is_absolute() {
                    return Err(invalid("invalid shared pool member record"));
                }
                Ok(PoolMember { repository, root })
            })
            .collect()
    }

    pub(crate) fn objects(&self) -> io::Result<LoosePool> {
        LoosePool::open_existing(&self.root)
    }
    pub(crate) fn enroll(&self, repository: Uuid, root: &Path) -> io::Result<()> {
        let root = member_path(root)?;
        let mut c = database(&self.root, false)?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        tx.execute(
            "INSERT INTO members VALUES(?1,?2) ON CONFLICT(repository) DO NOTHING",
            params![repository.to_string(), root],
        )
        .map_err(sql_error)?;
        require_member(&tx, repository, root)?;
        tx.commit().map_err(sql_error)
    }
    pub(crate) fn require_member(&self, repository: Uuid, root: &Path) -> io::Result<()> {
        require_member(
            &database(&self.root, false)?,
            repository,
            member_path(root)?,
        )
    }

    pub(crate) fn write_binding(&self, metadata: &Path, owner: &Path) -> io::Result<()> {
        self.require_independent(owner)?;
        member_path(&self.root)?;
        member_path(owner)?;
        publish_new(
            &metadata.join(BINDING),
            &serde_json::to_vec(&Binding {
                schema: 1,
                id: self.id,
                path: self.root.clone(),
            })
            .map_err(io::Error::other)?,
        )
    }
    pub(crate) fn binding(metadata: &Path, owner: &Path) -> io::Result<Option<Self>> {
        let path = metadata.join(BINDING);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() => {}
            Ok(_) => return Err(invalid("shared pool binding is not an ordinary file")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        }
        let bytes = read_bounded(File::open(path)?, 8192)?;
        let binding: Binding = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
        if binding.schema != 1 || !binding.path.is_absolute() {
            return Err(invalid("invalid shared pool binding"));
        }
        let pool = Self::open(&binding.path)?;
        pool.require_independent(owner)?;
        if pool.id != binding.id || pool.root != binding.path {
            return Err(invalid("different pool occupies the stored shared binding"));
        }
        Ok(Some(pool))
    }
    pub(crate) fn require_independent(&self, owner: &Path) -> io::Result<()> {
        if self.root.starts_with(owner) || owner.starts_with(&self.root) {
            return Err(invalid(
                "shared pool and repository roots cannot contain each other",
            ));
        }
        Ok(())
    }
}
fn require_member(c: &rusqlite::Connection, repository: Uuid, root: &str) -> io::Result<()> {
    let stored: Option<String> = c
        .query_row(
            "SELECT root FROM members WHERE repository=?1",
            [repository.to_string()],
            |r| r.get(0),
        )
        .optional()
        .map_err(sql_error)?;
    if stored.as_deref() != Some(root) {
        return Err(invalid(
            "shared pool enrollment does not match this repository and path",
        ));
    }
    Ok(())
}
fn member_path(path: &Path) -> io::Result<&str> {
    path.to_str()
        .ok_or_else(|| invalid("shared pool bindings require a portable absolute local path"))
}
#[cfg(unix)]
fn nonempty_parent(into: &Path) -> &Path {
    into.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}
fn invalid(s: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, s)
}
