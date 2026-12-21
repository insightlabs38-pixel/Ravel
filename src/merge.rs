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
pub(crate) const MERGE_SYNTHESIS_LIMIT: usize = 32 << 20;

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

/// Infer a move only from a unique removed and added ordinary path with
/// the same exact Blob. Similar-looking files, and duplicate content
/// among candidates, never acquire another path's edits by inference.
fn exact_moves(base: &Files, side: &Files) -> BTreeMap<RepoPath, RepoPath> {
    let present = |node: Node| matches!(node.0, Mode::File | Mode::Executable);
    let mut by_blob = BTreeMap::<ObjectId, [Vec<&RepoPath>; 2]>::new();
    for (path, before, after) in crate::transition::ordered_files(base, side) {
        match (before, after) {
            (Some(old), None) if present(old) => by_blob.entry(old.1).or_default()[0].push(path),
            (None, Some(new)) if present(new) => by_blob.entry(new.1).or_default()[1].push(path),
            _ => {}
        }
    }
    by_blob
        .into_values()
        .filter_map(|[from, to]| match (from.as_slice(), to.as_slice()) {
            ([from], [to]) => Some(((*from).clone(), (*to).clone())),
            _ => None,
        })
        .collect()
}

/// Only a completely relocated directory supplies evidence for moving a
/// new file from the opposite Change. Each base leaf must independently
/// witness an exact, suffix-preserving move; no similarity score is used.
fn exact_directory_additions(
    base: &Files,
    moving: &Files,
    added: &Files,
    moves: &BTreeMap<RepoPath, RepoPath>,
    added_moves: &BTreeMap<RepoPath, RepoPath>,
) -> io::Result<Vec<(RepoPath, RepoPath)>> {
    if moves.len() < 2 {
        return Ok(Vec::new());
    }
    fn under<'a>(files: &'a Files, prefix: &'a str) -> impl Iterator<Item = &'a RepoPath> {
        files
            .range::<str, _>((
                std::ops::Bound::Included(prefix),
                std::ops::Bound::Unbounded,
            ))
            .map(|(p, _)| p)
            .take_while(move |p| p.as_str().starts_with(prefix))
    }
    fn occupied(files: &Files, path: &str) -> bool {
        files.contains_key(path)
            || path
                .match_indices('/')
                .any(|(i, _)| files.contains_key(&path[..i]))
            || under(files, &format!("{path}/")).next().is_some()
    }

    let new_paths: Vec<_> = ordered_files(base, added)
        .filter_map(|(path, before, after)| {
            before
                .is_none()
                .then_some(after)
                .flatten()
                .map(|node| (path, node))
        })
        .collect();
    if new_paths.is_empty() {
        return Ok(Vec::new());
    }
    let relevant: BTreeSet<_> = new_paths
        .iter()
        .flat_map(|(path, _)| {
            let raw = path.as_str();
            raw.match_indices('/').map(move |(i, _)| &raw[..i])
        })
        .collect();
    let mut counts = BTreeMap::<(&str, &str), usize>::new();
    for (from, to) in moves {
        let from = from.as_str();
        let to = to.as_str();
        for (i, _) in from.rmatch_indices('/') {
            let suffix = &from[i..];
            let Some(target) = to.strip_suffix(suffix) else {
                break;
            };
            let source = &from[..i];
            if relevant.contains(source)
                && !target.is_empty()
                && target != source
                && !target
                    .strip_prefix(source)
                    .is_some_and(|s| s.starts_with('/'))
                && !source
                    .strip_prefix(target)
                    .is_some_and(|s| s.starts_with('/'))
            {
                *counts.entry((source, target)).or_default() += 1;
            }
        }
    }
    let mut inferred = BTreeMap::new();
    for ((from, to), count) in counts {
        if count >= 2
            && !occupied(moving, from)
            && !occupied(base, to)
            && under(base, &format!("{from}/")).take(count + 1).count() == count
        {
            inferred.insert(from, to);
        }
    }
    if inferred.is_empty() {
        return Ok(Vec::new());
    }
    let move_targets: BTreeSet<_> = added_moves.values().collect();
    let mut additions = Vec::new();
    let mut destinations = BTreeSet::new();
    for (path, node) in new_paths {
        let raw = path.as_str();
        let Some((prefix, suffix)) = raw
            .rmatch_indices('/')
            .find_map(|(i, _)| inferred.get(&raw[..i]).map(|prefix| (*prefix, &raw[i..])))
        else {
            continue;
        };
        let to: RepoPath = format!("{prefix}{suffix}")
            .parse()
            .map_err(io::Error::other)?;
        if !matches!(node.0, Mode::File | Mode::Executable)
            || move_targets.contains(path)
            || occupied(moving, to.as_str())
            || occupied(added, to.as_str())
            || !destinations.insert(to.clone())
        {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                format!(
                    "cannot carry {} to {} across an exact directory move; nothing was published",
                    path.as_str(),
                    to.as_str()
                ),
            ));
        }
        additions.push((path.clone(), to));
    }
    Ok(additions)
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
    /// The merge bases disagree about this path and no common history
    /// settles it. Only an exact side or an edited resolution can resolve it.
    AmbiguousBase = 5,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Conflict {
    pub path: RepoPath,
    pub kind: ConflictKind,
    pub base: Option<Node>,
    pub ours: Option<Node>,
    pub theirs: Option<Node>,
}

#[derive(Debug, Serialize)]
pub struct ExactRename {
    pub side: &'static str,
    pub from: String,
    pub to: String,
}

#[derive(Clone, Copy, Default)]
struct MergePlacement<'a> {
    allow_topology: bool,
    carry_directory_additions: bool,
    pending: Option<&'a BTreeMap<ObjectId, Vec<u8>>>,
}

struct ReplaySeed {
    branch: BranchName,
    ours: Option<ObjectId>,
    theirs: ObjectId,
    base: Option<ObjectId>,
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
    pub exact_renames: Vec<ExactRename>,
    /// Present only when the inputs have several maximal common ancestors.
    pub virtual_base: Option<Box<VirtualBase>>,
}

/// A deterministic, unpublished merge of several maximal common ancestors.
/// Paths on which those ancestors disagree irreconcilably are kept
/// ambiguous instead of being given invented content or conflict markers.
#[derive(Clone, Debug)]
pub struct VirtualBase {
    /// The real merge bases, sorted by identity.
    pub bases: Vec<ObjectId>,
    pub files: Files,
    /// Synthesized base Blobs that may not exist in the pool yet.
    pub content: BTreeMap<ObjectId, Vec<u8>>,
    pub ambiguous: BTreeSet<RepoPath>,
    /// Exact identity of the virtual Commit that would describe this base.
    pub id: ObjectId,
    pub root: ObjectId,
    commit: Option<crate::format::Commit>,
}

