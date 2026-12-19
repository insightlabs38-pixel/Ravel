use crate::{
    format::Mode,
    object::ObjectId,
    path::RepoPath,
    refs::{BranchName, read_branch},
    repository::{Repository, database, sql_error},
    workspace::active_branch,
};
use cap_std::{ambient_authority, fs::Dir};
use rusqlite::{Connection, Transaction, TransactionBehavior, params};
use serde::Serialize;
use std::{
    collections::BTreeSet,
    fs::{self, Metadata},
    io,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StagedEntry {
    pub path: RepoPath,
    pub mode: Mode,
    pub id: ObjectId,
}

#[derive(Serialize)]
pub struct StagedReceipt {
    pub path: String,
    pub object: String,
}

impl From<&StagedEntry> for StagedReceipt {
    fn from(item: &StagedEntry) -> Self {
        Self {
            path: item.path.as_str().to_owned(),
            object: item.id.to_string(),
        }
    }
}

impl Repository {
    /// Capture only these paths. Failed captures do not update the index.
    /// Unreachable blobs from an abandoned batch are retained, not deleted speculatively.
    pub fn stage_files(&self, paths: Vec<RepoPath>) -> io::Result<Vec<StagedEntry>> {
        let _worktree = self.lock_worktree(false)?;
        let db = database(&self.info().root.join(".ravel"), false)?;
        crate::journal::ensure_idle(&db)?;
        let active = crate::workspace::active_branch(&db)?;
        drop(db);
        let entries = self.capture_paths(paths)?;
        if entries.is_empty() {
            return invalid("at least one explicit file is required");
        }
        let mut c = database(&self.info().root.join(".ravel"), false)?;
        let txn = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        if active_branch(&txn)? != active {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "workspace branch changed during staging",
            ));
        }
        crate::journal::ensure_idle(&txn)?;
        migrate(&txn)?;
        let mut changed = 0;
        for item in &entries {
            changed += txn
                .execute(
                    "INSERT INTO staged(path,mode,object_id) VALUES(?1,?2,?3)
                 ON CONFLICT(path) DO UPDATE SET mode=excluded.mode,object_id=excluded.object_id
                 WHERE staged.mode<>excluded.mode OR staged.object_id<>excluded.object_id",
                    params![item.path.as_str(), item.mode as u8, &item.id.0[..]],
                )
                .map_err(sql_error)?;
        }
        for item in &entries {
            changed += txn
                .execute(
                    "DELETE FROM staged_removals WHERE path=?1",
                    [item.path.as_str()],
                )
                .map_err(sql_error)?;
        }
        if changed != 0 {
            bump(&txn)?;
        }
        txn.commit().map_err(sql_error)?;
        Ok(entries)
    }

    pub(crate) fn capture_paths(&self, paths: Vec<RepoPath>) -> io::Result<Vec<StagedEntry>> {
        let mut entries = Vec::new();
        let root = Dir::open_ambient_dir(&self.info().root, ambient_authority())?;
        for path in paths.into_iter().collect::<BTreeSet<_>>() {
            checked_location(&self.info().root, &path)?;
            let file = root.open(path.to_native())?.into_std();
            let before = file.metadata()?;
            if !before.is_file() {
                return invalid("only ordinary files can be staged in this version");
            }
            let handle = same_file::Handle::from_file(file.try_clone()?)?;
            let id = self.pool().put_blob(&file, before.len())?;
            let after = file.metadata()?;
            let final_path = checked_location(&self.info().root, &path)?;
            if same_file::Handle::from_path(&final_path)? != handle
                || before.len() != after.len()
                || before.modified()? != after.modified()?
                || mode(&before) != mode(&after)
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{} changed while it was staged", path.as_str()),
                ));
            }
            entries.push(StagedEntry {
                path,
                mode: mode(&before),
                id,
            });
        }
        Ok(entries)
    }

    pub fn staged_entries(&self) -> io::Result<Vec<StagedEntry>> {
        let c = database(&self.info().root.join(".ravel"), false)?;
        snapshot(&c).map(|(_, rows)| rows)
    }
    /// Remove tracked entries from the next commit, never the working tree.
    pub fn stage_removals(
        &self,
        branch: &BranchName,
        paths: Vec<RepoPath>,
    ) -> io::Result<Vec<RepoPath>> {
        let paths: Vec<_> = paths
            .into_iter()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if paths.is_empty() {
            return invalid("at least one tracked path is required");
        }
        let mut c = database(&self.info().root.join(".ravel"), false)?;
        let read = c.transaction().map_err(sql_error)?;
        if active_branch(&read)? != *branch {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "workspace branch changed",
            ));
        }
        let base = read_branch(&read, branch)?;
        let epoch = existing_generation(&read)?;
        read.commit().map_err(sql_error)?;
        let files = self.tree_files(base)?;
        for path in &paths {
            if !files.contains_key(path) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("{} is not tracked by the current commit", path.as_str()),
                ));
            }
        }
        let txn = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        if active_branch(&txn)? != *branch
            || read_branch(&txn, branch)? != base
            || existing_generation(&txn)? != epoch
        {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "branch or staged index changed; inspect before retrying",
            ));
        }
        crate::journal::ensure_idle(&txn)?;
        migrate(&txn)?;
        let mut changed = 0;
        for path in &paths {
            changed += txn
                .execute("DELETE FROM staged WHERE path=?1", [path.as_str()])
                .map_err(sql_error)?;
            changed += txn
                .execute(
                    "INSERT OR IGNORE INTO staged_removals VALUES(?1)",
                    [path.as_str()],
                )
                .map_err(sql_error)?;
        }
        if changed != 0 {
            bump(&txn)?;
        }
        txn.commit().map_err(sql_error)?;
        Ok(paths)
    }

    /// Remove selected paths from the index without touching their files.
    pub fn unstage(&self, paths: Vec<RepoPath>) -> io::Result<usize> {
        if paths.is_empty() {
            return invalid("at least one explicit path is required");
        }
        let mut c = database(&self.info().root.join(".ravel"), false)?;
        let txn = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        crate::journal::ensure_idle(&txn)?;
        migrate(&txn)?;
        let mut changed = 0;
        for path in paths {
            changed += txn
                .execute("DELETE FROM staged WHERE path=?1", [path.as_str()])
                .map_err(sql_error)?;
            changed += txn
                .execute("DELETE FROM staged_removals WHERE path=?1", [path.as_str()])
                .map_err(sql_error)?;
        }
        if changed != 0 {
            bump(&txn)?;
        }
        txn.commit().map_err(sql_error)?;
        Ok(changed)
    }
}

