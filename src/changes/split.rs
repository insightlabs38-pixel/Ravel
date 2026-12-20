//! Derive two new Changes from one exact frozen revision without editing refs.
use super::{
    Change, audit, change_schema, hunks::HunkSelection, invalid, load_change, missing,
    read_revision, revision, write_revision,
};
use crate::{
    format::{Commit, Identity, MetadataObject},
    history::load_commit,
    object::ObjectId,
    path::RepoPath,
    repository::{Repository, database, sql_error},
    transition::ordered_files,
};
use rusqlite::{Transaction, TransactionBehavior, params};
use std::{collections::BTreeSet, io};
use uuid::Uuid;

pub(super) const TREE_ENTRY_BUDGET: usize = 100_000;
const MAX_SELECTED: usize = 4096;
pub(super) const PATH_BYTE_BUDGET: usize = 16 << 20;

#[derive(Debug)]
pub struct ChangeSplit {
    pub revision: ObjectId,
    pub selected: Vec<RepoPath>,
    pub first: String,
    pub remainder: String,
    pub committer: Identity,
}

#[derive(Debug)]
pub struct SplitReceipt {
    pub source: Uuid,
    pub source_revision: ObjectId,
    pub first: Change,
    pub remainder: Change,
    pub first_paths: usize,
    pub remainder_paths: usize,
}

#[derive(Debug, serde::Serialize)]
pub struct ChangeSource {
    pub change: Uuid,
    pub revision: String,
    pub created_revision: String,
    pub partition: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub other: Option<RelatedSource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub onto: Option<String>,
}

#[derive(Debug, serde::Serialize)]
pub struct RelatedSource {
    pub change: Uuid,
    pub revision: String,
}

impl Repository {
    /// Derive two file partitions at the same base. Existing Change revisions,
    /// the worktree, index and ordinary branches stay intact.
    pub fn split_change(&self, selector: &str, request: ChangeSplit) -> io::Result<SplitReceipt> {
        self.split_change_with(selector, request, None, || {})
    }

    /// Derive two exact Changes, splitting one text file by checked immutable
    /// hunk IDs and assigning optional complete files as in ordinary split.
    pub fn split_change_hunks(
        &self,
        selector: &str,
        request: ChangeSplit,
        path: &RepoPath,
        ids: &[ObjectId],
    ) -> io::Result<SplitReceipt> {
        self.split_change_with(selector, request, Some(HunkSelection { path, ids }), || {})
    }