impl Default for VirtualBase {
    fn default() -> Self {
        Self {
            bases: Vec::new(),
            files: Files::new(),
            content: BTreeMap::new(),
            ambiguous: BTreeSet::new(),
            id: ObjectId([0; 32]),
            root: ObjectId([0; 32]),
            commit: None,
        }
    }
}

const VIRTUAL_DEPTH: usize = 8;
const VIRTUAL_BASES: usize = 16;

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
        self.replay_on_files(
            ReplaySeed {
                branch,
                ours,
                theirs,
                base,
            },
            &before,
            MergePlacement::default(),
        )
    }

    /// Use the ordinary three-way planner against an unpublished prior
    /// replay's files. The overlay has no authority to publish anything.
    pub(crate) fn plan_replay_after_preview(
        &self,
        theirs: ObjectId,
        base: Option<ObjectId>,
        before: &Files,
        pending: &BTreeMap<ObjectId, Vec<u8>>,
    ) -> io::Result<CherryPickPlan> {
        self.replay_on_files(
            ReplaySeed {
                branch: "backport-series".parse().map_err(io::Error::other)?,
                ours: None,
                theirs,
                base,
            },
            before,
            MergePlacement {
                pending: Some(pending),
                ..MergePlacement::default()
            },
        )
    }

    fn replay_on_files(
        &self,
        seed: ReplaySeed,
        before: &Files,
        placement: MergePlacement<'_>,
    ) -> io::Result<CherryPickPlan> {
        let plan = self.three_way_plan(
            MergePlan {
                branch: seed.branch,
                ours: seed.ours,
                theirs: seed.theirs,
                base: seed.base,
                kind: MergeKind::ThreeWay,
                files: Files::new(),
                synthesized: BTreeMap::new(),
                conflicts: Vec::new(),
                exact_renames: Vec::new(),
                virtual_base: None,
            },
            before,
            placement,
        )?;
        let unresolved: BTreeSet<_> = plan
            .conflicts
            .iter()
            .map(|conflict| &conflict.path)
            .collect();
        let changed = ordered_files(before, &plan.files)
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
        let empty = crate::transition::worktree_between(&self.tree_files(plan.ours)?, &plan.files)?
            .is_empty();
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
        let mut virtual_base = None;
        let base = match ours {
            None => None,
            Some(left) => match self.commit_merge_bases(left, theirs)?.as_slice() {
                [base] => Some(*base),
                [] => return Err(invalid("cannot merge unrelated histories")),
                bases => {
                    let merged = self.virtual_merge_base(bases, 0)?;
                    let id = merged.id;
                    virtual_base = Some(Box::new(merged));
                    Some(id)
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
            exact_renames: Vec::new(),
            virtual_base,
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
        self.three_way_plan(
            plan,
            &our_files,
            MergePlacement {
                allow_topology: true,
                ..MergePlacement::default()
            },
        )
    }

    /// Combine verified same-base file projections for a detached Change.
    /// This deliberately creates neither a merge draft nor an ordinary ref.
    pub(crate) fn merge_change_trees(
        &self,
        [base, left, right]: [(ObjectId, &Files); 3],
    ) -> io::Result<(ObjectId, usize)> {
        let plan = self.plan_exact_moves(
            MergePlan {
                branch: "detached-combine".parse().map_err(io::Error::other)?,
                ours: Some(left.0),
                theirs: right.0,
                base: Some(base.0),
                kind: MergeKind::ThreeWay,
                files: Files::new(),
                synthesized: BTreeMap::new(),
                conflicts: Vec::new(),
                exact_renames: Vec::new(),
                virtual_base: None,
            },
            std::borrow::Cow::Borrowed(base.1),
            left.1,
            std::borrow::Cow::Borrowed(right.1),
            MergePlacement {
                carry_directory_additions: true,
                ..MergePlacement::default()
            },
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
        let changes = crate::transition::worktree_between(base.1, &plan.files)?.len();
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
        placement: MergePlacement<'_>,
    ) -> io::Result<MergePlan> {
        let base_files = match &plan.virtual_base {
            Some(merged) => merged.files.clone(),
            None => self.tree_files(plan.base)?,
        };
        let their_files = self.tree_files(Some(plan.theirs))?;
        if plan.virtual_base.is_some() {
            return self.three_way_nodes(
                plan,
                our_files,
                merge_paths(&base_files, our_files, &their_files),
                placement,
            );
        }
        self.plan_exact_moves(
            plan,
            std::borrow::Cow::Owned(base_files),
            our_files,
            std::borrow::Cow::Owned(their_files),
            placement,
        )
    }

    /// Use the same exact move rule for native merges, replay, and detached
    /// Change combinations. Borrow preverified projections until a real
    /// move requires rewriting the merge view.
    fn plan_exact_moves(
        &self,
        plan: MergePlan,
        base_files: std::borrow::Cow<'_, Files>,
        our_files: &Files,
        their_files: std::borrow::Cow<'_, Files>,
        placement: MergePlacement<'_>,
    ) -> io::Result<MergePlan> {
        let ours_moved = exact_moves(&base_files, our_files);
        let theirs_moved = exact_moves(&base_files, &their_files);
        if ours_moved.is_empty() && theirs_moved.is_empty() {
            return self.three_way_nodes(
                plan,
                our_files,
                merge_paths(&base_files, our_files, &their_files),
                placement,
            );
        }
        let mut base = base_files.into_owned();
        let mut ours = our_files.clone();
        let mut theirs = their_files.into_owned();
        // A detached combination is new immutable history. Historical
        // replay and workspace merge retain their prior interpretation.
        if placement.carry_directory_additions {
            let added_by_them =
                exact_directory_additions(&base, &ours, &theirs, &ours_moved, &theirs_moved)?;
            let added_by_us =
                exact_directory_additions(&base, &theirs, &ours, &theirs_moved, &ours_moved)?;
            for (added, files) in [(added_by_them, &mut theirs), (added_by_us, &mut ours)] {
                for (from, to) in added {
                    let content = files.remove(&from).ok_or_else(|| {
                        invalid("directory addition no longer matches its merge projection")
                    })?;
                    files.insert(to, content);
                }
            }
        }
        let mut renames = Vec::new();
        let mut forced = BTreeMap::new();
        // Determine all conflicts against the original observations before
        // changing any path in the working merge projection.
        for (side, moves, opposite, other) in [
            ("ours", &ours_moved, &theirs_moved, &theirs),
            ("theirs", &theirs_moved, &ours_moved, &ours),
        ] {
            for (from, to) in moves {
                if other.contains_key(to) {
                    continue;
                }
                let deletes_or_diverges = !other.contains_key(from)
                    || opposite.get(from).is_some_and(|target| target != to);
                if deletes_or_diverges {
                    let conflict = Conflict {
                        path: to.clone(),
                        kind: ConflictKind::DeleteModify,
                        base: base.get(from).copied(),
                        ours: ours.get(to).copied(),
                        theirs: theirs.get(to).copied(),
                    };
                    forced.insert(to.clone(), conflict);
                    renames.push(ExactRename {
                        side,
                        from: from.as_str().to_owned(),
                        to: to.as_str().to_owned(),
                    });
                }
            }
        }
        for (side, moves, opposite, other) in [
            ("ours", &ours_moved, &theirs_moved, &mut theirs),
            ("theirs", &theirs_moved, &ours_moved, &mut ours),
        ] {
            for (from, to) in moves {
                if forced.contains_key(to)
                    || opposite.contains_key(from)
                    || other.contains_key(to)
                    || !other.contains_key(from)
                {
                    continue;
                }
                let (Some(original), Some(counterpart)) = (base.remove(from), other.remove(from))
                else {
                    return Err(invalid(
                        "exact rename no longer matches its base projection",
                    ));
                };
                base.insert(to.clone(), original);
                other.insert(to.clone(), counterpart);
                renames.push(ExactRename {
                    side,
                    from: from.as_str().to_owned(),
                    to: to.as_str().to_owned(),
                });
            }
        }
        for path in forced.keys() {
            ours.remove(path);
            theirs.remove(path);
        }
        // Forced conflicts are part of validation, not appended after a
        // planner has already decided that all conflicts were resolved.
        let mut plan =
            self.merge_nodes(plan, merge_paths(&base, &ours, &theirs), placement.pending)?;
        plan.conflicts.extend(forced.into_values());
        plan.conflicts
            .sort_by(|left, right| left.path.cmp(&right.path));
        plan.exact_renames = renames;
        if plan.conflicts.is_empty() {
            let planner = if placement.allow_topology {
                crate::transition::checkout_between
            } else {
                crate::transition::worktree_between
            };
            planner(our_files, &plan.files)?;
        }
        Ok(plan)
    }

    fn three_way_nodes<'a>(
        &self,
        plan: MergePlan,
        our_files: &Files,
        nodes: impl IntoIterator<Item = (&'a RepoPath, ThreeNodes)>,
        placement: MergePlacement<'_>,
    ) -> io::Result<MergePlan> {
        let plan = self.merge_nodes(plan, nodes, placement.pending)?;
        if plan.conflicts.is_empty() {
            let planner = if placement.allow_topology {
                crate::transition::checkout_between
            } else {
                crate::transition::worktree_between
            };
            planner(our_files, &plan.files)?;
        }
        Ok(plan)
    }

    /// Decide every path independently. Content and modes come from the
    /// pool, or from an unpublished virtual base when one is attached.
    fn merge_nodes<'a>(
        &self,
        mut plan: MergePlan,
        nodes: impl IntoIterator<Item = (&'a RepoPath, ThreeNodes)>,
        pending: Option<&BTreeMap<ObjectId, Vec<u8>>>,
    ) -> io::Result<MergePlan> {
        let virtual_base = plan.virtual_base.take();
        let (overlay, ambiguous) = match &virtual_base {
            Some(merged) => (Some(&merged.content), Some(&merged.ambiguous)),
            None => (pending, None),
        };
        let mut synthesized = 0;
        for (path, versions) in nodes {
            let (base, ours, theirs) = versions;
            if ambiguous.is_some_and(|set| set.contains(path)) {
                // No common version exists. Agreement is the only safe
                // automatic outcome; anything else stays explicit.
                if ours == theirs {
                    if let Some(node) = ours {
                        plan.files.insert(path.clone(), node);
                    }
                } else {
                    plan.conflicts.push(Conflict {
                        path: path.clone(),
                        kind: ConflictKind::AmbiguousBase,
                        base: None,
                        ours,
                        theirs,
                    });
                }
                continue;
            }
            if let Some(choice) = three_way(base, ours, theirs) {
                if let Some(node) = choice {
                    plan.files.insert(path.clone(), node);
                }
                continue;
            }
            match versions {
                (Some(base), Some(ours), Some(theirs)) => {
                    match self.combine_nodes(base, ours, theirs, overlay)? {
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
        plan.virtual_base = virtual_base;
        Ok(plan)
    }

    /// Merge several maximal common ancestors into one deterministic base.
    /// Each pairwise step uses its own (possibly virtual) common ancestry,
    /// as in a recursive merge, but disagreement becomes explicit ambiguity
    /// rather than conflict-marker text inside a base.
    pub(crate) fn virtual_merge_base(
        &self,
        bases: &[ObjectId],
        depth: usize,
    ) -> io::Result<VirtualBase> {
        if depth >= VIRTUAL_DEPTH || bases.len() > VIRTUAL_BASES || bases.is_empty() {
            return Err(invalid(
                "merge bases exceed the recursive merge budget; no changes made",
            ));
        }
        let mut bases = bases.to_vec();
        bases.sort_unstable();
        bases.dedup();
        let mut acc = VirtualBase {
            bases: vec![bases[0]],
            files: self.tree_files(Some(bases[0]))?,
            id: bases[0],
            ..VirtualBase::default()
        };
        for &next in &bases[1..] {
            let inner = match self.commit_set_merge_bases(&acc.bases, &[next])?.as_slice() {
                [] => VirtualBase::default(),
                [one] => VirtualBase {
                    bases: vec![*one],
                    files: self.tree_files(Some(*one))?,
                    id: *one,
                    ..VirtualBase::default()
                },
                many => self.virtual_merge_base(many, depth + 1)?,
            };
            let inner_files = inner.files.clone();
            let mut inherited = inner.content.clone();
            let next_files = self.tree_files(Some(next))?;
            let step = self.merge_nodes(
                MergePlan {
                    branch: "virtual-base".parse().map_err(io::Error::other)?,
                    ours: Some(acc.id),
                    theirs: next,
                    base: Some(inner.id),
                    kind: MergeKind::ThreeWay,
                    files: Files::new(),
                    synthesized: BTreeMap::new(),
                    conflicts: Vec::new(),
                    exact_renames: Vec::new(),
                    virtual_base: Some(Box::new(inner)),
                },
                merge_paths(&inner_files, &acc.files, &next_files),
                None,
            )?;
            let mut ambiguous = std::mem::take(&mut acc.ambiguous);
            ambiguous.extend(step.conflicts.into_iter().map(|c| c.path));
            let mut files = step.files;
            for path in &ambiguous {
                files.remove(path);
            }
            isolate_collisions(&mut files, &mut ambiguous);
            inherited.append(&mut acc.content);
            for (path, bytes) in step.synthesized {
                if let Some(&(_, id)) = files.get(&path) {
                    inherited.insert(id, bytes);
                }
            }
            let used: BTreeSet<_> = files.values().map(|&(_, id)| id).collect();
            inherited.retain(|id, _| used.contains(id));
            acc.bases.push(next);
            acc.bases.sort_unstable();
            acc.files = files;
            acc.content = inherited;
            acc.ambiguous = ambiguous;
            let (root, commit) = virtual_commit(&acc)?;
            acc.root = root;
            acc.id = crate::format::MetadataObject::Commit(commit.clone())
                .id()
                .map_err(io::Error::other)?;
            acc.commit = Some(commit);
        }
        Ok(acc)
    }

    /// Blob bytes for text merging, or `None` above the merge size limit.
    pub(crate) fn merge_content(&self, id: ObjectId) -> io::Result<Option<Vec<u8>>> {
        struct Bounded(Vec<u8>, bool);
        impl io::Write for Bounded {
            fn write(&mut self, input: &[u8]) -> io::Result<usize> {
                if !self.1 {
                    if input.len() > MERGE_TEXT_LIMIT - self.0.len() {
                        self.1 = true;
                        self.0 = Vec::new();
                    } else {
                        self.0.extend_from_slice(input);
                    }
                }
                Ok(input.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let mut buf = Bounded(Vec::new(), false);
        self.pool().copy_blob(id, &mut buf)?;
        Ok((!buf.1).then_some(buf.0))
    }

    /// Store an unpublished virtual base, and check that the stored objects
    /// have exactly the identities promised by planning.
    pub(crate) fn persist_virtual_base(&self, merged: &VirtualBase) -> io::Result<()> {
        let Some(commit) = &merged.commit else {
            return Err(invalid("virtual merge base has no Commit description"));
        };
        for (id, bytes) in &merged.content {
            self.pool()
                .put_blob_expected(bytes.as_slice(), bytes.len() as u64, *id)?;
        }
        if self.materialize_files(&merged.files)? != merged.root
            || self
                .pool()
                .put_metadata(&crate::format::MetadataObject::Commit(commit.clone()))?
                != merged.id
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "virtual merge base differs from its planned identity",
            ));
        }
        Ok(())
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

    /// Resolve exact tips without using the owner's active branch or worktree.
    /// A clean result becomes immutable history; no repository intent is created.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    pub(crate) fn merge_workspace_heads(
        &self,
        published: ObjectId,
        checkout: ObjectId,
        author: crate::format::Identity,
    ) -> io::Result<ObjectId> {
        let branch = "detached-workspace".parse().map_err(io::Error::other)?;
        let plan = self.plan_merge_pinned(branch, Some(published), checkout)?;
        if let Some(first) = plan.conflicts.first() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                format!(
                    "{} conflicting path(s); first: {} ({:?})",
                    plan.conflicts.len(),
                    first.path.as_str().escape_debug(),
                    first.kind
                ),
            ));
        }
        match plan.kind {
            MergeKind::UpToDate => Ok(published),
            MergeKind::FastForward => Ok(checkout),
            MergeKind::ThreeWay => self.write_merge_commit(
                &plan,
                author,
                b"Reconcile independent Project Workspace history".to_vec(),
            ),
        }
    }

    #[cfg(any(unix, windows))]
    fn write_merge_commit(
        &self,
        plan: &MergePlan,
        author: crate::format::Identity,
        message: Vec<u8>,
    ) -> io::Result<ObjectId> {
        if author.name.is_empty() || author.email.is_empty() || message.is_empty() {
            return Err(invalid(
                "a three-way merge needs author identity and a message",
            ));
        }
        for (path, bytes) in &plan.synthesized {
            if self.pool().put_blob(bytes.as_slice(), bytes.len() as u64)? != plan.files[path].1 {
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
            ))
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
                self.write_merge_commit(&plan, author, message)?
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

    fn combine_nodes(
        &self,
        base: Node,
        ours: Node,
        theirs: Node,
        overlay: Option<&BTreeMap<ObjectId, Vec<u8>>>,
    ) -> io::Result<Combined> {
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
        let content = |id: ObjectId| match overlay.and_then(|known| known.get(&id)) {
            Some(bytes) => Ok((bytes.len() <= MERGE_TEXT_LIMIT).then(|| bytes.clone())),
            None => self.merge_content(id),
        };
        let (a, b, c) = (content(base.1)?, content(ours.1)?, content(theirs.1)?);
        if let (Some(a), Some(b), Some(c)) = (a, b, c) {
            if let Some(merged) = combine_text(&a, &b, &c) {
                return Ok(Ok(((mode, blob_id(&merged)), Some(merged))));
            }
        }
        Ok(Err(ConflictKind::OverlappingContent))
    }
}

/// A virtual base is a tree projection; a file cannot also be a directory.
/// Every path involved in such a collision becomes ambiguous.
fn isolate_collisions(files: &mut Files, ambiguous: &mut BTreeSet<RepoPath>) {
    let mut colliding = BTreeSet::new();
    for path in files.keys() {
        let text = path.as_str();
        for (at, _) in text.match_indices('/') {
            if let Ok(parent) = text[..at].parse::<RepoPath>() {
                if files.contains_key(&parent) {
                    colliding.insert(parent);
                    colliding.insert(path.clone());
                }
            }
        }
    }
    for path in colliding {
        files.remove(&path);
        ambiguous.insert(path);
    }
}

/// Identify the canonical native tree without installing it.
pub(crate) fn projected_tree_id(files: &Files) -> io::Result<ObjectId> {
    use crate::format::{MetadataObject, TreeEntry};
    #[derive(Default)]
    struct Dir(BTreeMap<Vec<u8>, Result<Node, Dir>>);
    fn id(dir: &Dir) -> io::Result<ObjectId> {
        let mut entries = Vec::with_capacity(dir.0.len());
        for (name, node) in &dir.0 {
            let (mode, child) = match node {
                Ok(node) => *node,
                Err(sub) => (Mode::Directory, id(sub)?),
            };
            entries.push(TreeEntry {
                name: name.clone(),
                mode,
                child,
            });
        }
        MetadataObject::Tree(entries).id().map_err(io::Error::other)
    }
    let mut top = Dir::default();
    for (path, node) in files {
        let mut parts = path.as_str().split('/').peekable();
        let mut dir = &mut top;
        while let Some(part) = parts.next() {
            let name = part.as_bytes().to_vec();
            if parts.peek().is_none() {
                dir.0.insert(name, Ok(*node));
                break;
            }
            dir = match dir.0.entry(name).or_insert_with(|| Err(Dir::default())) {
                Err(sub) => sub,
                Ok(_) => return Err(invalid("unpublished tree path collision")),
            };
        }
    }
    id(&top)
}

/// Hash the canonical tree projection and virtual Commit in memory.
fn virtual_commit(merged: &VirtualBase) -> io::Result<(ObjectId, crate::format::Commit)> {
    use crate::format::{Commit, Identity};
    let root = projected_tree_id(&merged.files)?;
    let mut digest = blake3::Hasher::new();
    for path in &merged.ambiguous {
        digest.update(path.as_str().as_bytes());
        digest.update(b"\0");
    }
    let who = Identity {
        name: b"Ravel virtual merge base".to_vec(),
        email: b"virtual-base@ravel.invalid".to_vec(),
        seconds: 0,
        offset_minutes: 0,
    };
    let message = format!(
        "virtual merge base of {} commits\n\nambiguous paths: {} ({})\n",
        merged.bases.len(),
        merged.ambiguous.len(),
        digest.finalize().to_hex()
    );
    Ok((
        root,
        Commit {
            root,
            parents: merged.bases.clone(),
            author: who.clone(),
            committer: who,
            message: message.into_bytes(),
            git_witness: None,
        },
    ))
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

/// Largest file the text merge reads, matching the edited-resolution limit.
const MERGE_TEXT_LIMIT: usize = 8 << 20;
/// Total LCS table cells a single merge-side diff may spend across segments.
const MERGE_DIFF_CELLS: usize = 64 << 20;

/// Hunks for three-way merging. Small inputs use the exact bounded diff
/// unchanged. Larger or widely spread edits are split at lines that occur
/// exactly once on both sides (patience anchors) and each segment is diffed
/// with the same bounded diff, so a side that edits the top and the bottom
/// of a long file no longer turns into one oversized, conflicting region.
pub(crate) fn merge_hunks(base: &[u8], target: &[u8]) -> Option<Vec<Hunk>> {
    if base.len() <= crate::text_diff::TEXT_LIMIT && target.len() <= crate::text_diff::TEXT_LIMIT {
        if let Some(found) = hunks(base, target) {
            return Some(found);
        }
    }
    if base.len() > MERGE_TEXT_LIMIT || target.len() > MERGE_TEXT_LIMIT {
        return None;
    }
    let (Ok(old), Ok(new)) = (std::str::from_utf8(base), std::str::from_utf8(target)) else {
        return None;
    };
    if old.contains('\0') || new.contains('\0') {
        return None;
    }
    let old: Vec<_> = old.split_inclusive('\n').collect();
    let new: Vec<_> = new.split_inclusive('\n').collect();
    let mut out = Vec::new();
    let mut budget = MERGE_DIFF_CELLS;
    anchored_hunks(&old, &new, 0, &mut out, &mut budget, 0)?;
    Some(out)
}

fn anchored_hunks(
    old: &[&str],
    new: &[&str],
    offset: usize,
    out: &mut Vec<Hunk>,
    budget: &mut usize,
    depth: usize,
) -> Option<()> {
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let suffix = old[prefix..]
        .iter()
        .rev()
        .zip(new[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let old = &old[prefix..old.len() - suffix];
    let new = &new[prefix..new.len() - suffix];
    let start = offset + prefix;
    if old.is_empty() && new.is_empty() {
        return Some(());
    }
    if old.is_empty() || new.is_empty() {
        out.push(Hunk {
            start,
            end: start + old.len(),
            replacement: new.iter().map(|l| l.to_string()).collect(),
        });
        return Some(());
    }
    let cells = (old.len() + 1).checked_mul(new.len() + 1)?;
    let bytes = |lines: &[&str]| lines.iter().map(|l| l.len()).sum::<usize>();
    if cells <= 1_000_000
        && bytes(old) <= crate::text_diff::TEXT_LIMIT
        && bytes(new) <= crate::text_diff::TEXT_LIMIT
    {
        *budget = budget.checked_sub(cells)?;
        let segment = hunks(old.concat().as_bytes(), new.concat().as_bytes())?;
        out.extend(segment.into_iter().map(|h| Hunk {
            start: start + h.start,
            end: start + h.end,
            replacement: h.replacement,
        }));
        return Some(());
    }
    if depth >= 64 {
        return None;
    }
    *budget = budget.checked_sub(old.len().checked_add(new.len())?)?;
    // Patience anchors: lines unique on both sides, kept in a longest
    // increasing order so every anchor pair is a consistent alignment.
    let mut seen: std::collections::HashMap<&str, (usize, usize, usize, usize)> =
        std::collections::HashMap::new();
    for (i, line) in old.iter().enumerate() {
        let entry = seen.entry(line).or_insert((0, 0, i, 0));
        entry.0 += 1;
    }
    for (j, line) in new.iter().enumerate() {
        if let Some(entry) = seen.get_mut(line) {
            entry.1 += 1;
            entry.3 = j;
        }
    }
    let mut pairs: Vec<(usize, usize)> = seen
        .values()
        .filter(|(a, b, _, _)| *a == 1 && *b == 1)
        .map(|&(_, _, i, j)| (i, j))
        .collect();
    drop(seen);
    pairs.sort_unstable();
    let anchors = longest_increasing(&pairs);
    drop(pairs);
    if anchors.is_empty() {
        return None;
    }
    let (mut i0, mut j0) = (0, 0);
    for (i, j) in anchors {
        anchored_hunks(&old[i0..i], &new[j0..j], start + i0, out, budget, depth + 1)?;
        i0 = i + 1;
        j0 = j + 1;
    }
    anchored_hunks(&old[i0..], &new[j0..], start + i0, out, budget, depth + 1)
}

/// Longest strictly increasing subsequence of `pairs` (sorted by the first
/// index) by the second index, in order.
fn longest_increasing(pairs: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let mut tails: Vec<usize> = Vec::new();
    let mut previous = vec![usize::MAX; pairs.len()];
    for (k, &(_, j)) in pairs.iter().enumerate() {
        let at = tails.partition_point(|&t| pairs[t].1 < j);
        if at > 0 {
            previous[k] = tails[at - 1];
        }
        if at == tails.len() {
            tails.push(k);
        } else {
            tails[at] = k;
        }
    }
    let mut result = Vec::with_capacity(tails.len());
    let mut cursor = tails.last().copied();
    while let Some(k) = cursor {
        result.push(pairs[k]);
        cursor = (previous[k] != usize::MAX).then_some(previous[k]);
    }
    result.reverse();
    result
}

/// One maximal base span touched by either side. `None` means that side
/// left the span exactly as in the base.
#[derive(Debug, Eq, PartialEq)]
pub(crate) struct Region {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) ours: Option<Vec<String>>,
    pub(crate) theirs: Option<Vec<String>>,
}

/// Group both sides' hunks into maximal overlapping spans of the base, as in
/// diff3. Hunks that touch or overlap are compared as whole spans, so the
/// same edit split differently by each side's diff is still recognized.
pub(crate) fn regions(base: &[&str], left: Vec<Hunk>, right: Vec<Hunk>) -> Option<Vec<Region>> {
    let mut left = left.into_iter().peekable();
    let mut right = right.into_iter().peekable();
    let mut out = Vec::new();
    loop {
        let take_left = match (left.peek(), right.peek()) {
            (None, None) => break,
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (Some(a), Some(b)) => (a.start, a.end) <= (b.start, b.end),
        };
        let first = if take_left {
            left.next()?
        } else {
            right.next()?
        };
        let mut span = Hunk {
            start: first.start,
            end: first.end,
            replacement: Vec::new(),
        };
        let (mut ours, mut theirs) = (Vec::new(), Vec::new());
        if take_left {
            ours.push(first);
        } else {
            theirs.push(first);
        }
        loop {
            let overlaps =
                |h: &Hunk, span: &Hunk| !strictly_before(h, span) && !strictly_before(span, h);
            if let Some(h) = left.next_if(|h| overlaps(h, &span)) {
                span.start = span.start.min(h.start);
                span.end = span.end.max(h.end);
                ours.push(h);
            } else if let Some(h) = right.next_if(|h| overlaps(h, &span)) {
                span.start = span.start.min(h.start);
                span.end = span.end.max(h.end);
                theirs.push(h);
            } else {
                break;
            }
        }
        let apply = |side: Vec<Hunk>| -> Option<Option<Vec<String>>> {
            if side.is_empty() {
                return Some(None);
            }
            let mut text = Vec::new();
            let mut cursor = span.start;
            for hunk in side {
                text.extend(base.get(cursor..hunk.start)?.iter().map(|l| l.to_string()));
                text.extend(hunk.replacement);
                cursor = hunk.end;
            }
            text.extend(base.get(cursor..span.end)?.iter().map(|l| l.to_string()));
            Some(Some(text))
        };
        out.push(Region {
            start: span.start,
            end: span.end,
            ours: apply(ours)?,
            theirs: apply(theirs)?,
        });
    }
    Some(out)
}

fn base_lines(base: &[u8]) -> Option<Vec<&str>> {
    Some(
        std::str::from_utf8(base)
            .ok()?
            .split_inclusive('\n')
            .collect(),
    )
}

pub(crate) fn combine_text(base: &[u8], ours: &[u8], theirs: &[u8]) -> Option<Vec<u8>> {
    let left = merge_hunks(base, ours)?;
    let right = merge_hunks(base, theirs)?;
    let lines = base_lines(base)?;
    let mut out = Vec::new();
    let mut cursor = 0;
    for region in regions(&lines, left, right)? {
        let text = match (region.ours, region.theirs) {
            (Some(a), Some(b)) if a != b => return None,
            (Some(a), _) | (None, Some(a)) => a,
            (None, None) => return None,
        };
        for line in lines.get(cursor..region.start)? {
            out.extend_from_slice(line.as_bytes());
        }
        for line in &text {
            out.extend_from_slice(line.as_bytes());
        }
        cursor = region.end;
    }
    for line in lines.get(cursor..)? {
        out.extend_from_slice(line.as_bytes());
    }
    Some(out)
}

/// Labels for a rendered conflict. A missing base label means there is no
/// shared version (both added, or ambiguous merge bases).
pub struct ConflictLabels<'a> {
    pub ours: &'a str,
    pub base: Option<&'a str>,
    pub theirs: &'a str,
}

/// Render a text conflict for editing outside the worktree: agreed spans as
/// plain text and each disagreement as a diff3 block. Lines both sides share
/// at a block's edges are kept outside the markers. Returns the bytes and the
/// number of conflict blocks, or `None` for binary or oversize content.
pub fn render_conflict(
    base: Option<&[u8]>,
    ours: &[u8],
    theirs: &[u8],
    labels: &ConflictLabels<'_>,
) -> Option<(Vec<u8>, usize)> {
    let empty: &[u8] = b"";
    let base_bytes = base.unwrap_or(empty);
    let left = merge_hunks(base_bytes, ours)?;
    let right = merge_hunks(base_bytes, theirs)?;
    let lines = base_lines(base_bytes)?;
    let mut out = Vec::new();
    let mut blocks = 0;
    let mut cursor = 0;
    let push = |out: &mut Vec<u8>, text: &[String]| {
        for line in text {
            out.extend_from_slice(line.as_bytes());
        }
        if out.last().is_some_and(|&b| b != b'\n') {
            out.push(b'\n');
        }
    };
    for region in regions(&lines, left, right)? {
        for line in lines.get(cursor..region.start)? {
            out.extend_from_slice(line.as_bytes());
        }
        cursor = region.end;
        let (a, b) = match (region.ours, region.theirs) {
            (Some(a), Some(b)) if a != b => (a, b),
            (Some(a), _) | (None, Some(a)) => {
                a.iter().for_each(|l| out.extend_from_slice(l.as_bytes()));
                continue;
            }
            (None, None) => return None,
        };
        let prefix = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
        let suffix = a[prefix..]
            .iter()
            .rev()
            .zip(b[prefix..].iter().rev())
            .take_while(|(x, y)| x == y)
            .count();
        blocks += 1;
        a[..prefix]
            .iter()
            .for_each(|l| out.extend_from_slice(l.as_bytes()));
        if out.last().is_some_and(|&b| b != b'\n') {
            out.push(b'\n');
        }
        out.extend_from_slice(format!("<<<<<<< {}\n", labels.ours).as_bytes());
        push(&mut out, &a[prefix..a.len() - suffix]);
        if let Some(label) = labels.base {
            out.extend_from_slice(format!("||||||| {label}\n").as_bytes());
            let base_span: Vec<String> = lines
                .get(region.start..region.end)?
                .iter()
                .map(|l| l.to_string())
                .collect();
            push(&mut out, &base_span);
        }
        out.extend_from_slice(b"=======\n");
        push(&mut out, &b[prefix..b.len() - suffix]);
        out.extend_from_slice(format!(">>>>>>> {}\n", labels.theirs).as_bytes());
        a[a.len() - suffix..]
            .iter()
            .for_each(|l| out.extend_from_slice(l.as_bytes()));
    }
    for line in lines.get(cursor..)? {
        out.extend_from_slice(line.as_bytes());
    }
    Some((out, blocks))
}

/// Whether bytes still hold an unresolved conflict block as rendered above.
pub fn has_conflict_markers(data: &[u8]) -> bool {
    let mut open = false;
    for line in data.split(|&b| b == b'\n') {
        if line.starts_with(b"<<<<<<< ") {
            open = true;
        } else if open && line.starts_with(b">>>>>>> ") {
            return true;
        }
    }
    false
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
    fn widely_spread_edits_in_long_files_still_merge() {
        let lines = |edits: &[(usize, &str)], count: usize| -> Vec<u8> {
            (1..=count)
                .map(|n| match edits.iter().find(|(at, _)| *at == n) {
                    Some((_, t)) => format!("{t}\n"),
                    None => format!("line {n}\n"),
                })
                .collect::<String>()
                .into_bytes()
        };
        // One side edits the top and bottom of a 1,500-line file; its single
        // trimmed core exceeds the bounded LCS table.
        let base = lines(&[], 1500);
        let ours = lines(&[(3, "TOP"), (1400, "BOTTOM")], 1500);
        let theirs = lines(&[(700, "MIDDLE")], 1500);
        assert!(hunks(&base, &ours).is_none());
        assert_eq!(
            combine_text(&base, &ours, &theirs),
            Some(lines(
                &[(3, "TOP"), (700, "MIDDLE"), (1400, "BOTTOM")],
                1500
            ))
        );
        // Larger than the review diff limit, with a 300-line insertion.
        let base = lines(&[], 40_000);
        let mut ours = lines(&[(10, "HEAD")], 40_000);
        let tail = (0..300)
            .map(|n| format!("added {n}\n"))
            .collect::<Vec<_>>()
            .concat();
        ours.extend_from_slice(tail.as_bytes());
        let theirs = lines(&[(20_000, "MID")], 40_000);
        let mut expected = lines(&[(10, "HEAD"), (20_000, "MID")], 40_000);
        expected.extend_from_slice(tail.as_bytes());
        assert!(base.len() > crate::text_diff::TEXT_LIMIT);
        assert_eq!(combine_text(&base, &ours, &theirs), Some(expected));
        // Genuine overlap is still a conflict at any size.
        let clash = lines(&[(20_000, "OTHER")], 40_000);
        assert_eq!(combine_text(&base, &theirs, &clash), None);
    }

    #[test]
    fn identical_edits_split_into_different_hunks_still_merge() {
        // Both sides reach the same text for the touched span, but each
        // side's diff segments it differently around the shared middle line.
        let base = b"a\nb\nc\nd\ne\n";
        let ours = b"a\nB\nc\nD\ne\n";
        let theirs = b"a\nB\nc\nD\ne\n";
        assert_eq!(combine_text(base, ours, theirs), Some(ours.to_vec()));
        let lines = base_lines(base).unwrap();
        let left = vec![
            Hunk {
                start: 1,
                end: 2,
                replacement: vec!["B\n".into()],
            },
            Hunk {
                start: 3,
                end: 4,
                replacement: vec!["D\n".into()],
            },
        ];
        let right = vec![Hunk {
            start: 1,
            end: 4,
            replacement: vec!["B\n".into(), "c\n".into(), "D\n".into()],
        }];
        let merged = regions(&lines, left, right).unwrap();
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].ours, merged[0].theirs);
    }

    #[test]
    fn rendered_conflicts_keep_agreement_outside_markers() {
        let labels = ConflictLabels {
            ours: "ours",
            base: Some("base"),
            theirs: "theirs",
        };
        let (text, blocks) = render_conflict(
            Some(b"1\n2\n3\n4\n5\n"),
            b"1\nX\nY\n4\n5\n",
            b"1\nX\nZ\n4\nF\n",
            &labels,
        )
        .unwrap();
        assert_eq!(blocks, 1);
        assert_eq!(
            String::from_utf8(text.clone()).unwrap(),
            "1\nX\n<<<<<<< ours\nY\n||||||| base\n2\n3\n=======\nZ\n>>>>>>> theirs\n4\nF\n"
        );
        assert!(has_conflict_markers(&text));
        // No base, and a final line without a newline, still render cleanly.
        let (text, blocks) = render_conflict(
            None,
            b"same\nleft",
            b"same\nright",
            &ConflictLabels {
                base: None,
                ..labels
            },
        )
        .unwrap();
        assert_eq!(blocks, 1);
        assert_eq!(
            String::from_utf8(text).unwrap(),
            "same\n<<<<<<< ours\nleft\n=======\nright\n>>>>>>> theirs\n"
        );
        assert!(!has_conflict_markers(b"<<<<<<< only an opening line\n"));
        assert!(render_conflict(Some(b"a\0"), b"b\0", b"c\0", &labels).is_none());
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
            exact_renames: Vec::new(),
            virtual_base: None,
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
            MergePlacement::default(),
        )
        .unwrap()
    }
    fn invoke(repo: &Repository, base: &Files, ours: &Files, theirs: &Files) -> MergePlan {
        repo.three_way_nodes(
            seed(),
            ours,
            merge_paths(base, ours, theirs),
            MergePlacement::default(),
        )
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

#[cfg(test)]
mod virtual_base_tests {
    use super::*;
    use crate::format::{Commit, Identity, Kind, MetadataObject};

    fn files(repo: &Repository, rows: &[(&str, &[u8])]) -> Files {
        rows.iter()
            .map(|(path, bytes)| {
                let id = repo.pool().put_blob(*bytes, bytes.len() as u64).unwrap();
                (path.parse().unwrap(), (Mode::File, id))
            })
            .collect()
    }

    fn commit(repo: &Repository, tree: &Files, parents: &[ObjectId], n: i64) -> ObjectId {
        let who = Identity {
            name: b"Fixture".to_vec(),
            email: b"fixture@example.test".to_vec(),
            seconds: n,
            offset_minutes: 0,
        };
        repo.pool()
            .put_metadata(&MetadataObject::Commit(Commit {
                root: repo.materialize_files(tree).unwrap(),
                parents: parents.to_vec(),
                author: who.clone(),
                committer: who,
                message: format!("c{n}").into_bytes(),
                git_witness: None,
            }))
            .unwrap()
    }

    fn lines(edits: &[(usize, &str)]) -> Vec<u8> {
        (1..=12)
            .map(|n| {
                edits
                    .iter()
                    .find(|(at, _)| *at == n)
                    .map_or(format!("{n}\n"), |(_, text)| format!("{text}\n"))
            })
            .collect::<String>()
            .into_bytes()
    }

    fn plan(repo: &Repository, ours: ObjectId, theirs: ObjectId) -> MergePlan {
        repo.plan_merge_pinned("main".parse().unwrap(), Some(ours), theirs)
            .unwrap()
    }

    /// Two branches that each merged the other's first change.
    fn criss_cross(
        repo: &Repository,
        a: &[u8],
        b: &[u8],
        left: &[u8],
        right: &[u8],
    ) -> [ObjectId; 4] {
        let base = commit(repo, &files(repo, &[("f", &lines(&[]))]), &[], 0);
        let a = commit(repo, &files(repo, &[("f", a)]), &[base], 1);
        let b = commit(repo, &files(repo, &[("f", b)]), &[base], 2);
        let m1 = commit(repo, &files(repo, &[("f", left)]), &[a, b], 3);
        let m2 = commit(repo, &files(repo, &[("f", right)]), &[b, a], 4);
        [a, b, m1, m2]
    }

    #[test]
    fn criss_cross_merges_cleanly_through_a_synthesized_virtual_base() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = Repository::initialize(tmp.path()).unwrap();
        let both = lines(&[(2, "A"), (11, "B")]);
        let [a, b, m1, m2] = criss_cross(
            &repo,
            &lines(&[(2, "A")]),
            &lines(&[(11, "B")]),
            &both,
            &both,
        );
        let ours = commit(
            &repo,
            &files(&repo, &[("f", &lines(&[(2, "A"), (5, "X"), (11, "B")]))]),
            &[m1],
            5,
        );
        let theirs = commit(
            &repo,
            &files(&repo, &[("f", &lines(&[(2, "A"), (8, "Y"), (11, "B")]))]),
            &[m2],
            6,
        );
        let mut expected = vec![a, b];
        expected.sort_unstable();
        assert_eq!(repo.commit_merge_bases(ours, theirs).unwrap(), expected);
        let result = plan(&repo, ours, theirs);
        assert!(result.conflicts.is_empty());
        let merged = result.virtual_base.as_ref().unwrap();
        assert_eq!(merged.bases, expected);
        assert!(merged.ambiguous.is_empty());
        // The virtual base itself was synthesized from A and B over `base`.
        assert_eq!(merged.content.values().next().unwrap(), &both);
        assert_eq!(
            result.synthesized[&"f".parse::<RepoPath>().unwrap()],
            lines(&[(2, "A"), (5, "X"), (8, "Y"), (11, "B")])
        );
        assert_eq!(result.base, Some(merged.id));
        // Planning is deterministic and read-only: the virtual Commit is
        // not stored until a conflict draft needs it.
        assert!(repo.pool().get_metadata(merged.id, Kind::Commit).is_err());
        assert_eq!(plan(&repo, ours, theirs).base, Some(merged.id));
    }

    #[test]
    fn disagreeing_bases_stay_explicit_unless_both_sides_agree() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = Repository::initialize(tmp.path()).unwrap();
        let [_, _, m1, m2] = criss_cross(
            &repo,
            &lines(&[(2, "A")]),
            &lines(&[(2, "B")]),
            &lines(&[(2, "AB")]),
            &lines(&[(2, "BA")]),
        );
        let result = plan(&repo, m1, m2);
        assert_eq!(result.conflicts.len(), 1);
        let conflict = &result.conflicts[0];
        assert_eq!(conflict.kind, ConflictKind::AmbiguousBase);
        assert_eq!(conflict.base, None);
        let merged = result.virtual_base.as_ref().unwrap();
        assert!(merged.ambiguous.contains(&conflict.path));
        assert!(!merged.files.contains_key(&conflict.path));

        // Identical resolutions on both sides are the only automatic outcome.
        let same = lines(&[(2, "AB")]);
        let [_, _, m1, m2] = criss_cross(
            &repo,
            &lines(&[(2, "A")]),
            &lines(&[(2, "B")]),
            &same,
            &same,
        );
        let ours = commit(&repo, &files(&repo, &[("f", &same), ("o", b"o")]), &[m1], 7);
        let result = plan(&repo, ours, m2);
        assert!(result.conflicts.is_empty());
        assert_eq!(result.files.len(), 2);
    }

    #[test]
    fn stored_virtual_base_matches_its_planned_identity() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = Repository::initialize(tmp.path()).unwrap();
        let base = files(
            &repo,
            &[("a/x", b"1\n2\n3\n"), ("a.txt", b"t"), ("z", b"z")],
        );
        let root = commit(&repo, &base, &[], 0);
        let mut left = base.clone();
        left.extend(files(&repo, &[("a/x", b"L\n2\n3\n"), ("b/c/d", b"d")]));
        let mut right = base.clone();
        right.extend(files(&repo, &[("a/x", b"1\n2\nR\n"), ("e", b"e")]));
        let l = commit(&repo, &left, &[root], 1);
        let r = commit(&repo, &right, &[root], 2);
        let merged = repo.virtual_merge_base(&[l, r], 0).unwrap();
        assert!(merged.ambiguous.is_empty());
        assert_eq!(merged.content.len(), 1);
        repo.persist_virtual_base(&merged).unwrap();
        let stored = repo.tree_files(Some(merged.id)).unwrap();
        assert_eq!(stored, merged.files);
        assert_eq!(
            repo.content(stored[&"a/x".parse::<RepoPath>().unwrap()].1)
                .unwrap()
                .unwrap(),
            b"L\n2\nR\n"
        );
        repo.verify_commit_closure(merged.id).unwrap();
    }

    #[test]
    fn nested_criss_cross_recurses_into_inner_virtual_bases() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = Repository::initialize(tmp.path()).unwrap();
        let both = lines(&[(2, "A"), (11, "B")]);
        let [_, _, m1, m2] = criss_cross(
            &repo,
            &lines(&[(2, "A")]),
            &lines(&[(11, "B")]),
            &both,
            &both,
        );
        let c1 = commit(
            &repo,
            &files(&repo, &[("f", &lines(&[(2, "A"), (4, "C"), (11, "B")]))]),
            &[m1],
            5,
        );
        let c2 = commit(
            &repo,
            &files(&repo, &[("f", &lines(&[(2, "A"), (9, "D"), (11, "B")]))]),
            &[m2],
            6,
        );
        let cd = lines(&[(2, "A"), (4, "C"), (9, "D"), (11, "B")]);
        let x1 = commit(&repo, &files(&repo, &[("f", &cd)]), &[c1, c2], 7);
        let x2 = commit(&repo, &files(&repo, &[("f", &cd)]), &[c2, c1], 8);
        let ours = commit(
            &repo,
            &files(
                &repo,
                &[(
                    "f",
                    &lines(&[(1, "O"), (2, "A"), (4, "C"), (9, "D"), (11, "B")]),
                )],
            ),
            &[x1],
            9,
        );
        let theirs = commit(
            &repo,
            &files(
                &repo,
                &[(
                    "f",
                    &lines(&[(2, "A"), (4, "C"), (9, "D"), (11, "B"), (12, "T")]),
                )],
            ),
            &[x2],
            10,
        );
        assert_eq!(repo.commit_merge_bases(c1, c2).unwrap().len(), 2);
        let result = plan(&repo, ours, theirs);
        assert!(result.conflicts.is_empty());
        assert_eq!(
            result.synthesized[&"f".parse::<RepoPath>().unwrap()],
            lines(&[(1, "O"), (2, "A"), (4, "C"), (9, "D"), (11, "B"), (12, "T")])
        );
    }
}
