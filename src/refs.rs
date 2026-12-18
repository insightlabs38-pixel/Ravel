//! Mutable branch tips are SQLite state. Validate immutable closure before
//! taking a write transaction, then compare the expected tip inside that transaction.
use crate::{
    format::{Kind, MetadataObject, Mode},
    object::ObjectId,
    repository::{Repository, database, sql_error},
};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use std::{collections::HashSet, fmt, io, str::FromStr};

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

    /// Verify every reachable typed object before making a new root authoritative.
    pub fn verify_commit_closure(&self, commit: ObjectId) -> io::Result<()> {
        const MAX_OBJECTS: usize = 1_000_000;
        const MAX_TREE_DEPTH: u16 = 256;
        // Tree depth affects admission even when the same DAG subtree is
        // reached at different depths; remember the deepest check per tree.
        let mut trees = std::collections::HashMap::<ObjectId, u16>::new();
        let mut seen = HashSet::new();
        let mut pending = vec![(Kind::Commit, commit, 0)];
        let mut checked = 0;
        while let Some((kind, id, depth)) = pending.pop() {
            if kind == Kind::Tree {
                if depth > MAX_TREE_DEPTH {
                    return invalid("tree closure exceeds depth 256");
                }
                if trees.get(&id).is_some_and(|old| *old >= depth) {
                    continue;
                }
                trees.insert(id, depth);
            } else if !seen.insert((kind, id)) {
                continue;
            }
            checked += 1;
            if checked > MAX_OBJECTS {
                return invalid("closure verification exceeds the object work limit");
            }
            if kind == Kind::Blob {
                self.pool().verify_blob(id)?;
                continue;
            }
            match self.pool().get_metadata(id, kind)? {
                MetadataObject::Commit(commit) => {
                    if commit.parents.len() + pending.len() >= MAX_OBJECTS {
                        return invalid("closure verification pending queue exceeds its limit");
                    }
                    for parent in commit.parents {
                        pending.push((Kind::Commit, parent, 0));
                    }
                    pending.push((Kind::Tree, commit.root, 1));
                }
                MetadataObject::Tree(tree) => {
                    if tree.len() + pending.len() > MAX_OBJECTS {
                        return invalid("closure verification pending queue exceeds its limit");
                    }
                    for item in tree {
                        let child = if item.mode == Mode::Directory {
                            Kind::Tree
                        } else {
                            Kind::Blob
                        };
                        pending.push((child, item.child, depth + 1));
                    }
                }
                MetadataObject::Tag(_) => {
                    return invalid("branch closure contains an unexpected tag");
                }
            }
        }
        Ok(())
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