    fn split_change_with(
        &self,
        selector: &str,
        request: ChangeSplit,
        mut hunks: Option<HunkSelection<'_>>,
        before_commit: impl FnOnce(),
    ) -> io::Result<SplitReceipt> {
        let ChangeSplit {
            revision: selected_revision,
            selected,
            first,
            remainder,
            committer,
        } = request;
        for name in [&first, &remainder] {
            if !crate::project_manifest::valid_name(name) || name.parse::<Uuid>().is_ok() {
                return Err(invalid("invalid or ambiguous split Change name"));
            }
        }
        if first.eq_ignore_ascii_case(&remainder) {
            return Err(invalid("split needs two different new Change names"));
        }
        if committer.name.is_empty() || committer.email.is_empty() {
            return Err(invalid("split requires committer identity"));
        }
        if selected.len() > MAX_SELECTED || (selected.is_empty() && hunks.is_none()) {
            return Err(invalid(
                "select changed paths or exact text hunks for a split",
            ));
        }
        let count = selected.len();
        let mut paths: BTreeSet<_> = selected.into_iter().collect();
        if paths.len() != count {
            return Err(invalid("split contains duplicate paths"));
        }
        if hunks.is_some_and(|selection| paths.contains(selection.path)) {
            return Err(invalid("do not select both the whole file and its hunks"));
        }
        let source = self.change(selector)?;
        let frozen = self.change_revision(selected_revision)?;
        if frozen.change != source.id || frozen.base != source.current.base {
            return Err(invalid("split revision does not belong to this Change"));
        }
        let base = load_commit(self, frozen.base)?;
        let proposed = load_commit(self, frozen.proposed)?;
        if base.root == proposed.root {
            return Err(invalid("split revision has no file changes"));
        }
        let mut budget = TREE_ENTRY_BUDGET;
        let old = self.tree_files_from_root(base.root, &mut budget)?;
        let new = self.tree_files_from_root(proposed.root, &mut budget)?;
        if old
            .keys()
            .chain(new.keys())
            .map(|path| path.as_str().len())
            .sum::<usize>()
            > PATH_BYTE_BUDGET
        {
            return Err(invalid("split exceeds its retained path budget"));
        }
        // File partitions cannot represent empty directory objects or any
        // noncanonical portable projection. Refuse rather than dropping them.
        if self.materialize_files(&old)? != base.root
            || self.materialize_files(&new)? != proposed.root
        {
            return Err(invalid("split requires exact portable file trees"));
        }
        let mut left = old.clone();
        let mut right = old.clone();
        let mut left_count = 0;
        let mut right_count = 0;
        for (path, before, after) in ordered_files(&old, &new) {
            if before == after {
                continue;
            }
            if let Some(selection) = hunks.filter(|selection| selection.path == path) {
                let (a, b) =
                    self.partition_change_hunks(selected_revision, selection, before, after)?;
                left.insert(path.clone(), a);
                right.insert(path.clone(), b);
                left_count += 1;
                right_count += 1;
                hunks = None;
                continue;
            }
            let target = if paths.remove(path) {
                left_count += 1;
                &mut left
            } else {
                right_count += 1;
                &mut right
            };
            if let Some(entry) = after {
                target.insert(path.clone(), entry);
            } else {
                target.remove(path);
            }
        }
        if !paths.is_empty() || hunks.is_some() {
            return Err(invalid(
                "split paths and hunks must identify exact changed files",
            ));
        }
        if left_count == 0 || right_count == 0 {
            return Err(invalid(
                "both split Changes must have at least one changed file",
            ));
        }
        let make = |name: String, files, partition| -> io::Result<Change> {
            // materialize_files refuses contradictory file/directory paths.
            let root = self.materialize_files(files)?;
            let next = self.pool().put_metadata(&MetadataObject::Commit(Commit {
                git_witness: None,
                root,
                parents: vec![frozen.base],
                author: proposed.author.clone(),
                committer: committer.clone(),
                message: source_message(selected_revision, partition),
            }))?;
            let id = Uuid::new_v4();
            Ok(Change {
                id,
                name,
                current: revision(
                    self.info().id,
                    id,
                    None,
                    frozen.base,
                    next,
                    frozen.description.clone(),
                ),
            })
        };
        let first = make(first, &left, "first")?;
        let remainder = make(remainder, &right, "remainder")?;
        // Both proposals are about to become durable roots of the same
        // repository. Verify their union once while preserving each root's
        // independent fallback at the walk budget and all payload checks.
        self.verify_commit_pair(first.current.proposed, remainder.current.proposed)?;
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        crate::journal::ensure_idle(&tx)?;
        change_schema(&tx)?;
        if read_revision(&tx, self.info().id, selected_revision)? != frozen {
            return Err(invalid("frozen Change revision changed before splitting"));
        }
        insert_derived(&tx, &first, selected_revision)?;
        insert_derived(&tx, &remainder, selected_revision)?;
        before_commit();
        tx.commit().map_err(sql_error)?;
        Ok(SplitReceipt {
            source: source.id,
            source_revision: selected_revision,
            first,
            remainder,
            first_paths: left_count,
            remainder_paths: right_count,
        })
    }

