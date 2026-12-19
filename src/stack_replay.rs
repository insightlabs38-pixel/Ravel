//! Replay a bounded linear commit stack into a new, inactive branch.
use crate::{
    format::Identity,
    history::load_commit,
    operations::{Event, OperationKind, record},
    refs::{BranchName, install_branch, read_branch},
    replay::{ReplaySource, record_completed},
    repository::{Repository, database, sql_error},
    selector::{Revision, resolve},
    workspace::active_branch,
};
use rusqlite::TransactionBehavior;
use serde::Serialize;
use std::io;
use uuid::Uuid;

const LIMIT: usize = 128;

#[derive(Debug, Serialize)]
pub struct StackReplay {
    pub branch: String,
    pub base: String,
    pub source: String,
    pub onto: String,
    pub head: String,
    pub publication: Uuid,
    pub steps: Vec<StackReplayStep>,
}

#[derive(Debug, Serialize)]
pub struct StackReplayStep {
    pub operation: Uuid,
    pub source: String,
    pub result: String,
}

impl Repository {
    pub fn replay_stack(
        &self,
        base: &Revision,
        source: &Revision,
        onto: &Revision,
        destination: &BranchName,
        committer: Identity,
    ) -> io::Result<StackReplay> {
        if committer.name.is_empty() || committer.email.is_empty() {
            return invalid("stack replay needs an explicit committer identity");
        }
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let read = db.transaction().map_err(sql_error)?;
        let base = resolve(self, &read, base)?;
        let source = resolve(self, &read, source)?;
        let onto = resolve(self, &read, onto)?;
        crate::journal::ensure_idle(&read)?;
        check_destination(&read, destination)?;
        read.commit().map_err(sql_error)?;
        self.verify_commit_closure(source)?;
        self.verify_commit_closure(onto)?;

        let mut cursor = source;
        let mut selected = Vec::new();
        while cursor != base {
            if selected.len() == LIMIT {
                return invalid("stack replay exceeds 128 linear commits");
            }
            let commit = load_commit(self, cursor)?;
            let [parent] = commit.parents.as_slice() else {
                return invalid("stack replay requires a first-parent linear range with no merges");
            };
            let parent = *parent;
            selected.push((cursor, parent, commit));
            cursor = parent;
        }
        if selected.is_empty() {
            return invalid("stack replay requires at least one source commit");
        }

        let mut current = onto;
        let mut completed = Vec::with_capacity(selected.len());
        for (old, parent, commit) in selected.into_iter().rev() {
            let replay =
                self.plan_replay_exact(destination.clone(), Some(current), old, Some(parent))?;
            if !replay.plan.conflicts.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    format!(
                        "stack replay stopped at {old}: {} conflicting path(s); no branch was published",
                        replay.plan.conflicts.len()
                    ),
                ));
            }
            if replay.changed.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    format!(
                        "stack replay stopped at {old}: the delta is already present; no branch was published"
                    ),
                ));
            }
            let result = self.build_replayed_commit(&replay.plan, commit, committer.clone())?;
            completed.push((
                ReplaySource {
                    commit: old,
                    parent: Some(parent),
                },
                current,
                result,
            ));
            current = result;
        }
        self.verify_commit_closure(current)?;

        let _worktree = self.lock_worktree(true)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        crate::journal::ensure_idle(&tx)?;
        check_destination(&tx, destination)?;
        crate::replay::ensure_schema(&tx)?;
        let mut steps = Vec::with_capacity(completed.len());
        for (replay, before, result) in completed {
            let operation = Uuid::new_v4();
            record(
                &tx,
                operation,
                Event {
                    kind: OperationKind::Commit,
                    subject: destination.as_str(),
                    from_branch: None,
                    before: Some(before),
                    after: result,
                    related: None,
                },
            )?;
            record_completed(&tx, operation, replay)?;
            steps.push(StackReplayStep {
                operation,
                source: replay.commit.to_string(),
                result: result.to_string(),
            });
        }
        let publication = Uuid::new_v4();
        install_branch(&tx, destination, current)?;
        record(
            &tx,
            publication,
            Event {
                kind: OperationKind::Branch,
                subject: destination.as_str(),
                from_branch: None,
                before: None,
                after: current,
                related: None,
            },
        )?;
        tx.commit().map_err(sql_error)?;
        Ok(StackReplay {
            branch: destination.as_str().into(),
            base: base.to_string(),
            source: source.to_string(),
            onto: onto.to_string(),
            head: current.to_string(),
            publication,
            steps,
        })
    }
}

fn check_destination(c: &rusqlite::Connection, destination: &BranchName) -> io::Result<()> {
    let default: String = c
        .query_row(
            "SELECT default_branch FROM repository WHERE singleton=1",
            [],
            |row| row.get(0),
        )
        .map_err(sql_error)?;
    if read_branch(c, destination)?.is_some()
        || active_branch(c)? == *destination
        || default == destination.as_str()
    {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "stack replay requires a new inactive branch name",
        ));
    }
    Ok(())
}

fn invalid<T>(message: &str) -> io::Result<T> {
    Err(io::Error::new(io::ErrorKind::InvalidInput, message))
}
