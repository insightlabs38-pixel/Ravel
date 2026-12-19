//! Durable conflict choices. These rows do not grant permission to write
//! working files: they must be converted atomically to a verified file intent.
use crate::{
    format::Mode,
    index,
    merge::{Conflict, ConflictKind, MergePlan},
    object::ObjectId,
    path::RepoPath,
    refs::{BranchName, read_branch},
    repository::{Repository, database, sql_error},
    workspace::{active_branch, schema},
};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use std::io;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum Choice {
    Ours = 1,
    Theirs = 2,
    Base = 3,
}

#[derive(Debug)]
pub struct ConflictChoice {
    pub conflict: Conflict,
    pub choice: Option<Choice>,
    pub custom: Option<(Mode, ObjectId)>,
}

#[derive(Debug)]
pub struct MergeDraft {
    pub operation: Uuid,
    pub branch: BranchName,
    pub base: ObjectId,
    pub ours: ObjectId,
    pub theirs: ObjectId,
    pub conflicts: Vec<ConflictChoice>,
}

impl Repository {
    pub(crate) fn record_merge_draft(&self, plan: &MergePlan) -> io::Result<MergeDraft> {
        let _lock = self.lock_worktree(true)?;
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        crate::journal::ensure_idle(&tx)?;
        if plan.conflicts.is_empty() || plan.conflicts.len() > 1_000_000 {
            return Err(invalid("invalid number of merge conflicts"));
        }
        if active_branch(&tx)? != plan.branch || read_branch(&tx, &plan.branch)? != plan.ours {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "active branch changed before conflict receipt",
            ));
        }
        let (clock, adds) = index::snapshot(&tx)?;
        if !adds.is_empty() || !index::removals(&tx)?.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "commit or unstage changes before merging",
            ));
        }
        crate::journal::ensure_merge_schema(&tx)?;
        let operation = Uuid::new_v4();
        let ours = plan
            .ours
            .ok_or_else(|| invalid("merge draft requires an active commit"))?;
        let base = plan
            .base
            .ok_or_else(|| invalid("merge draft requires a shared base"))?;
        tx.execute(
            "INSERT INTO merge_draft VALUES(1,?1,?2,?3,?4,?5,?6,?7)",
            params![
                operation.to_string(),
                plan.branch.as_str(),
                &base.0[..],
                &ours.0[..],
                &plan.theirs.0[..],
                clock,
                plan.conflicts.len()
            ],
        )
        .map_err(sql_error)?;
        {
            let mut insert = tx
                .prepare("INSERT INTO merge_choices VALUES(?1,?2,?3,?4,?5,?6,NULL)")
                .map_err(sql_error)?;
            for c in &plan.conflicts {
                insert
                    .execute(params![
                        operation.to_string(),
                        c.path.as_str(),
                        c.kind as u8,
                        encode_node(c.base),
                        encode_node(c.ours),
                        encode_node(c.theirs)
                    ])
                    .map_err(sql_error)?;
            }
        }
        tx.commit().map_err(sql_error)?;
        Ok(MergeDraft {
            operation,
            branch: plan.branch.clone(),
            base,
            ours,
            theirs: plan.theirs,
            conflicts: plan
                .conflicts
                .iter()
                .cloned()
                .map(|conflict| ConflictChoice {
                    conflict,
                    choice: None,
                    custom: None,
                })
                .collect(),
        })
    }

    pub fn pending_merge(&self) -> io::Result<Option<MergeDraft>> {
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let tx = db.transaction().map_err(sql_error)?;
        if schema(&tx)? < 9 {
            return Ok(None);
        }
        let header=tx.query_row(
            "SELECT operation,branch,base,ours,theirs,path_count FROM merge_draft WHERE singleton=1",
            [], |r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,Vec<u8>>(2)?,r.get::<_,Vec<u8>>(3)?,
                r.get::<_,Vec<u8>>(4)?,r.get::<_,usize>(5)?)),
        ).optional().map_err(sql_error)?;
        let Some((operation, branch, base, ours, theirs, count)) = header else {
            return Ok(None);
        };
        let sql = if schema(&tx)? >= 14 {
            "SELECT c.path,c.kind,c.base,c.ours,c.theirs,c.choice,f.node FROM merge_choices c
             LEFT JOIN merge_file_resolutions f ON f.operation=c.operation AND f.path=c.path
             WHERE c.operation=?1 ORDER BY c.path"
        } else {
            "SELECT path,kind,base,ours,theirs,choice,NULL FROM merge_choices WHERE operation=?1 ORDER BY path"
        };
        let mut query = tx.prepare(sql).map_err(sql_error)?;
        let mut rows = query.query([&operation]).map_err(sql_error)?;
        let mut conflicts = Vec::new();
        while let Some(row) = rows.next().map_err(sql_error)? {
            if conflicts.len() >= count || conflicts.len() >= 1_000_000 {
                return Err(invalid("merge draft conflict count mismatch"));
            }
            let path = row
                .get::<_, String>(0)
                .map_err(sql_error)?
                .parse()
                .map_err(io::Error::other)?;
            let kind = match row.get::<_, u8>(1).map_err(sql_error)? {
                1 => ConflictKind::BothAdded,
                2 => ConflictKind::DeleteModify,
                3 => ConflictKind::FileType,
                4 => ConflictKind::OverlappingContent,
                _ => return Err(invalid("unknown merge conflict kind")),
            };
            let conflict = Conflict {
                path,
                kind,
                base: decode_node(row.get(2).map_err(sql_error)?)?,
                ours: decode_node(row.get(3).map_err(sql_error)?)?,
                theirs: decode_node(row.get(4).map_err(sql_error)?)?,
            };
            let choice = match row.get::<_, Option<u8>>(5).map_err(sql_error)? {
                None => None,
                Some(1) => Some(Choice::Ours),
                Some(2) => Some(Choice::Theirs),
                Some(3) => Some(Choice::Base),
                _ => return Err(invalid("unknown recorded merge resolution")),
            };
            let custom = decode_node(row.get(6).map_err(sql_error)?)?;
            if custom.is_some()
                && (choice.is_some()
                    || !custom
                        .is_some_and(|(mode, _)| matches!(mode, Mode::File | Mode::Executable)))
            {
                return Err(invalid("invalid custom merge resolution"));
            }
            conflicts.push(ConflictChoice {
                conflict,
                choice,
                custom,
            });
        }
        if count == 0 || count != conflicts.len() {
            return Err(invalid("merge draft conflict count mismatch"));
        }
        Ok(Some(MergeDraft {
            operation: Uuid::parse_str(&operation).map_err(io::Error::other)?,
            branch: branch.parse().map_err(io::Error::other)?,
            base: decode_id(base)?,
            ours: decode_id(ours)?,
            theirs: decode_id(theirs)?,
            conflicts,
        }))
    }

    pub fn choose_merge_resolution(
        &self,
        operation: Uuid,
        path: &RepoPath,
        choice: Choice,
    ) -> io::Result<()> {
        let _lock = self.lock_worktree(true)?;
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        if schema(&tx)? < 9
            || tx
                .execute(
                    "UPDATE merge_choices SET choice=?1 WHERE operation=?2 AND path=?3",
                    params![choice as u8, operation.to_string(), path.as_str()],
                )
                .map_err(sql_error)?
                != 1
        {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "path is not in the specified unresolved merge",
            ));
        }
        if schema(&tx)? >= 14 {
            tx.execute(
                "DELETE FROM merge_file_resolutions WHERE operation=?1 AND path=?2",
                params![operation.to_string(), path.as_str()],
            )
            .map_err(sql_error)?;
        }
        tx.commit().map_err(sql_error)
    }

    /// Record exact bytes for a regular-file conflict, without writing the worktree.
    pub fn choose_merge_file(
        &self,
        operation: Uuid,
        path: &RepoPath,
        data: &[u8],
        executable: bool,
    ) -> io::Result<ObjectId> {
        if data.len() > 8 << 20 {
            return Err(invalid("custom merge resolution exceeds 8 MiB"));
        }
        let _lock = self.lock_worktree(true)?;
        let draft = self
            .pending_merge()?
            .filter(|d| d.operation == operation)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no matching merge draft"))?;
        let entry = draft
            .conflicts
            .iter()
            .find(|c| c.conflict.path == *path)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "path is not in the specified unresolved merge",
                )
            })?;
        if entry.conflict.kind == ConflictKind::FileType
            || [
                entry.conflict.base,
                entry.conflict.ours,
                entry.conflict.theirs,
            ]
            .into_iter()
            .flatten()
            .any(|(mode, _)| !matches!(mode, Mode::File | Mode::Executable))
        {
            return Err(invalid(
                "custom resolution is limited to regular-file conflicts",
            ));
        }
        let mode = if executable {
            Mode::Executable
        } else {
            Mode::File
        };
        let blob = self.pool().put_blob(data, data.len() as u64)?;
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        ensure_file_schema(&tx)?;
        if active_branch(&tx)? != draft.branch
            || read_branch(&tx, &draft.branch)? != Some(draft.ours)
        {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "the active tip changed since the merge draft",
            ));
        }
        if tx
            .execute(
                "UPDATE merge_choices SET choice=NULL WHERE operation=?1 AND path=?2",
                params![operation.to_string(), path.as_str()],
            )
            .map_err(sql_error)?
            != 1
        {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "merge conflict disappeared",
            ));
        }
        let node = encode_node(Some((mode, blob))).expect("custom node is present");
        tx.execute("INSERT INTO merge_file_resolutions VALUES(?1,?2,?3) ON CONFLICT(operation,path) DO UPDATE SET node=excluded.node",
            params![operation.to_string(), path.as_str(), &node[..]]).map_err(sql_error)?;
        tx.commit().map_err(sql_error)?;
        Ok(blob)
    }

    pub fn abort_merge_draft(&self, operation: Uuid) -> io::Result<bool> {
        let _lock = self.lock_worktree(true)?;
        let db = database(&self.info().root.join(".ravel"), false)?;
        Ok(schema(&db)? >= 9
            && db
                .execute(
                    "DELETE FROM merge_draft WHERE operation=?1",
                    [operation.to_string()],
                )
                .map_err(sql_error)?
                == 1)
    }
}

