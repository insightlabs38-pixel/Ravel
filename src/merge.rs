//! Read-only three-way merge planning. Filesystem publication is handled by
//! the worktree journal, not by this planner.
use crate::{
    format::Mode,
    object::{ObjectId, blob_id},
    path::RepoPath,
    refs::{BranchName, read_branch},
    repository::{Repository, database, sql_error},
    selector::{Revision, resolve},
    text_diff::{EditKind, TextKind, compare_lines},
    transition::{Files, ordered_files},
    workspace::active_branch,
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};

type Node = (Mode, ObjectId);
type Combined = Result<(Node, Option<Vec<u8>>), ConflictKind>;
const MERGE_SYNTHESIS_LIMIT: usize = 32 << 20;

type ThreeNodes = (Option<Node>, Option<Node>, Option<Node>);

fn merge_paths<'a>(
    base: &'a Files,
    ours: &'a Files,
    theirs: &'a Files,
) -> impl Iterator<Item = (&'a RepoPath, ThreeNodes)> {
    let mut a = base.iter().peekable();
    let mut b = ours.iter().peekable();
    let mut c = theirs.iter().peekable();
    std::iter::from_fn(move || {
        let ap = a.peek().map(|&(name, _)| name);
        let bp = b.peek().map(|&(name, _)| name);
        let cp = c.peek().map(|&(name, _)| name);
        let path = [ap, bp, cp].into_iter().flatten().min()?;
        let base = if ap == Some(path) {
            a.next().map(|(_, value)| *value)
        } else {
            None
        };
        let ours = if bp == Some(path) {
            b.next().map(|(_, value)| *value)
        } else {
            None
        };
        let theirs = if cp == Some(path) {
            c.next().map(|(_, value)| *value)
        } else {
            None
        };
        Some((path, (base, ours, theirs)))
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeKind {
    UpToDate,
    FastForward,
    ThreeWay,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum ConflictKind {
    BothAdded = 1,
    DeleteModify = 2,
    FileType = 3,
    OverlappingContent = 4,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Conflict {
    pub path: RepoPath,
    pub kind: ConflictKind,
    pub base: Option<Node>,
    pub ours: Option<Node>,
    pub theirs: Option<Node>,
}

#[derive(Debug)]
pub struct MergePlan {
    pub branch: BranchName,
    pub ours: Option<ObjectId>,
    pub theirs: ObjectId,
    pub base: Option<ObjectId>,
    pub kind: MergeKind,
    pub files: Files,
    pub synthesized: BTreeMap<RepoPath, Vec<u8>>,
    pub conflicts: Vec<Conflict>,
}

#[derive(Debug)]
pub struct CherryPickPlan {
    pub plan: MergePlan,
    pub changed: Vec<RepoPath>,
}

#[cfg(any(unix, windows))]
#[derive(Debug)]
pub struct PreparedMerge {
    pub kind: MergeKind,
    pub resulting_commit: ObjectId,
    pub operation: Option<uuid::Uuid>,
}

#[cfg(any(unix, windows))]
#[derive(Debug)]
pub enum StartedMerge {
    Ready(PreparedMerge),
    Conflicted(crate::merge_state::MergeDraft),
}

impl Repository {
    pub fn plan_merge(&self, target: &Revision) -> io::Result<MergePlan> {
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let tx = db.transaction().map_err(sql_error)?;
        let branch = active_branch(&tx)?;
        let ours = read_branch(&tx, &branch)?;
        let theirs = resolve(self, &tx, target)?;
        tx.commit().map_err(sql_error)?;

        self.plan_merge_pinned(branch, ours, theirs)
    }

    /// Preview the delta from one source parent on the current immutable tip.
    pub fn plan_cherry_pick(
        &self,
        source: &Revision,
        mainline: Option<usize>,
    ) -> io::Result<CherryPickPlan> {
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let tx = db.transaction().map_err(sql_error)?;
        let branch = active_branch(&tx)?;
        let ours = read_branch(&tx, &branch)?;
        let theirs = resolve(self, &tx, source)?;
        tx.commit().map_err(sql_error)?;
        let commit = crate::history::load_commit(self, theirs)?;
        let base = match (commit.parents.as_slice(), mainline) {
            ([], None) => None,
            ([parent], None) => Some(*parent),
            (parents, Some(main)) if parents.len() > 1 => Some(
                main.checked_sub(1)
                    .and_then(|index| parents.get(index))
                    .copied()
                    .ok_or_else(|| invalid("mainline is not a parent of the selected commit"))?,
            ),
            (_, Some(_)) => return Err(invalid("mainline is only valid for a merge source")),
            (_, None) => return Err(invalid("a merge source needs an explicit mainline parent")),
        };
        self.plan_replay_exact(branch, ours, theirs, base)
    }

    pub(crate) fn plan_replay_exact(
        &self,
        branch: BranchName,
        ours: Option<ObjectId>,
        theirs: ObjectId,
        base: Option<ObjectId>,
    ) -> io::Result<CherryPickPlan> {
        let before = self.tree_files(ours)?;
        let plan = self.three_way_plan(
            MergePlan {
                branch,
                ours,
                theirs,
                base,
                kind: MergeKind::ThreeWay,
                files: Files::new(),
                synthesized: BTreeMap::new(),
                conflicts: Vec::new(),
            },
            &before,
            false,
        )?;
        let unresolved: BTreeSet<_> = plan
            .conflicts
            .iter()
            .map(|conflict| &conflict.path)
            .collect();
        let changed = ordered_files(&before, &plan.files)
            .filter(|(path, old, new)| old != new && !unresolved.contains(path))
            .map(|(path, _, _)| path.clone())
            .collect();
        Ok(CherryPickPlan { plan, changed })
    }

    /// Prepare a clean replay with one destination parent and exact source provenance.
    #[cfg(any(unix, windows))]
    pub fn prepare_cherry_pick(
        &self,
        target: &Revision,
        mainline: Option<usize>,
        committer: crate::format::Identity,
    ) -> io::Result<Option<crate::replay::PreparedReplay>> {
        self.prepare_cherry_pick_with_choices(
            target,
            mainline,
            committer,
            crate::replay::ReplayChoices::new(),
        )
    }

    #[cfg(any(unix, windows))]
    pub fn prepare_cherry_pick_with_choices(
        &self,
        target: &Revision,
        mainline: Option<usize>,
        committer: crate::format::Identity,
        choices: crate::replay::ReplayChoices,
    ) -> io::Result<Option<crate::replay::PreparedReplay>> {
        if committer.name.is_empty() || committer.email.is_empty() {
            return Err(invalid("cherry-pick requires a committer name and email"));
        }
        let candidate = self.plan_cherry_pick(target, mainline)?;
        let (plan, empty) = self.resolve_replay_choices(candidate, &choices)?;
        if empty {
            return Ok(None);
        }
        let source = crate::history::load_commit(self, plan.theirs)?;
        self.verify_commit_closure(plan.theirs)?;
        let result = self.build_replayed_commit(&plan, source, committer)?;
        let source = crate::replay::ReplaySource {
            commit: plan.theirs,
            parent: plan.base,
        };
        let operation =
            self.record_replay_intent(&plan.branch, plan.ours, result, source, choices)?;
        Ok(Some(crate::replay::PreparedReplay {
            operation,
            resulting_commit: result,
            source,
        }))
    }

    pub(crate) fn resolve_replay_choices(
        &self,
        candidate: CherryPickPlan,
        choices: &crate::replay::ReplayChoices,
    ) -> io::Result<(MergePlan, bool)> {
        use crate::replay::Choice;
        let mut plan = candidate.plan;
        if choices.len() != plan.conflicts.len() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                format!(
                    "cherry-pick requires exactly one choice for each of {} conflicting path(s); no files were changed",
                    plan.conflicts.len()
                ),
            ));
        }
        if choices.is_empty() {
            return Ok((plan, candidate.changed.is_empty()));
        }
        crate::replay::encode_choices(choices)?;
        for conflict in plan.conflicts.drain(..) {
            let pick = match choices.get(&conflict.path) {
                Some(Choice::Ours) => conflict.ours,
                Some(Choice::Theirs) => conflict.theirs,
                Some(Choice::Base) => conflict.base,
                None => {
                    return Err(invalid(
                        "choice does not correspond to an exact conflicting path",
                    ));
                }
            };
            if let Some(node) = pick {
                plan.files.insert(conflict.path, node);
            } else {
                plan.files.remove(&conflict.path);
            }
        }
        let empty =
            crate::transition::between(&self.tree_files(plan.ours)?, &plan.files)?.is_empty();
        Ok((plan, empty))
    }

    pub(crate) fn build_replayed_commit(
        &self,
        plan: &MergePlan,
        source: crate::format::Commit,
        committer: crate::format::Identity,
    ) -> io::Result<ObjectId> {
        use crate::format::{Commit, MetadataObject};
        for (path, bytes) in &plan.synthesized {
            self.pool().put_blob_expected(
                bytes.as_slice(),
                bytes.len() as u64,
                plan.files[path].1,
            )?;
        }
        self.pool().put_metadata(&MetadataObject::Commit(Commit {
            git_witness: None,
            root: self.materialize_replayed_files(&plan.files)?,
            parents: plan.ours.into_iter().collect(),
            author: source.author,
            committer,
            message: source.message,
        }))
    }

    #[cfg(any(unix, windows))]
    pub(crate) fn verify_replay_intent(
        &self,
        pending: &crate::workspace::SwitchPlan,
        replay: crate::replay::ReplaySource,
    ) -> io::Result<()> {
        self.verify_exact_replay_step(
            &pending.origin,
            pending.old_tip,
            pending.new_tip,
            replay,
            pending.replay_choices(),
        )
    }

    #[cfg(any(unix, windows))]
    pub(crate) fn verify_exact_replay_step(
        &self,
        branch: &BranchName,
        before: Option<ObjectId>,
        result: ObjectId,
        replay: crate::replay::ReplaySource,
        choices: &crate::replay::ReplayChoices,
    ) -> io::Result<()> {
        let source = crate::history::load_commit(self, replay.commit)?;
        if !match replay.parent {
            Some(parent) => source.parents.contains(&parent),
            None => source.parents.is_empty(),
        } {
            return Err(invalid("recorded replay parent is not a source parent"));
        }
        let candidate =
            self.plan_replay_exact(branch.clone(), before, replay.commit, replay.parent)?;
        let (plan, empty) = self.resolve_replay_choices(candidate, choices)?;
        let applied = crate::history::load_commit(self, result)?;
        if empty
            || applied.parents != before.into_iter().collect::<Vec<_>>()
            || applied.author != source.author
            || applied.message != source.message
            || self.tree_files(Some(result))? != plan.files
        {
            return Err(invalid(
                "replay journal differs from its exact source delta and destination",
            ));
        }
        Ok(())
    }

    fn plan_merge_pinned(
        &self,
        branch: BranchName,
        ours: Option<ObjectId>,
        theirs: ObjectId,
    ) -> io::Result<MergePlan> {
        let base = match ours {
            None => None,
            Some(left) => match self.commit_merge_bases(left, theirs)?.as_slice() {
                [base] => Some(*base),
                [] => return Err(invalid("cannot merge unrelated histories")),
                _ => {
                    return Err(invalid(
                        "multiple merge bases require recursive merge; no changes made",
                    ));
                }
            },
        };
        let kind = if base == Some(theirs) {
            MergeKind::UpToDate
        } else if base == ours {
            MergeKind::FastForward
        } else {
            MergeKind::ThreeWay
        };
        let mut plan = MergePlan {
            branch,
            ours,
            theirs,
            base,
            kind,
            files: Files::new(),
            synthesized: BTreeMap::new(),
            conflicts: Vec::new(),
        };
        if kind != MergeKind::ThreeWay {
            plan.files = self.tree_files(if kind == MergeKind::UpToDate {
                ours
            } else {
                Some(theirs)
            })?;
            return Ok(plan);
        }

        let our_files = self.tree_files(ours)?;
        self.three_way_plan(plan, &our_files, true)
    }

    /// Combine verified same-base file projections for a detached Change.
    /// This deliberately creates neither a merge draft nor an ordinary ref.
    pub(crate) fn merge_change_trees(
        &self,
        [base, left, right]: [(ObjectId, &Files); 3],
    ) -> io::Result<(ObjectId, usize)> {
        let plan = self.three_way_nodes(
            MergePlan {
                branch: "detached-combine".parse().map_err(io::Error::other)?,
                ours: Some(left.0),
                theirs: right.0,
                base: Some(base.0),
                kind: MergeKind::ThreeWay,
                files: Files::new(),
                synthesized: BTreeMap::new(),
                conflicts: Vec::new(),
            },
            left.1,
            merge_paths(base.1, left.1, right.1),
            false,
        )?;
        if let Some(first) = plan.conflicts.first() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                format!(
                    "cannot combine {} conflicting path(s); first: {} ({:?}); nothing was published",
                    plan.conflicts.len(),
                    first.path.as_str(),
                    first.kind
                ),
            ));
        }
        let changes = crate::transition::between(base.1, &plan.files)?.len();
        if changes == 0 {
            return Err(invalid("combined Changes have no net file changes"));
        }
        for (path, bytes) in &plan.synthesized {
            self.pool().put_blob_expected(
                bytes.as_slice(),
                bytes.len() as u64,
                plan.files[path].1,
            )?;
        }
        Ok((self.materialize_replayed_files(&plan.files)?, changes))
    }

    fn three_way_plan(
        &self,
        plan: MergePlan,
        our_files: &Files,
        allow_worktree_topology: bool,
    ) -> io::Result<MergePlan> {
        let base_files = self.tree_files(plan.base)?;
        let their_files = self.tree_files(Some(plan.theirs))?;
        self.three_way_nodes(
            plan,
            our_files,
            merge_paths(&base_files, our_files, &their_files),
            allow_worktree_topology,
        )
    }

    fn three_way_nodes<'a>(
        &self,
        mut plan: MergePlan,
        our_files: &Files,
        nodes: impl IntoIterator<Item = (&'a RepoPath, ThreeNodes)>,
        allow_worktree_topology: bool,
    ) -> io::Result<MergePlan> {
        let mut synthesized = 0;
        for (path, versions) in nodes {
            let (base, ours, theirs) = versions;
            if let Some(choice) = three_way(base, ours, theirs) {
                if let Some(node) = choice {
                    plan.files.insert(path.clone(), node);
                }
                continue;
            }
            match versions {
                (Some(base), Some(ours), Some(theirs)) => {
                    match self.combine_nodes(base, ours, theirs)? {
                        Ok((node, bytes)) => {
                            if let Some(bytes) = bytes {
                                synthesized += bytes.len();
                                if synthesized > MERGE_SYNTHESIS_LIMIT {
                                    return Err(invalid(
                                        "automatic merged content exceeds memory budget",
                                    ));
                                }
                                plan.synthesized.insert(path.clone(), bytes);
                            }
                            plan.files.insert(path.clone(), node);
                        }
                        Err(kind) => plan.conflicts.push(Conflict {
                            path: path.clone(),
                            kind,
                            base: Some(base),
                            ours: Some(ours),
                            theirs: Some(theirs),
                        }),
                    }
                }
                _ => plan.conflicts.push(Conflict {
                    path: path.clone(),
                    kind: if base.is_none() {
                        ConflictKind::BothAdded
                    } else {
                        ConflictKind::DeleteModify
                    },
                    base,
                    ours,
                    theirs,
                }),
            }
        }
        if plan.conflicts.is_empty() {
            let planner = if allow_worktree_topology {
                crate::transition::checkout_between
            } else {
                crate::transition::between
            };
            planner(our_files, &plan.files)?;
        }
        Ok(plan)
    }

    /// Prepare merge publication without rewriting working files. A
    /// zero-file ref advancement can complete in this metadata transaction.
    #[cfg(any(unix, windows))]
    pub fn prepare_merge(
        &self,
        target: &Revision,
        metadata: Option<(crate::format::Identity, Vec<u8>)>,
    ) -> io::Result<PreparedMerge> {
        self.prepare_planned_merge(self.plan_merge(target)?, metadata, None)
    }

    #[cfg(any(unix, windows))]
    pub fn start_merge(
        &self,
        target: &Revision,
        metadata: Option<(crate::format::Identity, Vec<u8>)>,
    ) -> io::Result<StartedMerge> {
        let plan = self.plan_merge(target)?;
        if plan.conflicts.is_empty() {
            Ok(StartedMerge::Ready(
                self.prepare_planned_merge(plan, metadata, None)?,
            ))
        } else {
            Ok(StartedMerge::Conflicted(self.record_merge_draft(&plan)?))
        }
    }

    #[cfg(any(unix, windows))]
    pub fn prepare_resolved_merge(
        &self,
        operation: uuid::Uuid,
        metadata: (crate::format::Identity, Vec<u8>),
    ) -> io::Result<PreparedMerge> {
        use crate::merge_state::Choice;
        let _lock = self.lock_worktree(true)?;
        let draft = self
            .pending_merge()?
            .filter(|d| d.operation == operation)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no matching merge draft"))?;
        if draft
            .conflicts
            .iter()
            .any(|c| c.choice.is_none() && c.custom.is_none())
        {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "merge still has unresolved paths",
            ));
        }
        let mut plan = self.plan_merge_pinned(draft.branch, Some(draft.ours), draft.theirs)?;
        if plan.base != Some(draft.base) || plan.conflicts.len() != draft.conflicts.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "merge draft differs from immutable input",
            ));
        }
        for (conflict, saved) in plan.conflicts.drain(..).zip(draft.conflicts) {
            if conflict != saved.conflict {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "merge draft contains different conflict data",
                ));
            }
            let pick = match saved.choice {
                Some(Choice::Ours) => conflict.ours,
                Some(Choice::Theirs) => conflict.theirs,
                Some(Choice::Base) => conflict.base,
                None => saved.custom,
            };
            if let Some(node) = pick {
                plan.files.insert(conflict.path, node);
            }
        }
        crate::transition::checkout_between(&self.tree_files(plan.ours)?, &plan.files)?;
        self.prepare_planned_merge(plan, Some(metadata), Some(operation))
    }

    #[cfg(any(unix, windows))]
    fn prepare_planned_merge(
        &self,
        plan: MergePlan,
        metadata: Option<(crate::format::Identity, Vec<u8>)>,
        draft: Option<uuid::Uuid>,
    ) -> io::Result<PreparedMerge> {
        if !plan.conflicts.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                format!("merge has {} unresolved path(s)", plan.conflicts.len()),
            ));
        }
        let result = match plan.kind {
            MergeKind::UpToDate => {
                return Ok(PreparedMerge {
                    kind: plan.kind,
                    resulting_commit: plan
                        .ours
                        .ok_or_else(|| invalid("active branch has no commit"))?,
                    operation: None,
                });
            }
            MergeKind::FastForward => plan.theirs,
            MergeKind::ThreeWay => {
                let (author, message) = metadata.ok_or_else(|| {
                    invalid("a three-way merge needs author identity and a message")
                })?;
                if author.name.is_empty() || author.email.is_empty() || message.is_empty() {
                    return Err(invalid(
                        "a three-way merge needs author identity and a message",
                    ));
                }
                for (path, bytes) in &plan.synthesized {
                    if self.pool().put_blob(bytes.as_slice(), bytes.len() as u64)?
                        != plan.files[path].1
                    {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "merge blob differs from promised identity",
                        ));
                    }
                }
                let root = self.materialize_files(&plan.files)?;
                let old = plan
                    .ours
                    .ok_or_else(|| invalid("active branch has no commit"))?;
                self.pool()
                    .put_metadata(&crate::format::MetadataObject::Commit(
                        crate::format::Commit {
                            git_witness: None,
                            root,
                            parents: vec![old, plan.theirs],
                            committer: author.clone(),
                            author,
                            message,
                        },
                    ))?
            }
        };
        let operation = if let Some(draft) = draft {
            self.record_advance_locked(&plan.branch, plan.ours, result, Some(draft), None)?
        } else {
            self.record_advance_intent(&plan.branch, plan.ours, result)?
        };
        Ok(PreparedMerge {
            kind: plan.kind,
            resulting_commit: result,
            operation: Some(operation),
        })
    }

    fn combine_nodes(&self, base: Node, ours: Node, theirs: Node) -> io::Result<Combined> {
        if [base.0, ours.0, theirs.0]
            .into_iter()
            .any(|mode| !matches!(mode, Mode::File | Mode::Executable))
        {
            return Ok(Err(ConflictKind::FileType));
        }
        let Some(mode) = three_way(base.0, ours.0, theirs.0) else {
            return Ok(Err(ConflictKind::FileType));
        };
        if let Some(id) = three_way(base.1, ours.1, theirs.1) {
            return Ok(Ok(((mode, id), None)));
        }
        let (a, b, c) = (
            self.content(base.1)?,
            self.content(ours.1)?,
            self.content(theirs.1)?,
        );
        if let (Some(a), Some(b), Some(c)) = (a, b, c) {
            if let Some(merged) = combine_text(&a, &b, &c) {
                return Ok(Ok(((mode, blob_id(&merged)), Some(merged))));
            }
        }
        Ok(Err(ConflictKind::OverlappingContent))
    }
}

