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
pub struct BranchPage {
    pub current: BranchName,
    pub current_tip: Option<ObjectId>,
    pub branches: Vec<(BranchName, ObjectId)>,
    pub next_after: Option<BranchName>,
}

#[derive(Debug)]
pub struct BranchRename {
    pub operation: uuid::Uuid,
    pub commit: ObjectId,
    pub active_renamed: bool,
    pub default_renamed: bool,
}

fn read_branch_rows(
    c: &rusqlite::Connection,
    after: Option<&BranchName>,
    max_rows: usize,
) -> io::Result<Vec<(BranchName, ObjectId)>> {
    let sql = if after.is_some() {
        "SELECT name,object_id FROM refs WHERE namespace='branch' AND name>?1 ORDER BY name LIMIT ?2"
    } else {
        "SELECT name,object_id FROM refs WHERE namespace='branch' ORDER BY name LIMIT ?1"
    };
    let mut query = c.prepare(sql).map_err(sql_error)?;
    let mut rows = if let Some(after) = after {
        query.query(params![after.as_str(), max_rows])
    } else {
        query.query(params![max_rows])
    }
    .map_err(sql_error)?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().map_err(sql_error)? {
        let name: String = row.get(0).map_err(sql_error)?;
        let raw: Vec<u8> = row.get(1).map_err(sql_error)?;
        let name = name.parse().map_err(io::Error::other)?;
        let id = raw.try_into().map(ObjectId).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid stored branch object ID",
            )
        })?;
        out.push((name, id));
    }
    Ok(out)
}

impl Repository {
    pub fn read_branch(&self, branch: &BranchName) -> io::Result<Option<ObjectId>> {
        let connection = database(&self.info().root.join(".ravel"), false)?;
        read_branch(&connection, branch)
    }

    pub fn branches(&self) -> io::Result<Vec<(BranchName, ObjectId)>> {
        const MAX_BRANCHES: usize = 100_000;
        // Keep the established full listing limit. The SQL admission is
        // a row budget, not a repository-size ceiling.
        let cap = MAX_BRANCHES;
        let c = database(&self.info().root.join(".ravel"), false)?;
        let out = read_branch_rows(&c, None, cap + 1)?;
        if out.len() > cap {
            return invalid("branch listing exceeds the current output limit; use branch --limit");
        }
        Ok(out)
    }

    /// Observe a bounded live branch page and active branch in one
    /// catalog read. The lexical cursor is not a frozen ref-set identity.
    pub fn branch_page(&self, after: Option<&BranchName>, limit: u16) -> io::Result<BranchPage> {
        if !(1..=1000).contains(&limit) {
            return invalid("branch page limit must be between 1 and 1000");
        }
        let mut c = database(&self.info().root.join(".ravel"), false)?;
        let tx = c.transaction().map_err(sql_error)?;
        let current = crate::workspace::active_branch(&tx)?;
        let current_tip = read_branch(&tx, &current)?;
        let cap = usize::from(limit);
        let mut branches = read_branch_rows(&tx, after, cap + 1)?;
        let next_after = if branches.len() > cap {
            branches.pop();
            branches.last().map(|(name, _)| name.clone())
        } else {
            None
        };
        tx.commit().map_err(sql_error)?;
        Ok(BranchPage {
            current,
            current_tip,
            branches,
            next_after,
        })
    }

    pub fn compare_and_set_branch(
        &self,
        branch: &BranchName,
        expected: Option<ObjectId>,
        proposed: ObjectId,
    ) -> io::Result<RefUpdate> {
        self.compare_and_set_branch_with_object_budget(branch, expected, proposed, None)
    }

    /// Change a branch with the same complete proof and an operator graph budget.
    pub fn compare_and_set_branch_with_object_budget(
        &self,
        branch: &BranchName,
        expected: Option<ObjectId>,
        proposed: ObjectId,
        object_budget: Option<usize>,
    ) -> io::Result<RefUpdate> {
        self.compare_and_set_branch_checked(branch, expected, proposed, None, false, object_budget)
    }

    /// Compare same-operation source inventory while independently deep
    /// verifying every destination object in a fresh initial publication.
    /// Inventory is not proof of any destination bytes or an authority token.
    pub(crate) fn publish_exact_initial_inventory(
        &self,
        branch: &BranchName,
        proposed: ObjectId,
        inventory: &std::collections::BTreeMap<ObjectId, Kind>,
    ) -> io::Result<RefUpdate> {
        self.compare_and_set_branch_checked(branch, None, proposed, Some(inventory), false, None)
    }

    /// Publish a freshly fetched ref, without switching a worktree or admitting
    /// a name that became active before the write transaction.
    pub(crate) fn publish_tracking_branch(
        &self,
        branch: &BranchName,
        proposed: ObjectId,
    ) -> io::Result<RefUpdate> {
        self.compare_and_set_branch_checked(branch, None, proposed, None, true, None)
    }

    /// Advance a native inactive branch without invoking worktree/index updates.
    pub(crate) fn advance_inactive_branch(
        &self,
        branch: &BranchName,
        expected: ObjectId,
        proposed: ObjectId,
    ) -> io::Result<RefUpdate> {
        self.advance_inactive_branch_with_object_budget(branch, expected, proposed, None)
    }

    pub(crate) fn advance_inactive_branch_with_object_budget(
        &self,
        branch: &BranchName,
        expected: ObjectId,
        proposed: ObjectId,
        object_budget: Option<usize>,
    ) -> io::Result<RefUpdate> {
        self.compare_and_set_branch_checked(
            branch,
            Some(expected),
            proposed,
            None,
            true,
            object_budget,
        )
    }

