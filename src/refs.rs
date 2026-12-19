//! Mutable branch tips are SQLite state. Validate immutable closure before
//! taking a write transaction, then compare the expected tip inside that transaction.
use crate::{
    format::Kind,
    object::ObjectId,
    repository::{Repository, database, sql_error},
};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use std::{fmt, io, str::FromStr};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BranchName(String);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InvalidBranchName;

impl fmt::Display for InvalidBranchName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("branch name requires nonempty, nonreserved ASCII ref components")
    }
}

impl std::error::Error for InvalidBranchName {}

impl FromStr for BranchName {
    type Err = InvalidBranchName;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        if name.len() > 255
            || !name.split('/').all(|part| {
                !part.is_empty()
                    && !part.starts_with('.')
                    && !part.ends_with('.')
                    && !part.ends_with(".lock")
                    && !part.contains("..")
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
            })
        {
            return Err(InvalidBranchName);
        }
        Ok(Self(name.to_owned()))
    }
}

impl BranchName {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RefUpdate {
    Applied,
    Unchanged,
    Stale { current: Option<ObjectId> },
}

#[derive(Debug)]
pub struct BranchRename {
    pub operation: uuid::Uuid,
    pub commit: ObjectId,
    pub active_renamed: bool,
    pub default_renamed: bool,
}

impl Repository {
    pub fn read_branch(&self, branch: &BranchName) -> io::Result<Option<ObjectId>> {
        let connection = database(&self.info().root.join(".ravel"), false)?;
        read_branch(&connection, branch)
    }

