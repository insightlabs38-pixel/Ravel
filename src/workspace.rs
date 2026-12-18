//! Workspace state is independent of the repository's default branch.
use crate::{
    format::{Kind, MetadataObject},
    index,
    object::ObjectId,
    refs::{BranchName, read_branch},
    repository::{Repository, database, sql_error},
};
use rusqlite::{Connection, TransactionBehavior};
use std::io;

pub(crate) fn active_branch(c: &Connection) -> io::Result<BranchName> {
    match schema(c)? {
        1..=3 => "main".parse().map_err(io::Error::other),
        4 => {
            let name: String = c
                .query_row(
                    "SELECT active_branch FROM workspace WHERE singleton=1",
                    [],
                    |r| r.get(0),
                )
                .map_err(sql_error)?;
            name.parse().map_err(io::Error::other)
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unknown workspace schema",
        )),
    }
}
fn schema(c: &Connection) -> io::Result<u32> {
    c.query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(sql_error)
}

impl Repository {
    pub fn current_branch(&self) -> io::Result<BranchName> {
        active_branch(&database(&self.info().root.join(".ravel"), false)?)
    }

    /// Describe the committed paths that differ. Neither index nor
    /// filesystem is changed; this is not yet a worktree cleanliness check.
    pub fn plan_switch(
        &self,
        dest: &BranchName,
    ) -> io::Result<Vec<(crate::path::RepoPath, crate::transition::Transition)>> {
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let snapshot = db.transaction().map_err(sql_error)?;
        let from = active_branch(&snapshot)?;
        let old = read_branch(&snapshot, &from)?;
        let new = read_branch(&snapshot, dest)?.ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "target branch has no commit")
        })?;
        snapshot.commit().map_err(sql_error)?;
        crate::transition::between(&self.tree_files(old)?, &self.tree_files(Some(new))?)
    }

    /// Until divergent checkout is journaled, only identical-tree switching
    /// is allowed. No workspace file is rewritten, even if it has local edits.
    pub fn switch_identical(&self, dest: &BranchName) -> io::Result<bool> {
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let read = db.transaction().map_err(sql_error)?;
        let origin = active_branch(&read)?;
        if origin == *dest {
            return Ok(false);
        }
        let old = read_branch(&read, &origin)?;
        let new = read_branch(&read, dest)?.ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "target branch has no commit")
        })?;
        let (clock, staged) = index::snapshot(&read)?;
        if !staged.is_empty() || !index::removals(&read)?.is_empty() {
            return Err(conflict(
                "unstage or commit pending changes before switching",
            ));
        }
        read.commit().map_err(sql_error)?;
        if old.map(|id| tree_id(self, id)).transpose()? != Some(tree_id(self, new)?) {
            return Err(conflict(
                "branch trees differ; divergent checkout is not implemented",
            ));
        }
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        if active_branch(&tx)? != origin
            || read_branch(&tx, &origin)? != old
            || read_branch(&tx, dest)? != Some(new)
            || index::existing_generation(&tx)? != clock
        {
            return Err(conflict(
                "workspace, branch tips, or index changed before switching",
            ));
        }
        index::migrate(&tx)?;
        if schema(&tx)? < 4 {
            tx.execute_batch(
                "CREATE TABLE workspace(singleton INTEGER PRIMARY KEY CHECK(singleton=1),active_branch TEXT NOT NULL) STRICT;
                 INSERT INTO workspace VALUES(1,'main');
                 CREATE TABLE workspace_switches(
                     sequence INTEGER PRIMARY KEY, source TEXT NOT NULL, destination TEXT NOT NULL,
                     tip BLOB NOT NULL CHECK(length(tip)=32)
                 ) STRICT;
                 PRAGMA user_version=4;",
            ).map_err(sql_error)?;
        }
        tx.execute(
            "UPDATE workspace SET active_branch=?1 WHERE singleton=1",
            [dest.as_str()],
        )
        .map_err(sql_error)?;
        tx.execute(
            "INSERT INTO workspace_switches(source,destination,tip) VALUES(?1,?2,?3)",
            rusqlite::params![origin.as_str(), dest.as_str(), &new.0[..]],
        )
        .map_err(sql_error)?;
        tx.commit().map_err(sql_error)?;
        Ok(true)
    }
}
fn tree_id(repo: &Repository, id: ObjectId) -> io::Result<ObjectId> {
    match repo.pool().get_metadata(id, Kind::Commit)? {
        MetadataObject::Commit(commit) => Ok(commit.root),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "branch tip is not a Commit",
        )),
    }
}
fn conflict(why: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::WouldBlock, why)
}
