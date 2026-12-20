//! Replay a bounded linear commit stack into a new, inactive branch.
use crate::{
    format::Identity,
    history::load_commit,
    object::ObjectId,
    operations::{Event, OperationKind, record},
    refs::{BranchName, install_branch, read_branch},
    replay::{ReplayChoices, ReplaySource, record_completed, store_choices},
    repository::{Repository, database, sql_error},
    selector::{Revision, resolve},
    workspace::active_branch,
};
use rusqlite::TransactionBehavior;
use serde::Serialize;
use std::{collections::BTreeMap, io};
use uuid::Uuid;

const LIMIT: usize = 128;
const TOTAL_CHOICE_BYTES: usize = 4 << 20;
pub type StackChoices = BTreeMap<ObjectId, ReplayChoices>;

#[derive(Debug, Serialize)]
pub struct StackResolution {
    pub path: String,
    pub choice: crate::replay::Choice,
}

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
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub resolutions: Vec<StackResolution>,
}

pub(crate) struct PlannedStep {
    pub(crate) replay: ReplaySource,
    pub(crate) before: ObjectId,
    pub(crate) result: ObjectId,
    pub(crate) choices: ReplayChoices,
}

pub(crate) struct PlannedStack {
    pub(crate) head: ObjectId,
    pub(crate) steps: Vec<PlannedStep>,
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
        self.replay_stack_with_choices(
            base,
            source,
            onto,
            destination,
            committer,
            StackChoices::new(),
        )
    }

    /// Resolve conflicts only at explicitly identified source commits and paths.
    pub fn replay_stack_with_choices(
        &self,
        base: &Revision,
        source: &Revision,
        onto: &Revision,
        destination: &BranchName,
        committer: Identity,
        choices: StackChoices,
    ) -> io::Result<StackReplay> {
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let read = db.transaction().map_err(sql_error)?;
        let base = resolve(self, &read, base)?;
        let source = resolve(self, &read, source)?;
        let onto = resolve(self, &read, onto)?;
        crate::journal::ensure_idle(&read)?;
        check_destination(&read, destination)?;
        read.commit().map_err(sql_error)?;
        let has_choices = !choices.is_empty();
        let planned =
            self.plan_unpublished_stack(destination, base, source, onto, committer, choices)?;
        let current = planned.head;

        let _worktree = self.lock_worktree(true)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        crate::journal::ensure_idle(&tx)?;
        check_destination(&tx, destination)?;
        if has_choices {
            crate::replay::ensure_choice_schema(&tx)?;
        } else {
            crate::replay::ensure_schema(&tx)?;
        }
        let mut steps = Vec::with_capacity(planned.steps.len());
        for PlannedStep {
            replay,
            before,
            result,
            choices,
        } in planned.steps
        {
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
            store_choices(&tx, operation, &choices, true)?;
            steps.push(StackReplayStep {
                operation,
                source: replay.commit.to_string(),
                result: result.to_string(),
                resolutions: choices
                    .into_iter()
                    .map(|(path, choice)| StackResolution {
                        path: path.as_str().to_owned(),
                        choice,
                    })
                    .collect(),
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
        #[cfg(test)]
        if std::env::var_os("RAVEL_TEST_STACK_TX_CUT").is_some() {
            std::process::exit(89);
        }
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
    /// Build and check a stack in CAS without writing any ref or worktree.
    pub(crate) fn plan_unpublished_stack(
        &self,
        destination: &BranchName,
        base: ObjectId,
        source: ObjectId,
        onto: ObjectId,
        committer: Identity,
        mut choices: StackChoices,
    ) -> io::Result<PlannedStack> {
        if choices.len() > LIMIT {
            return invalid("too many source commits carry replay choices");
        }
        let mut choice_bytes = 0;
        for selected in choices.values() {
            if selected.is_empty() {
                return invalid("empty stack replay choice group");
            }
            choice_bytes += crate::replay::encode_choices(selected)?.len();
            if choice_bytes > TOTAL_CHOICE_BYTES {
                return invalid("stack replay choices exceed 4 MiB");
            }
        }
        if committer.name.is_empty() || committer.email.is_empty() {
            return invalid("stack replay needs an explicit committer identity");
        }
        self.verify_commit_pair(source, onto)?;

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

        if choices
            .keys()
            .any(|id| !selected.iter().any(|(old, _, _)| old == id))
        {
            return invalid("stack replay choice names a commit outside the selected range");
        }
        let mut current = onto;
        let mut completed = Vec::with_capacity(selected.len());
        for (old, parent, commit) in selected.into_iter().rev() {
            let replay =
                self.plan_replay_exact(destination.clone(), Some(current), old, Some(parent))?;
            let step_choices = choices.remove(&old).unwrap_or_default();
            if step_choices.len() != replay.plan.conflicts.len()
                || replay
                    .plan
                    .conflicts
                    .iter()
                    .any(|conflict| !step_choices.contains_key(&conflict.path))
            {
                let paths = replay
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
                        "stack replay stopped at {old}: {} conflicting path(s) require exact choices [{paths}]; no branch was published",
                        replay.plan.conflicts.len()
                    ),
                ));
            }
            let (plan, empty) = self.resolve_replay_choices(replay, &step_choices)?;
            if empty {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    format!(
                        "stack replay stopped at {old}: the delta is already present; no branch was published"
                    ),
                ));
            }
            let result = self.build_replayed_commit(&plan, commit, committer.clone())?;
            completed.push(PlannedStep {
                replay: ReplaySource {
                    commit: old,
                    parent: Some(parent),
                },
                before: current,
                result,
                choices: step_choices,
            });
            current = result;
        }
        self.verify_commit_closure(current)?;

        Ok(PlannedStack {
            head: current,
            steps: completed,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::{Commit, MetadataObject, Mode, TreeEntry};
    use std::{path::Path, process::Command};

    fn person() -> Identity {
        Identity {
            name: b"Replay tester".to_vec(),
            email: b"test@example.test".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        }
    }

    fn commit(repo: &Repository, bytes: &[u8], parents: Vec<ObjectId>) -> ObjectId {
        let id = repo.pool().put_blob(bytes, bytes.len() as u64).unwrap();
        let root = repo
            .pool()
            .put_metadata(&MetadataObject::Tree(vec![TreeEntry {
                name: b"f".to_vec(),
                mode: Mode::File,
                child: id,
            }]))
            .unwrap();
        repo.pool()
            .put_metadata(&MetadataObject::Commit(Commit {
                git_witness: None,
                root,
                parents,
                author: person(),
                committer: person(),
                message: bytes.to_vec(),
            }))
            .unwrap()
    }

    fn replay(repo: &Repository, base: ObjectId, source: ObjectId, onto: ObjectId) -> StackReplay {
        repo.replay_stack_with_choices(
            &Revision::Commit(base),
            &Revision::Commit(source),
            &Revision::Commit(onto),
            &"recovered".parse().unwrap(),
            person(),
            BTreeMap::from([(
                source,
                BTreeMap::from([("f".parse().unwrap(), crate::replay::Choice::Theirs)]),
            )]),
        )
        .unwrap()
    }

    #[test]
    fn resolved_stack_cut_child() {
        let Some(root) = std::env::var_os("RAVEL_TEST_STACK_ROOT") else {
            return;
        };
        let ids = [
            "RAVEL_TEST_STACK_BASE",
            "RAVEL_TEST_STACK_SOURCE",
            "RAVEL_TEST_STACK_ONTO",
        ]
        .map(|name| std::env::var(name).unwrap().parse().unwrap());
        replay(
            &Repository::open(Path::new(&root)).unwrap(),
            ids[0],
            ids[1],
            ids[2],
        );
        panic!("stack transaction cut did not run");
    }

    #[test]
    fn resolved_stack_process_cut_rolls_back_ref_events_and_choices_together() {
        let root = tempfile::tempdir().unwrap();
        let repo = Repository::initialize(root.path()).unwrap();
        let base = commit(&repo, b"base", vec![]);
        let source = commit(&repo, b"selected", vec![base]);
        let onto = commit(&repo, b"destination", vec![base]);
        let before = repo.operations(10).unwrap().len();
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "stack_replay::tests::resolved_stack_cut_child"])
            .env("RAVEL_TEST_STACK_ROOT", root.path())
            .env("RAVEL_TEST_STACK_BASE", base.to_string())
            .env("RAVEL_TEST_STACK_SOURCE", source.to_string())
            .env("RAVEL_TEST_STACK_ONTO", onto.to_string())
            .env("RAVEL_TEST_STACK_TX_CUT", "1")
            .output()
            .unwrap();
        assert_eq!(child.status.code(), Some(89), "{child:?}");
        let recovered = Repository::open(root.path()).unwrap();
        let branch = "recovered".parse().unwrap();
        assert!(recovered.read_branch(&branch).unwrap().is_none());
        assert_eq!(recovered.operations(10).unwrap().len(), before);
        let result = replay(&recovered, base, source, onto);
        assert_eq!(recovered.operations(10).unwrap().len(), before + 2);
        assert_eq!(
            recovered.read_branch(&branch).unwrap(),
            Some(result.head.parse().unwrap())
        );
        assert_eq!(
            recovered
                .replay_choices(result.steps[0].operation)
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            recovered
                .replay_provenance(result.steps[0].operation)
                .unwrap()
                .unwrap()
                .commit,
            source
        );
        recovered.verify(true).unwrap();
    }
}