    pub fn branches(&self) -> io::Result<Vec<(BranchName, ObjectId)>> {
        let c = database(&self.info().root.join(".ravel"), false)?;
        let mut query = c
            .prepare("SELECT name,object_id FROM refs WHERE namespace='branch' ORDER BY name")
            .map_err(sql_error)?;
        let rows = query
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Vec<u8>>(1)?))
            })
            .map_err(sql_error)?;
        let mut out = Vec::new();
        for row in rows {
            let (name, raw) = row.map_err(sql_error)?;
            let name = name.parse().map_err(io::Error::other)?;
            let id = raw.try_into().map(ObjectId).map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid stored branch object ID",
                )
            })?;
            out.push((name, id));
            if out.len() > 100_000 {
                return invalid("branch listing exceeds the current output limit");
            }
        }
        Ok(out)
    }

    pub fn compare_and_set_branch(
        &self,
        branch: &BranchName,
        expected: Option<ObjectId>,
        proposed: ObjectId,
    ) -> io::Result<RefUpdate> {
        let mut connection = database(&self.info().root.join(".ravel"), false)?;
        let observed = read_branch(&connection, branch)?;
        if observed != expected {
            return Ok(RefUpdate::Stale { current: observed });
        }
        // The pool is immutable and this version has no destructive collector.
        // Do potentially large verification outside the SQLite writer lock.
        self.verify_commit_closure(proposed)?;
        let txn = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let current = read_branch(&txn, branch)?;
        if current != expected {
            return Ok(RefUpdate::Stale { current });
        }
        if current == Some(proposed) {
            return Ok(RefUpdate::Unchanged);
        }
        crate::journal::ensure_idle(&txn)?;
        install_branch(&txn, branch, proposed)?;
        crate::operations::record(
            &txn,
            uuid::Uuid::new_v4(),
            crate::operations::Event {
                kind: crate::operations::OperationKind::Branch,
                subject: branch.as_str(),
                from_branch: None,
                before: expected,
                after: proposed,
                related: None,
            },
        )?;
        txn.commit().map_err(sql_error)?;
        Ok(RefUpdate::Applied)
    }

    /// Change a branch name without moving its exact tip or touching working files.
    pub fn rename_branch(
        &self,
        from: &BranchName,
        to: &BranchName,
        expected: ObjectId,
    ) -> io::Result<BranchRename> {
        use crate::operations::{Event, OperationKind, record};
        use crate::workspace::{active_branch, ensure_workspace};
        if from == to {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "new branch name must differ",
            ));
        }
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        if read_branch(&db, from)? != Some(expected) {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "source branch no longer names the expected tip",
            ));
        }
        self.verify_commit_closure(expected)?;
        let _worktree = self.lock_worktree(true)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        crate::journal::ensure_idle(&tx)?;
        if read_branch(&tx, from)? != Some(expected) {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "source branch no longer names the expected tip",
            ));
        }
        let active = active_branch(&tx)?;
        let default: String = tx
            .query_row(
                "SELECT default_branch FROM repository WHERE singleton=1",
                [],
                |r| r.get(0),
            )
            .map_err(sql_error)?;
        if read_branch(&tx, to)?.is_some() || *to == active || to.as_str() == default {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "destination branch name already exists or is reserved by the workspace",
            ));
        }
        let active_renamed = *from == active;
        let default_renamed = from.as_str() == default;
        if active_renamed {
            ensure_workspace(&tx)?;
            tx.execute(
                "UPDATE workspace SET active_branch=?1 WHERE singleton=1",
                [to.as_str()],
            )
            .map_err(sql_error)?;
        }
        if default_renamed {
            tx.execute(
                "UPDATE repository SET default_branch=?1 WHERE singleton=1",
                [to.as_str()],
            )
            .map_err(sql_error)?;
        }
        if tx
            .execute(
                "UPDATE refs SET name=?1 WHERE namespace='branch' AND name=?2 AND object_id=?3",
                params![to.as_str(), from.as_str(), &expected.0[..]],
            )
            .map_err(sql_error)?
            != 1
        {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "source branch changed during rename",
            ));
        }
        let operation = uuid::Uuid::new_v4();
        record(
            &tx,
            operation,
            Event {
                kind: OperationKind::Branch,
                subject: to.as_str(),
                from_branch: Some(from.as_str()),
                before: Some(expected),
                after: expected,
                related: None,
            },
        )?;
        tx.commit().map_err(sql_error)?;
        Ok(BranchRename {
            operation,
            commit: expected,
            active_renamed,
            default_renamed,
        })
    }

    /// Preserve each exact input's full verification while sharing repeated
    /// reads from their common immutable ancestry within this operation.
    pub(crate) fn verify_commit_pair(&self, left: ObjectId, right: ObjectId) -> io::Result<()> {
        crate::verify::pair_with_fallback(left, right, |roots| {
            crate::verify::walk(self, roots, true)
        })
    }

    /// Verify every reachable typed object before making a new root authoritative.
    pub fn verify_commit_closure(&self, commit: ObjectId) -> io::Result<()> {
        crate::verify::walk(self, vec![(Kind::Commit, commit)], true).map(|_| ())
    }
}

pub(crate) fn install_branch(
    txn: &rusqlite::Transaction<'_>,
    branch: &BranchName,
    proposed: ObjectId,
) -> io::Result<()> {
    txn.execute(
        "INSERT INTO refs(namespace,name,object_id) VALUES('branch',?1,?2)
             ON CONFLICT(namespace,name) DO UPDATE SET object_id = excluded.object_id",
        params![branch.as_str(), &proposed.0[..]],
    )
    .map_err(sql_error)?;
    Ok(())
}

pub(crate) fn read_branch(
    connection: &rusqlite::Connection,
    branch: &BranchName,
) -> io::Result<Option<ObjectId>> {
    let raw = connection
        .query_row(
            "SELECT object_id FROM refs WHERE namespace='branch' AND name=?1",
            [branch.as_str()],
            |row| row.get::<_, Vec<u8>>(0),
        )
        .optional()
        .map_err(sql_error)?;
    raw.map(|value| {
        value.try_into().map(ObjectId).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid stored branch object ID",
            )
        })
    })
    .transpose()
}

fn invalid<T>(message: &'static str) -> io::Result<T> {
    Err(io::Error::new(io::ErrorKind::InvalidData, message))
}