    /// Inspect the durable checked origin of a Change created by splitting.
    pub fn change_source(&self, selector: &str) -> io::Result<Option<ChangeSource>> {
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let tx = db.transaction().map_err(sql_error)?;
        let change = load_change(&tx, self.info().id, selector)?;
        let events = {
            let mut q = tx
                .prepare(
                    "SELECT before_id,after_id FROM change_actions
                 WHERE change_id=?1 AND kind='create' ORDER BY sequence LIMIT 2",
                )
                .map_err(sql_error)?;
            q.query_map([change.id.to_string()], |row| {
                Ok((
                    row.get::<_, Option<Vec<u8>>>(0)?,
                    row.get::<_, Option<Vec<u8>>>(1)?,
                ))
            })
            .map_err(sql_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sql_error)?
        };
        let [(derived, genesis)] = events.as_slice() else {
            return Err(invalid("Change has no unique creation receipt"));
        };
        let Some(derived) = derived else {
            return Ok(None);
        };
        let from = super::oid(derived.clone())?;
        let created = super::oid(
            genesis
                .clone()
                .ok_or_else(|| missing("split creation revision missing"))?,
        )?;
        let predecessor = read_revision(&tx, self.info().id, from)?;
        let child = read_revision(&tx, self.info().id, created)?;
        let commit = load_commit(self, child.proposed)?;
        if child.change != change.id
            || predecessor.change == child.change
            || child.previous.is_some()
            || commit.parents != [child.base]
        {
            return Err(invalid(
                "split provenance does not match its exact revisions",
            ));
        }
        let (partition, other, onto) = if child.base == predecessor.base {
            if let Some(side) = ["first", "remainder"]
                .into_iter()
                .find(|&side| commit.message == source_message(from, side))
            {
                (side, None, None)
            } else if let Some((right, policy)) =
                super::combine::second_source(&commit.message, from)
            {
                let right = read_revision(&tx, self.info().id, right)?;
                if right.change == predecessor.change
                    || right.change == child.change
                    || right.base != child.base
                {
                    return Err(invalid(
                        "combined Change provenance does not match both exact sources",
                    ));
                }
                (
                    policy,
                    Some(RelatedSource {
                        change: right.change,
                        revision: right.id.to_string(),
                    }),
                    None,
                )
            } else {
                return Err(invalid("Change derivation does not match its exact commit"));
            }
        } else if super::restack::matches_source(&commit.message, from, child.base)
            && self
                .commit_merge_bases(predecessor.base, child.base)?
                .as_slice()
                == [predecessor.base]
        {
            ("restacked", None, Some(child.base.to_string()))
        } else {
            return Err(invalid("Change derivation does not match its exact commit"));
        };
        Ok(Some(ChangeSource {
            change: predecessor.change,
            revision: from.to_string(),
            created_revision: created.to_string(),
            partition,
            other,
            onto,
        }))
    }
}

fn source_message(revision: ObjectId, side: &str) -> Vec<u8> {
    format!("Split Change revision {revision} ({side})").into_bytes()
}