pub(crate) fn migrate(txn: &Transaction<'_>) -> io::Result<()> {
    let schema = version(txn)?;
    match schema {
        1 => txn.execute_batch(
            "CREATE TABLE staged (
                path TEXT PRIMARY KEY, mode INTEGER NOT NULL CHECK(mode IN (1,2)),
                object_id BLOB NOT NULL CHECK(length(object_id)=32)
            ) WITHOUT ROWID, STRICT;
            CREATE TABLE index_clock(singleton INTEGER PRIMARY KEY CHECK(singleton=1), generation INTEGER NOT NULL) STRICT;
            INSERT INTO index_clock VALUES(1,0);",
        ).map_err(sql_error)?,
        2..=crate::repository::MAX_REPOSITORY_SCHEMA => (),
        _ => return invalid("unknown index schema"),
    }
    if schema < 3 {
        txn.execute_batch(
            "CREATE TABLE staged_removals(path TEXT PRIMARY KEY) WITHOUT ROWID, STRICT;
             PRAGMA user_version=3;",
        )
        .map_err(sql_error)?;
    }
    Ok(())
}

pub(crate) fn existing_generation(c: &Connection) -> io::Result<i64> {
    match version(c)? {
        1 => Ok(0),
        2..=crate::repository::MAX_REPOSITORY_SCHEMA => generation(c),
        _ => invalid("unknown index schema"),
    }
}

pub(crate) fn removals(c: &Connection) -> io::Result<Vec<RepoPath>> {
    match version(c)? {
        1 | 2 => return Ok(Vec::new()),
        3..=crate::repository::MAX_REPOSITORY_SCHEMA => (),
        _ => return invalid("unknown index schema"),
    }
    let mut query = c
        .prepare("SELECT path FROM staged_removals ORDER BY path")
        .map_err(sql_error)?;
    let rows = query
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(sql_error)?;
    rows.map(|row| row.map_err(sql_error)?.parse().map_err(io::Error::other))
        .collect()
}

fn version(c: &Connection) -> io::Result<u32> {
    c.query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(sql_error)
}

pub(crate) fn generation(c: &Connection) -> io::Result<i64> {
    c.query_row(
        "SELECT generation FROM index_clock WHERE singleton=1",
        [],
        |r| r.get(0),
    )
    .map_err(sql_error)
}

