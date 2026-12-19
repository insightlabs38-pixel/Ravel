//! Replay a frozen Change's net edit as a new Change without a ref or worktree transition.
use super::{Change, change_schema, invalid, read_revision, revision, split::insert_derived};
use crate::{
    format::Identity,
    history::load_commit,
    object::ObjectId,
    refs::BranchName,
    repository::{Repository, database, sql_error},
    selector::Revision,
};
use rusqlite::TransactionBehavior;
use std::{collections::BTreeMap, io};
use uuid::Uuid;

#[derive(Debug)]
pub struct RestackedChange {
    pub source: ObjectId,
    pub old_base: ObjectId,
    pub onto: ObjectId,
    pub change: Change,
}

impl Repository {
    /// Take the exact net delta of a named Change revision to a new descendant
    /// base. Conflicts refuse the whole add; the original Change is retained.
    pub fn restack_change(
        &self,
        name: &str,
        source: ObjectId,
        onto: &Revision,
        committer: Identity,
    ) -> io::Result<RestackedChange> {
        if !crate::project_manifest::valid_name(name) || name.parse::<Uuid>().is_ok() {
            return Err(invalid("invalid or ambiguous restacked Change name"));
        }
        if committer.name.is_empty() || committer.email.is_empty() {
            return Err(invalid("restack requires committer identity"));
        }
        let source_row = self.change_revision(source)?;
        let target = self.inspect_revision(onto)?.id;
        if target == source_row.base {
            return Err(invalid("Change is already based on the selected Commit"));
        }
        if self.commit_merge_bases(source_row.base, target)?.as_slice() != [source_row.base] {
            return Err(invalid(
                "restack target must descend from the exact Change base",
            ));
        }
        self.verify_commit_closure(source_row.proposed)?;
        self.verify_commit_closure(target)?;
        // No branch is created or consulted by the immutable replay planner.
        let label: BranchName = "detached-restack".parse().map_err(io::Error::other)?;
        let candidate = self.plan_replay_exact(
            label,
            Some(target),
            source_row.proposed,
            Some(source_row.base),
        )?;
        if !candidate.plan.conflicts.is_empty() {
            let paths = candidate
                .plan
                .conflicts
                .iter()
                .take(8)
                .map(|conflict| conflict.path.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                format!(
                    "restack has {} conflicting path(s) [{}]; no Change was published",
                    candidate.plan.conflicts.len(),
                    paths
                ),
            ));
        }
        let (plan, empty) = self.resolve_replay_choices(candidate, &BTreeMap::new())?;
        if empty {
            return Err(invalid("restack has no unapplied file changes"));
        }
        let mut original = load_commit(self, source_row.proposed)?;
        original.message = source_message(source, target);
        let proposed = self.build_replayed_commit(&plan, original, committer)?;
        self.verify_commit_closure(proposed)?;
        let id = Uuid::new_v4();
        let change = Change {
            id,
            name: name.into(),
            current: revision(
                self.info().id,
                id,
                None,
                target,
                proposed,
                source_row.description.clone(),
            ),
        };
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        crate::journal::ensure_idle(&tx)?;
        change_schema(&tx)?;
        if read_revision(&tx, self.info().id, source)? != source_row {
            return Err(invalid("frozen Change revision changed before restacking"));
        }
        insert_derived(&tx, &change, source)?;
        tx.commit().map_err(sql_error)?;
        Ok(RestackedChange {
            source,
            old_base: source_row.base,
            onto: target,
            change,
        })
    }
}

fn source_message(source: ObjectId, onto: ObjectId) -> Vec<u8> {
    format!("Restack Change revision {source} onto {onto}").into_bytes()
}

pub(super) fn matches_source(message: &[u8], source: ObjectId, onto: ObjectId) -> bool {
    message == source_message(source, onto)
}