pub(super) fn insert_derived(
    tx: &Transaction<'_>,
    change: &Change,
    source: ObjectId,
) -> io::Result<()> {
    if tx
        .execute(
            "INSERT INTO managed_changes(id,name,current) VALUES(?1,?2,?3) ON CONFLICT DO NOTHING",
            params![change.id.to_string(), change.name, &change.current.id.0[..]],
        )
        .map_err(sql_error)?
        != 1
    {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "derived Change name already exists",
        ));
    }
    write_revision(tx, &change.current)?;
    audit(
        tx,
        change.id,
        "create",
        Some(source),
        Some(change.current.id),
        None,
        Some(&change.name),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{changes::RevisionCapture, selector::Revision};
    use std::{fs, path::Path, process::Command};

    fn person() -> Identity {
        Identity {
            name: b"Split cut".to_vec(),
            email: b"cut@example.test".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        }
    }

    fn request(frozen: ObjectId) -> ChangeSplit {
        ChangeSplit {
            revision: frozen,
            selected: vec!["a".parse().unwrap()],
            first: "alpha".into(),
            remainder: "beta".into(),
            committer: person(),
        }
    }

    #[test]
    fn split_cut_child() {
        let Some(root) = std::env::var_os("RAVEL_SPLIT_CUT_ROOT") else {
            return;
        };
        let frozen: ObjectId = std::env::var("RAVEL_SPLIT_CUT_REVISION")
            .unwrap()
            .parse()
            .unwrap();
        let repo = Repository::open(Path::new(&root)).unwrap();
        let mut spec = request(frozen);
        let path = "a".parse().unwrap();
        let selected = std::env::var("RAVEL_SPLIT_CUT_HUNK")
            .ok()
            .map(|id| [id.parse().unwrap()]);
        let hunks = selected
            .as_ref()
            .map(|ids| HunkSelection { path: &path, ids });
        if hunks.is_some() {
            spec.selected.clear();
        }
        repo.split_change_with("source", spec, hunks, || std::process::exit(78))
            .unwrap();
        panic!("split did not reach its transaction cut");
    }

    #[test]
    fn split_refuses_an_unavailable_blob_in_either_partition() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        let repo = Repository::initialize(root).unwrap();
        let main = "main".parse().unwrap();
        let files = || vec!["a".parse().unwrap(), "b".parse().unwrap()];
        for name in ["a", "b"] {
            fs::write(root.join(name), name).unwrap();
        }
        repo.stage_files(files()).unwrap();
        repo.commit_staged(&main, person(), b"base".to_vec())
            .unwrap();
        let source = repo
            .create_change("source", "source revision", &Revision::Current)
            .unwrap();
        fs::write(root.join("a"), b"left partition only").unwrap();
        fs::write(root.join("b"), b"right partition only").unwrap();
        let frozen = repo
            .revise_change(
                "source",
                RevisionCapture {
                    include: files(),
                    remove: vec![],
                    author: person(),
                    message: "two verified changes".into(),
                    expected: source.current.id,
                },
            )
            .unwrap();
        for contents in [b"left partition only".as_slice(), b"right partition only"] {
            let text = crate::object::blob_id(contents).to_string();
            let object = root
                .join(".ravel/pool/objects")
                .join(&text[..2])
                .join(&text[2..]);
            let unavailable = object.with_extension("held-fixture");
            fs::rename(&object, &unavailable).unwrap();
            let result = repo.split_change("source", request(frozen.id));
            assert!(result.is_err());
            assert!(repo.change("alpha").is_err());
            assert!(repo.change("beta").is_err());
            assert_eq!(repo.change("source").unwrap().current.id, frozen.id);
            fs::rename(unavailable, object).unwrap();
        }
        let result = repo.split_change("source", request(frozen.id)).unwrap();
        assert_eq!(result.source_revision, frozen.id);
    }

    #[test]
    fn split_process_cut_does_not_publish_a_single_partition() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        let repo = Repository::initialize(root).unwrap();
        let main = "main".parse().unwrap();
        let files = || vec!["a".parse().unwrap(), "b".parse().unwrap()];
        for name in ["a", "b"] {
            fs::write(root.join(name), name).unwrap();
        }
        repo.stage_files(files()).unwrap();
        let base = repo
            .commit_staged(&main, person(), b"base".to_vec())
            .unwrap();
        let source = repo
            .create_change("source", "source revision", &Revision::Current)
            .unwrap();
        fs::write(root.join("a"), b"changed a").unwrap();
        fs::write(root.join("b"), b"changed b").unwrap();
        let frozen = repo
            .revise_change(
                "source",
                RevisionCapture {
                    include: files(),
                    remove: vec![],
                    author: person(),
                    message: "two verified changes".into(),
                    expected: source.current.id,
                },
            )
            .unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "changes::split::tests::split_cut_child"])
            .env("RAVEL_SPLIT_CUT_ROOT", root)
            .env("RAVEL_SPLIT_CUT_REVISION", frozen.id.to_string())
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(78));
        let current = Repository::open(root).unwrap();
        assert!(current.change("alpha").is_err());
        assert!(current.change("beta").is_err());
        assert_eq!(current.change("source").unwrap().current.id, frozen.id);
        assert_eq!(current.read_branch(&main).unwrap(), Some(base));

        let receipt = current.split_change("source", request(frozen.id)).unwrap();
        assert_eq!(receipt.first_paths, 1);
        assert_eq!(receipt.remainder_paths, 1);
        assert_eq!(
            current.change_source("alpha").unwrap().unwrap().revision,
            frozen.id.to_string()
        );
        let base_files = current.tree_files(Some(base)).unwrap();
        let mut recombined = base_files.clone();
        let mut touched = BTreeSet::new();
        for partition in [&receipt.first, &receipt.remainder] {
            let proposal = load_commit(&current, partition.current.proposed).unwrap();
            assert_eq!(proposal.parents, [base]);
            let files = current
                .tree_files(Some(partition.current.proposed))
                .unwrap();
            for (path, old, new) in ordered_files(&base_files, &files) {
                if old != new {
                    assert!(touched.insert(path.clone()));
                    if let Some(value) = new {
                        recombined.insert(path.clone(), value);
                    } else {
                        recombined.remove(path);
                    }
                }
            }
        }
        assert_eq!(
            current.materialize_files(&recombined).unwrap(),
            load_commit(&current, frozen.proposed).unwrap().root
        );
        current.verify(true).unwrap();

        // A valid revision ID of the same Change is not sufficient evidence
        // if it does not match the exact immutable split-commit provenance.
        let c = database(&root.join(".ravel"), false).unwrap();
        c.execute(
            "UPDATE change_actions SET before_id=?2 WHERE change_id=?1 AND kind='create'",
            params![receipt.first.id.to_string(), &source.current.id.0[..]],
        )
        .unwrap();
        assert!(current.change_source("alpha").is_err());
    }
    #[test]
    fn split_hunks_process_cut_keeps_both_names_private_until_commit() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        let repo = Repository::initialize(root).unwrap();
        let main = "main".parse().unwrap();
        let path: RepoPath = "a".parse().unwrap();
        fs::write(root.join("a"), b"old first\ncontext\nold last\n").unwrap();
        repo.stage_files(vec![path.clone()]).unwrap();
        let base = repo
            .commit_staged(&main, person(), b"base".to_vec())
            .unwrap();
        let source = repo
            .create_change("source", "two hunks", &Revision::Current)
            .unwrap();
        fs::write(root.join("a"), b"new first\ncontext\nnew last\n").unwrap();
        let frozen = repo
            .revise_change(
                "source",
                RevisionCapture {
                    include: vec![path.clone()],
                    remove: vec![],
                    author: person(),
                    message: "exact two hunks".into(),
                    expected: source.current.id,
                },
            )
            .unwrap();
        let plan = repo.change_hunk_plan(frozen.id, &path).unwrap();
        let picked = &plan.hunks[0].id;
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "changes::split::tests::split_cut_child"])
            .env("RAVEL_SPLIT_CUT_ROOT", root)
            .env("RAVEL_SPLIT_CUT_REVISION", frozen.id.to_string())
            .env("RAVEL_SPLIT_CUT_HUNK", picked)
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(78));
        let current = Repository::open(root).unwrap();
        assert!(current.change("alpha").is_err());
        assert!(current.change("beta").is_err());
        assert_eq!(current.read_branch(&main).unwrap(), Some(base));
        assert_eq!(current.change("source").unwrap().current.id, frozen.id);
        let mut spec = request(frozen.id);
        spec.selected.clear();
        let done = current
            .split_change_hunks("source", spec, &path, &[picked.parse().unwrap()])
            .unwrap();
        assert_eq!((done.first_paths, done.remainder_paths), (1, 1));
        current.verify(true).unwrap();
    }
}