    fn compare_and_set_branch_checked(
        &self,
        branch: &BranchName,
        expected: Option<ObjectId>,
        proposed: ObjectId,
        inventory: Option<&std::collections::BTreeMap<ObjectId, Kind>>,
        require_inactive: bool,
        object_budget: Option<usize>,
    ) -> io::Result<RefUpdate> {
        let metadata = self.info().root.join(".ravel");
        #[cfg(not(windows))]
        let mut connection = database(&metadata, false)?;
        #[cfg(not(windows))]
        let observed = read_branch(&connection, branch)?;
        #[cfg(windows)]
        let observed = {
            let _writer = crate::repository::lock_metadata_writer(&metadata)?;
            let connection = database(&metadata, false)?;
            read_branch(&connection, branch)?
        };
        if observed != expected {
            return Ok(RefUpdate::Stale { current: observed });
        }
        // The pool is immutable and this version has no destructive collector.
        // Do potentially large verification outside the SQLite writer lock.
        if let Some(inventory) = inventory {
            let mut matched = 0;
            crate::verify::walk_with(self, vec![(Kind::Commit, proposed)], true, |kind, id| {
                if inventory.get(&id) != Some(&kind) {
                    return invalid(
                        "initial ref inventory differs from the exact destination closure",
                    );
                }
                matched += 1;
                Ok(())
            })?;
            if matched != inventory.len() {
                return invalid(
                    "initial ref inventory does not match the complete destination closure",
                );
            }
        } else {
            self.verify_commit_closure_with_object_budget(proposed, object_budget)?;
        }
        // The verification above may be expensive. Only admit the final
        // short SQL transaction together with other cooperating writers, and
        // recheck the exact branch under the original compare-and-set guard.
        #[cfg(windows)]
        let _writer = crate::repository::lock_metadata_writer(&metadata)?;
        #[cfg(windows)]
        let mut connection = database(&metadata, false)?;
        let txn = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        if require_inactive && crate::workspace::active_branch(&txn)? == *branch {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "destination became the active branch before inactive ref publication",
            ));
        }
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
        self.verify_commit_closure_with_object_budget(commit, None)
    }

    pub(crate) fn verify_commit_closure_with_object_budget(
        &self,
        commit: ObjectId,
        object_budget: Option<usize>,
    ) -> io::Result<()> {
        let budget = crate::verify::graph_budget(object_budget)?;
        crate::verify::walk_with_object_budget(self, vec![(Kind::Commit, commit)], budget, true)
            .map(|_| ())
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

#[cfg(test)]
mod exact_initial_inventory_tests {
    use super::*;
    use crate::format::{Commit, Identity, MetadataObject, Mode, TreeEntry};
    use std::collections::BTreeMap;

    #[test]
    fn exact_initial_inventory_requires_complete_typed_closure_and_records_one_ref() {
        let root = tempfile::tempdir().unwrap();
        let repo = Repository::initialize(root.path()).unwrap();
        let pool = repo.pool();
        let bytes = b"verified fixture";
        let blob = pool.put_blob(bytes.as_slice(), bytes.len() as u64).unwrap();
        let tree = pool
            .put_metadata(&MetadataObject::Tree(vec![TreeEntry {
                name: b"file".to_vec(),
                mode: Mode::File,
                child: blob,
            }]))
            .unwrap();
        let identity = Identity {
            name: b"Fixture".to_vec(),
            email: b"fixture@example.test".to_vec(),
            seconds: 101,
            offset_minutes: 0,
        };
        let tip = pool
            .put_metadata(&MetadataObject::Commit(Commit {
                git_witness: None,
                root: tree,
                parents: Vec::new(),
                author: identity.clone(),
                committer: identity,
                message: b"exact initial fixture".to_vec(),
            }))
            .unwrap();
        let main = "main".parse().unwrap();
        assert_eq!(
            repo.publish_tracking_branch(&main, tip).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(repo.read_branch(&main).unwrap(), None);
        let tracking = "tracking".parse().unwrap();
        assert_eq!(
            repo.publish_tracking_branch(&tracking, tip).unwrap(),
            RefUpdate::Applied
        );
        assert_eq!(repo.current_branch().unwrap(), main);
        assert_eq!(repo.read_branch(&tracking).unwrap(), Some(tip));
        let exact = BTreeMap::from([(tip, Kind::Commit), (tree, Kind::Tree), (blob, Kind::Blob)]);
        let extra = BTreeMap::from([
            (tip, Kind::Commit),
            (tree, Kind::Tree),
            (blob, Kind::Blob),
            (ObjectId([91; 32]), Kind::Tree),
        ]);
        let missing = BTreeMap::from([(tip, Kind::Commit), (tree, Kind::Tree)]);
        let wrong_kind =
            BTreeMap::from([(tip, Kind::Commit), (tree, Kind::Blob), (blob, Kind::Blob)]);
        for wrong in [extra, missing, wrong_kind] {
            assert!(
                repo.publish_exact_initial_inventory(&main, tip, &wrong)
                    .is_err()
            );
            assert_eq!(repo.read_branch(&main).unwrap(), None);
        }
        assert_eq!(
            repo.publish_exact_initial_inventory(&main, tip, &exact)
                .unwrap(),
            RefUpdate::Applied
        );
        assert_eq!(repo.read_branch(&main).unwrap(), Some(tip));
        assert_eq!(
            repo.publish_exact_initial_inventory(&main, tip, &exact)
                .unwrap(),
            RefUpdate::Stale { current: Some(tip) },
        );
    }
}