pub(crate) fn ensure_file_schema(tx: &rusqlite::Transaction<'_>) -> io::Result<()> {
    crate::replay::ensure_schema(tx)?;
    if schema(tx)? < 14 {
        tx.execute_batch(
            "CREATE TABLE merge_file_resolutions(
                operation TEXT NOT NULL,
                path TEXT NOT NULL,
                node BLOB NOT NULL CHECK(length(node)=33),
                PRIMARY KEY(operation,path),
                FOREIGN KEY(operation,path) REFERENCES merge_choices(operation,path) ON DELETE CASCADE
             ) WITHOUT ROWID, STRICT;
             PRAGMA user_version=14;"
        ).map_err(sql_error)?;
    }
    Ok(())
}

fn encode_node(node: Option<(Mode, ObjectId)>) -> Option<[u8; 33]> {
    node.map(|(mode, id)| {
        let mut encoded = [0; 33];
        encoded[0] = mode as u8;
        encoded[1..].copy_from_slice(&id.0);
        encoded
    })
}

fn decode_node(raw: Option<Vec<u8>>) -> io::Result<Option<(Mode, ObjectId)>> {
    raw.map(|bytes| {
        let (&mode, id) = bytes
            .split_first()
            .ok_or_else(|| invalid("invalid merge file mode"))?;
        let mode = Mode::try_from(mode).map_err(io::Error::other)?;
        if mode == Mode::Directory {
            return Err(invalid("unexpected directory in merge choice"));
        }
        Ok((mode, decode_id(id.to_vec())?))
    })
    .transpose()
}

fn decode_id(raw: Vec<u8>) -> io::Result<ObjectId> {
    raw.try_into()
        .map(ObjectId)
        .map_err(|_| invalid("invalid commit or blob identity in merge draft"))
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