fn three_way<T: Copy + Eq>(base: T, ours: T, theirs: T) -> Option<T> {
    if ours == theirs || theirs == base {
        Some(ours)
    } else if ours == base {
        Some(theirs)
    } else {
        None
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Hunk {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) replacement: Vec<String>,
}

pub(crate) fn hunks(base: &[u8], target: &[u8]) -> Option<Vec<Hunk>> {
    let diff = compare_lines(Some(base), Some(target), true);
    if diff.kind != TextKind::Text || diff.edits_omitted {
        return None;
    }
    let (mut old, mut new) = (0usize, 0usize);
    let mut result = Vec::new();
    let mut hunk: Option<Hunk> = None;
    for edit in diff.edits {
        let gap = edit.line.checked_sub(1)?.checked_sub(match edit.kind {
            EditKind::Add => new,
            EditKind::Remove => old,
        })?;
        if gap != 0 {
            result.extend(hunk.take());
            old += gap;
            new += gap;
        }
        let current = hunk.get_or_insert_with(|| Hunk {
            start: old,
            end: old,
            replacement: Vec::new(),
        });
        match edit.kind {
            EditKind::Remove => {
                old += 1;
                current.end = old;
            }
            EditKind::Add => {
                new += 1;
                current.replacement.push(edit.text);
            }
        }
    }
    result.extend(hunk);
    Some(result)
}

pub(crate) fn combine_text(base: &[u8], ours: &[u8], theirs: &[u8]) -> Option<Vec<u8>> {
    let mut left = hunks(base, ours)?.into_iter().peekable();
    let mut right = hunks(base, theirs)?.into_iter().peekable();
    let lines: Vec<_> = std::str::from_utf8(base)
        .ok()?
        .split_inclusive('\n')
        .collect();
    let mut out = Vec::new();
    let mut cursor = 0;
    while left.peek().is_some() || right.peek().is_some() {
        let hunk = match (left.peek(), right.peek()) {
            (Some(a), Some(b)) if a == b => {
                right.next();
                left.next()?
            }
            (Some(a), Some(b)) if strictly_before(a, b) => left.next()?,
            (Some(a), Some(b)) if strictly_before(b, a) => right.next()?,
            (Some(_), Some(_)) => return None,
            (Some(_), None) => left.next()?,
            (None, Some(_)) => right.next()?,
            (None, None) => break,
        };
        for line in lines.get(cursor..hunk.start)? {
            out.extend_from_slice(line.as_bytes());
        }
        for line in &hunk.replacement {
            out.extend_from_slice(line.as_bytes());
        }
        cursor = hunk.end;
    }
    for line in lines.get(cursor..)? {
        out.extend_from_slice(line.as_bytes());
    }
    Some(out)
}

fn strictly_before(a: &Hunk, b: &Hunk) -> bool {
    a.end < b.start || (a.end == b.start && a.start != a.end && b.start != b.end)
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_merge_combines_disjoint_edits_without_touching_other_bytes() {
        assert_eq!(
            combine_text(
                b"a\nb\nc\nd\nlast",
                b"A\nb\nc\nd\nlast",
                b"a\nb\nc\nD\nlast"
            ),
            Some(b"A\nb\nc\nD\nlast".to_vec())
        );
        assert_eq!(
            combine_text(
                b"a\nb\nc\nd\nlast",
                b"a\nc\nd\nlast",
                b"a\nb\nc\nd\nlast\nplus\n"
            ),
            Some(b"a\nc\nd\nlast\nplus\n".to_vec())
        );
        assert_eq!(
            combine_text(b"a\nb\nc\nd\n", b"a\nB\nc\nD\n", b"a\nB\nc\nd\n"),
            Some(b"a\nB\nc\nD\n".to_vec())
        );
    }

    #[test]
    fn divergent_insertions_overlap_and_binary_never_text_merges() {
        assert!(combine_text(b"a\n", b"b\na\n", b"c\na\n").is_none());
        assert!(combine_text(b"a\nb\n", b"a\nB\n", b"a\nC\n").is_none());
        assert!(combine_text(b"a\0b", b"c\0b", b"a\0d").is_none());
    }
}

#[cfg(test)]
mod merge_scan_tests {
    use super::*;
    use std::{hint::black_box, time::Instant};

    fn node(repo: &Repository, bytes: &[u8]) -> Node {
        (
            Mode::File,
            repo.pool().put_blob(bytes, bytes.len() as u64).unwrap(),
        )
    }

    fn seed() -> MergePlan {
        MergePlan {
            branch: "main".parse().unwrap(),
            ours: None,
            theirs: ObjectId([0; 32]),
            base: None,
            kind: MergeKind::ThreeWay,
            files: Files::new(),
            synthesized: BTreeMap::new(),
            conflicts: Vec::new(),
        }
    }

    fn legacy(repo: &Repository, base: &Files, ours: &Files, theirs: &Files) -> MergePlan {
        let paths: BTreeSet<_> = base
            .keys()
            .chain(ours.keys())
            .chain(theirs.keys())
            .collect();
        repo.three_way_nodes(
            seed(),
            ours,
            paths.into_iter().map(|path| {
                (
                    path,
                    (
                        base.get(path).copied(),
                        ours.get(path).copied(),
                        theirs.get(path).copied(),
                    ),
                )
            }),
            false,
        )
        .unwrap()
    }
    fn invoke(repo: &Repository, base: &Files, ours: &Files, theirs: &Files) -> MergePlan {
        repo.three_way_nodes(seed(), ours, merge_paths(base, ours, theirs), false)
            .unwrap()
    }

    fn exact(before: &MergePlan, after: &MergePlan) {
        assert_eq!(before.files, after.files);
        assert_eq!(before.conflicts, after.conflicts);
        assert_eq!(before.synthesized, after.synthesized);
    }

    #[test]
    fn ordered_merge_matches_reference_for_disjoint_paths_modes_and_content_conflicts() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = Repository::initialize(tmp.path()).unwrap();
        let old = node(&repo, b"first\nsecond\nthird\n");
        let a = node(&repo, b"left\nsecond\nthird\n");
        let b = node(&repo, b"right\nsecond\nthird\n");
        let c = node(&repo, b"first\nsecond\nlast\n");
        let rows = |items: &[(&str, Node)]| {
            items
                .iter()
                .map(|(path, node)| (path.parse().unwrap(), *node))
                .collect::<Files>()
        };
        let base = rows(&[("a", old), ("b", old), ("c", old), ("gone", old)]);
        let ours = rows(&[
            ("a", a),
            ("b", a),
            ("c", (Mode::Executable, old.1)),
            ("left", a),
        ]);
        let theirs = rows(&[("a", b), ("b", c), ("c", c), ("gone", b), ("right", c)]);
        let result = invoke(&repo, &base, &ours, &theirs);
        exact(&legacy(&repo, &base, &ours, &theirs), &result);
        assert_eq!(
            result
                .conflicts
                .iter()
                .map(|c| c.path.as_str())
                .collect::<Vec<_>>(),
            ["a", "gone"]
        );
        assert_eq!(result.synthesized["b"], b"left\nsecond\nlast\n");
        assert_eq!(result.files["c"].0, Mode::Executable);
    }

    #[test]
    #[ignore = "ordered Project replay and immutable merge planner A/B"]
    fn ordered_merge_comparison() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = Repository::initialize(tmp.path()).unwrap();
        let old = node(&repo, b"first\nsecond\nthird\n");
        let a = node(&repo, b"left\nsecond\nthird\n");
        let b = node(&repo, b"first\nsecond\nright\n");
        let base: Files = (0..32_768usize)
            .map(|i| {
                (
                    format!("src/deep/group-{}/data-{i:05}", i / 64)
                        .parse()
                        .unwrap(),
                    old,
                )
            })
            .collect();
        for changed in [false, true] {
            let mut ours = base.clone();
            let mut theirs = base.clone();
            if changed {
                for (_, entry) in ours.iter_mut().step_by(128) {
                    *entry = a;
                }
                for (_, entry) in theirs.iter_mut().skip(64).step_by(128) {
                    *entry = b;
                }
            }
            let reference = legacy(&repo, &base, &ours, &theirs);
            for n in 0..8 {
                let measure = |stock| {
                    let t = Instant::now();
                    let v = black_box(if stock {
                        legacy(&repo, &base, &ours, &theirs)
                    } else {
                        invoke(&repo, &base, &ours, &theirs)
                    });
                    let us = t.elapsed().as_micros();
                    exact(&reference, &v);
                    us
                };
                let (a, b) = if n % 2 == 0 {
                    (measure(true), measure(false))
                } else {
                    let b = measure(false);
                    (measure(true), b)
                };
                println!("{changed},{n},{},{a},{b}", base.len());
            }
        }
    }
}