pub(crate) fn bump(txn: &Transaction<'_>) -> io::Result<()> {
    txn.execute(
        "UPDATE index_clock SET generation=generation+1 WHERE singleton=1",
        [],
    )
    .map_err(sql_error)?;
    Ok(())
}

pub(crate) fn snapshot(c: &Connection) -> io::Result<(i64, Vec<StagedEntry>)> {
    match version(c)? {
        1 => return Ok((0, Vec::new())),
        2..=crate::repository::MAX_REPOSITORY_SCHEMA => (),
        _ => return invalid("unknown index schema"),
    }
    let clock = generation(c)?;
    let mut statement = c
        .prepare("SELECT path,mode,object_id FROM staged ORDER BY path")
        .map_err(sql_error)?;
    let mut entries = Vec::new();
    append_staged(&mut statement, [], &mut entries)?;
    Ok((clock, entries))
}

fn append_staged(
    statement: &mut rusqlite::Statement<'_>,
    parameters: impl rusqlite::Params,
    entries: &mut Vec<StagedEntry>,
) -> io::Result<()> {
    let rows = statement
        .query_map(parameters, |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, u8>(1)?,
                row.get::<_, Vec<u8>>(2)?,
            ))
        })
        .map_err(sql_error)?;
    for row in rows {
        let (path, stored_mode, raw) = row.map_err(sql_error)?;
        entries.push(StagedEntry {
            path: path.parse().map_err(io::Error::other)?,
            mode: Mode::try_from(stored_mode).map_err(io::Error::other)?,
            id: ObjectId(raw.try_into().map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "invalid index object ID")
            })?),
        });
    }
    Ok(())
}

/// The exact path and the contiguous BINARY range "path/" through "path0".
/// '/' and '0' are adjacent in ASCII. Bind values rather than interpreting
/// wildcard characters in the portable path as SQL patterns.
pub(crate) fn snapshot_under<'a>(
    c: &Connection,
    scopes: impl IntoIterator<Item = &'a RepoPath>,
) -> io::Result<(Vec<StagedEntry>, Vec<RepoPath>)> {
    let schema = version(c)?;
    match schema {
        1 => return Ok((Vec::new(), Vec::new())),
        2..=crate::repository::MAX_REPOSITORY_SCHEMA => (),
        _ => return invalid("unknown index schema"),
    }
    let mut staged = c
        .prepare(
            "SELECT path,mode,object_id FROM staged
         WHERE path=?1 OR (path>=?2 AND path<?3) ORDER BY path",
        )
        .map_err(sql_error)?;
    let mut removed = if schema >= 3 {
        Some(
            c.prepare(
                "SELECT path FROM staged_removals
             WHERE path=?1 OR (path>=?2 AND path<?3) ORDER BY path",
            )
            .map_err(sql_error)?,
        )
    } else {
        None
    };
    let mut staged_entries = Vec::new();
    let mut removed_entries = Vec::new();
    for scope in scopes {
        let prefix = scope.as_str();
        let lower = format!("{prefix}/");
        let upper = format!("{prefix}0");
        append_staged(
            &mut staged,
            params![prefix, &lower, &upper],
            &mut staged_entries,
        )?;
        if let Some(query) = &mut removed {
            let rows = query
                .query_map(params![prefix, &lower, &upper], |r| r.get::<_, String>(0))
                .map_err(sql_error)?;
            for row in rows {
                removed_entries.push(row.map_err(sql_error)?.parse().map_err(io::Error::other)?);
            }
        }
    }
    Ok((staged_entries, removed_entries))
}

fn checked_location(root: &Path, path: &RepoPath) -> io::Result<PathBuf> {
    let mut cur = root.to_owned();
    for part in path.as_str().split('/') {
        cur.push(part);
        if fs::symlink_metadata(&cur)?.file_type().is_symlink() {
            return invalid("staging a symlink or traversing one is not supported");
        }
    }
    let resolved = fs::canonicalize(cur)?;
    if !resolved.starts_with(root) {
        return invalid("working path is outside the repository");
    }
    Ok(resolved)
}

#[cfg(unix)]
pub(crate) fn mode(meta: &Metadata) -> Mode {
    use std::os::unix::fs::PermissionsExt;
    if meta.permissions().mode() & 0o111 != 0 {
        Mode::Executable
    } else {
        Mode::File
    }
}

#[cfg(not(unix))]
pub(crate) fn mode(_: &Metadata) -> Mode {
    Mode::File
}

fn invalid<T>(why: &'static str) -> io::Result<T> {
    Err(io::Error::new(io::ErrorKind::InvalidData, why))
}
