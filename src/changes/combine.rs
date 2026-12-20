//! Assemble frozen Changes at one exact base without editing refs.
use super::{
    Change, change_schema, invalid, read_revision, revision,
    split::{PATH_BYTE_BUDGET, TREE_ENTRY_BUDGET, insert_derived},
};
use crate::{
    format::{Commit, Identity, MetadataObject},
    history::load_commit,
    object::ObjectId,
    path::RepoPath,
    repository::{Repository, database, sql_error},
    transition::{Files, ordered_files},
};
use rusqlite::TransactionBehavior;
use std::{collections::BTreeSet, io};
use uuid::Uuid;

#[derive(Debug)]
pub struct CombinedChange {
    pub left: ObjectId,
    pub right: ObjectId,
    pub change: Change,
    pub paths: usize,
}

impl Repository {
    /// Combine only disjoint net file edits of two frozen Changes at the same
    /// base. Neither source Change, ordinary ref, index, nor worktree changes.
    pub fn combine_changes(
        &self,
        name: &str,
        left: ObjectId,
        right: ObjectId,
        committer: Identity,
    ) -> io::Result<CombinedChange> {
        self.combine_changes_with(name, left, right, committer, false)
    }

    /// Resolve ordinary non-overlapping content edits with the shared exact
    /// three-way planner. Unresolved ambiguity refuses the whole combination.
    pub fn combine_changes_merging_content(
        &self,
        name: &str,
        left: ObjectId,
        right: ObjectId,
        committer: Identity,
    ) -> io::Result<CombinedChange> {
        self.combine_changes_with(name, left, right, committer, true)
    }

    fn combine_changes_with(
        &self,
        name: &str,
        left: ObjectId,
        right: ObjectId,
        committer: Identity,
        merge_content: bool,
    ) -> io::Result<CombinedChange> {
        if !crate::project_manifest::valid_name(name) || name.parse::<Uuid>().is_ok() {
            return Err(invalid("invalid or ambiguous combined Change name"));
        }
        if committer.name.is_empty() || committer.email.is_empty() {
            return Err(invalid("combine requires committer identity"));
        }
        let a = self.change_revision(left)?;
        let b = self.change_revision(right)?;
        if a.change == b.change || a.base != b.base {
            return Err(invalid(
                "combine needs distinct Changes with the same exact base",
            ));
        }
        let base = load_commit(self, a.base)?;
        let left_commit = load_commit(self, a.proposed)?;
        let right_commit = load_commit(self, b.proposed)?;
        let mut budget = TREE_ENTRY_BUDGET;
        let old = self.tree_files_from_root(base.root, &mut budget)?;
        let left_files = self.tree_files_from_root(left_commit.root, &mut budget)?;
        let right_files = self.tree_files_from_root(right_commit.root, &mut budget)?;
        let path_bytes = [&old, &left_files, &right_files]
            .into_iter()
            .flat_map(|files| files.keys())
            .map(|path| path.as_str().len())
            .sum::<usize>();
        if path_bytes > PATH_BYTE_BUDGET {
            return Err(invalid("combine exceeds its retained path budget"));
        }
        for (files, exact) in [
            (&old, base.root),
            (&left_files, left_commit.root),
            (&right_files, right_commit.root),
        ] {
            if self.materialize_files(files)? != exact {
                return Err(invalid("combine requires exact portable file trees"));
            }
        }
        if left_commit.root == base.root || right_commit.root == base.root {
            return Err(invalid("both Changes must have a nonempty net change"));
        }
        let (root, paths) = if merge_content {
            self.merge_change_trees([
                (a.base, &old),
                (a.proposed, &left_files),
                (b.proposed, &right_files),
            ])?
        } else {
            let (combined, paths) = disjoint_changes(&old, &left_files, &right_files)?;
            (self.materialize_files(&combined)?, paths)
        };
        let message = source_message(left, right, merge_content);
        let description = message.clone();
        let proposed = self.pool().put_metadata(&MetadataObject::Commit(Commit {
            git_witness: None,
            root,
            parents: vec![a.base],
            author: committer.clone(),
            committer,
            message: message.into_bytes(),
        }))?;
        self.verify_commit_closure(proposed)?;
        let id = Uuid::new_v4();
        let combined = Change {
            id,
            name: name.into(),
            current: revision(self.info().id, id, None, a.base, proposed, description),
        };

        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        crate::journal::ensure_idle(&tx)?;
        change_schema(&tx)?;
        if read_revision(&tx, self.info().id, left)? != a
            || read_revision(&tx, self.info().id, right)? != b
        {
            return Err(invalid("frozen Change revisions changed before combining"));
        }
        insert_derived(&tx, &combined, left)?;
        tx.commit().map_err(sql_error)?;
        Ok(CombinedChange {
            left,
            right,
            change: combined,
            paths,
        })
    }
}

fn disjoint_changes(old: &Files, left: &Files, right: &Files) -> io::Result<(Files, usize)> {
    let mut combined = old.clone();
    let mut touched = BTreeSet::<RepoPath>::new();
    for files in [left, right] {
        for (path, before, after) in ordered_files(old, files) {
            if before == after {
                continue;
            }
            if !touched.insert(path.clone()) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("both Changes edit {}", path.as_str()),
                ));
            }
            if let Some(value) = after {
                combined.insert(path.clone(), value);
            } else {
                combined.remove(path);
            }
        }
    }
    Ok((combined, touched.len()))
}

fn source_message(left: ObjectId, right: ObjectId, merge_content: bool) -> String {
    let policy = if merge_content {
        "Combine Change revisions with content merge "
    } else {
        "Combine Change revisions "
    };
    format!("{policy}{left} and {right}")
}

pub(super) fn second_source(message: &[u8], left: ObjectId) -> Option<(ObjectId, &'static str)> {
    let message = std::str::from_utf8(message).ok()?;
    let (fields, merge_content, partition) = if let Some(fields) =
        message.strip_prefix("Combine Change revisions with content merge ")
    {
        (fields, true, "combined-content")
    } else {
        (
            message.strip_prefix("Combine Change revisions ")?,
            false,
            "combined",
        )
    };
    let (a, b) = fields.split_once(" and ")?;
    let a: ObjectId = a.parse().ok()?;
    let b: ObjectId = b.parse().ok()?;
    (a == left && message == source_message(a, b, merge_content)).then_some((b, partition))
}
