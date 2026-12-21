//! Where one exact change is present across a repository's histories.
//!
//! Ancestry answers "is this Commit in that history". It misses every copy
//! of the change under another Commit ID: a backport cherry-picked onto a
//! release branch, a replayed or squashed Change, or a revert that removed
//! it again. The tracer combines both: it walks the DAG behind each head once,
//! computes the patch identity of only those Commits whose first-parent
//! difference touches the target's exact paths, and folds the effects in
//! topological order so each head gets one presence with exact witnesses.
//!
//! The per-Commit state is memoized and shared between heads, so tracing a
//! hundred release tags or Project Snapshot pins over one history costs one
//! walk, not one per head. Positive presence always names the exact carrier
//! Commit and relation. Absence is relative to exact fragment identity: a
//! reimplemented or heavily conflict-resolved copy shows as partial or not at
//! all, and the report says so rather than guessing.
use crate::{
    format::Mode,
    history::load_commit,
    object::ObjectId,
    patch_identity::{Match, PatchSignature, Relation, relate},
    path::RepoPath,
    repository::Repository,
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};

mod compare;
mod replay;
pub use compare::{FragmentSummary, PatchComparison, ProposalPatch};
pub use replay::{ReplayConflict, ReplayOutcome, ReplayPreview, needs_replay};

pub const DEFAULT_TRACE_BUDGET: usize = 200_000;
pub const MAX_TRACE_BUDGET: usize = 2_000_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Presence {
    /// No exact carrier of the change in this history.
    Absent,
    /// Some substantial fragments, never the whole change.
    Partial,
    /// Only path-free matches of substantial hunks (relocated search).
    Relocated,
    /// The whole change is present, by ancestry or an exact copy.
    Carried,
    /// It was carried, then a later Commit removed some of its fragments.
    PartiallyReverted,
    /// It was carried, then an exact inverse removed it.
    Reverted,
    /// A merge joined a history that carries it with one that reverted it.
    Ambiguous,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct State {
    pub presence: Presence,
    /// The Commit that brought the whole change into this history: the
    /// target itself when present by ancestry, else an exact copy.
    #[serde(skip_serializing_if = "Option::is_none", serialize_with = "id_opt")]
    pub carrier: Option<ObjectId>,
    #[serde(skip_serializing_if = "Option::is_none", serialize_with = "id_opt")]
    pub reverter: Option<ObjectId>,
    #[serde(skip_serializing_if = "Option::is_none", serialize_with = "id_opt")]
    pub partial: Option<ObjectId>,
}

fn id_opt<S: serde::Serializer>(id: &Option<ObjectId>, s: S) -> Result<S::Ok, S::Error> {
    match id {
        Some(id) => s.collect_str(id),
        None => s.serialize_none(),
    }
}

impl State {
    const ABSENT: Self = Self {
        presence: Presence::Absent,
        carrier: None,
        reverter: None,
        partial: None,
    };

    pub fn by_ancestry(&self, target: ObjectId) -> bool {
        self.carrier == Some(target)
            && matches!(
                self.presence,
                Presence::Carried | Presence::PartiallyReverted | Presence::Reverted
            )
    }
}

#[derive(Debug, Default, Serialize)]
pub struct TraceStats {
    /// Distinct Commits whose ancestry state was resolved.
    pub commits: usize,
    /// Commits whose full patch identity was computed.
    pub signatures: usize,
    /// Commits dismissed by the exact path prefilter without reading Blobs.
    pub prefiltered: usize,
    pub merges: usize,
}

#[derive(Debug, Serialize)]
pub struct CarrierRow {
    pub commit: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git: Option<String>,
    pub relation: Relation,
    pub matched: usize,
    pub total: usize,
    pub candidate_fragments: usize,
    pub subject: String,
}

struct Node {
    root: ObjectId,
    parents: Vec<ObjectId>,
}

/// A tracer can borrow a repository or own one opened for a query.
pub enum RepoRef<'r> {
    Borrowed(&'r Repository),
    Owned(Box<Repository>),
}

impl std::ops::Deref for RepoRef<'_> {
    type Target = Repository;
    fn deref(&self) -> &Repository {
        match self {
            Self::Borrowed(repo) => repo,
            Self::Owned(repo) => repo,
        }
    }
}

pub struct ChangeTracer<'r> {
    repo: RepoRef<'r>,
    target: PatchSignature,
    paths: Vec<RepoPath>,
    relocated: bool,
    nodes: BTreeMap<ObjectId, Node>,
    entries: BTreeMap<(ObjectId, usize), Option<(Mode, ObjectId)>>,
    effects: BTreeMap<ObjectId, Option<Match>>,
    states: BTreeMap<ObjectId, State>,
    budget: usize,
    pub stats: TraceStats,
}

impl<'r> ChangeTracer<'r> {
    /// `relocated` additionally admits path-free matches of substantial
    /// hunks; it disables the path prefilter and costs a signature per Commit.
    pub fn new(
        repo: &'r Repository,
        target: ObjectId,
        relocated: bool,
        budget: usize,
    ) -> io::Result<Self> {
        Self::with_repository(RepoRef::Borrowed(repo), target, relocated, budget)
    }

    pub fn with_repository(
        repo: RepoRef<'r>,
        target: ObjectId,
        relocated: bool,
        budget: usize,
    ) -> io::Result<Self> {
        if !(1..=MAX_TRACE_BUDGET).contains(&budget) {
            return Err(invalid("change trace budget must be 1–2,000,000 Commits"));
        }
        let signature = repo.patch_signature(target)?;
        if signature.merge {
            return Err(invalid(
                "a merge Commit has no patch identity of its own; trace one of its parents' Commits",
            ));
        }
        if signature.is_empty() {
            return Err(invalid(
                "the Commit introduces no change relative to its first parent",
            ));
        }
        let paths = signature
            .paths()
            .into_iter()
            .map(|p| p.parse().map_err(io::Error::other))
            .collect::<io::Result<_>>()?;
        Ok(Self {
            repo,
            target: signature,
            paths,
            relocated,
            nodes: BTreeMap::new(),
            entries: BTreeMap::new(),
            effects: BTreeMap::new(),
            states: BTreeMap::new(),
            budget,
            stats: TraceStats::default(),
        })
    }

    pub fn target(&self) -> &PatchSignature {
        &self.target
    }

    /// The exact relation of one Commit's own change to the target, if any.
    pub fn effect(&mut self, id: ObjectId) -> io::Result<Option<Match>> {
        if let Some(effect) = self.effects.get(&id) {
            return Ok(*effect);
        }
        let effect = self.compute_effect(id)?;
        self.effects.insert(id, effect);
        Ok(effect)
    }

    fn compute_effect(&mut self, id: ObjectId) -> io::Result<Option<Match>> {
        if id == self.target.commit {
            return Ok(relate(&self.target, &self.target, false));
        }
        let (root, parents) = {
            let node = self.node(id)?;
            (node.root, node.parents.clone())
        };
        if parents.len() > 1 {
            self.stats.merges += 1;
            return Ok(None);
        }
        if !self.relocated {
            let base = match parents.first() {
                Some(parent) => Some(self.node(*parent)?.root),
                None => None,
            };
            let mut touches = false;
            for index in 0..self.paths.len() {
                let now = self.entry(root, index)?;
                let before = match base {
                    Some(base) => self.entry(base, index)?,
                    None => None,
                };
                if now != before {
                    touches = true;
                    break;
                }
            }
            if !touches {
                self.stats.prefiltered += 1;
                return Ok(None);
            }
        }
        self.stats.signatures += 1;
        let signature = self.repo.patch_signature(id)?;
        Ok(relate(&self.target, &signature, self.relocated))
    }

    fn entry(&mut self, root: ObjectId, index: usize) -> io::Result<Option<(Mode, ObjectId)>> {
        if let Some(entry) = self.entries.get(&(root, index)) {
            return Ok(*entry);
        }
        let entry = crate::restore::tree_entry(&self.repo, root, &self.paths[index])?;
        self.entries.insert((root, index), entry);
        Ok(entry)
    }

    fn node(&mut self, id: ObjectId) -> io::Result<&Node> {
        if !self.nodes.contains_key(&id) {
            if self.nodes.len() >= self.budget {
                return Err(invalid(
                    "change trace exceeds its Commit budget; narrow the heads or raise --budget",
                ));
            }
            let commit = load_commit(&self.repo, id)?;
            self.nodes.insert(
                id,
                Node {
                    root: commit.root,
                    parents: commit.parents,
                },
            );
        }
        Ok(&self.nodes[&id])
    }

    /// Check that a published pin's Tree is the native Commit's root.
    pub fn verify_pin(&mut self, commit: ObjectId, tree: ObjectId) -> io::Result<()> {
        if self.node(commit)?.root != tree {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "native Commit Tree does not match the published component pin",
            ));
        }
        Ok(())
    }

    /// Presence of the change in the history ending at `head`. Iterative
    /// post-order over parents; each Commit is resolved once per tracer.
    pub fn state(&mut self, head: ObjectId) -> io::Result<State> {
        if let Some(state) = self.states.get(&head) {
            return Ok(*state);
        }
        let mut stack = vec![(head, false)];
        let mut active = BTreeSet::new();
        while let Some((id, expanded)) = stack.pop() {
            if self.states.contains_key(&id) {
                continue;
            }
            let parents = self.node(id)?.parents.clone();
            if !expanded {
                if !active.insert(id) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "cycle in native Commit ancestry",
                    ));
                }
                stack.push((id, true));
                for parent in parents.iter().rev() {
                    if !self.states.contains_key(parent) {
                        if active.contains(parent) {
                            return Err(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "cycle in native Commit ancestry",
                            ));
                        }
                        stack.push((*parent, false));
                    }
                }
                continue;
            }
            let inherited = combine(parents.iter().map(|p| self.states[p]));
            let effect = self.effect(id)?;
            let state = apply(inherited, id, effect);
            active.remove(&id);
            self.states.insert(id, state);
            self.stats.commits += 1;
        }
        Ok(self.states[&head])
    }

    /// Every Commit resolved so far whose own change relates to the target,
    /// in a stable order: the strongest relation first, then by Commit ID.
    pub fn carriers(&mut self) -> io::Result<Vec<CarrierRow>> {
        let found: Vec<(ObjectId, Match)> = self
            .effects
            .iter()
            .filter_map(|(id, effect)| effect.map(|m| (*id, m)))
            .collect();
        let mut rows = Vec::new();
        for (id, found) in found {
            let commit = load_commit(&self.repo, id)?;
            rows.push((
                found.relation,
                id,
                CarrierRow {
                    commit: id.to_string(),
                    git: commit.git_witness.as_ref().map(|w| hex(&w.source_id)),
                    relation: found.relation,
                    matched: found.matched,
                    total: found.total,
                    candidate_fragments: found.candidate_fragments,
                    subject: subject(&commit.message),
                },
            ));
        }
        rows.sort_by_key(|(relation, id, _)| (*relation, *id));
        Ok(rows.into_iter().map(|(_, _, row)| row).collect())
    }
}

fn combine(parents: impl Iterator<Item = State>) -> State {
    let parents: Vec<State> = parents.collect();
    match parents.as_slice() {
        [] => State::ABSENT,
        [only] => *only,
        many => {
            let first =
                |want: &[Presence]| many.iter().find(|s| want.contains(&s.presence)).copied();
            let carried = first(&[Presence::Carried, Presence::PartiallyReverted]);
            let reverted = first(&[Presence::Reverted]);
            let ambiguous = first(&[Presence::Ambiguous]);
            if let Some(state) = ambiguous {
                return state;
            }
            match (carried, reverted) {
                (Some(c), Some(r)) => State {
                    presence: Presence::Ambiguous,
                    carrier: c.carrier,
                    reverter: r.reverter,
                    partial: None,
                },
                (Some(c), None) => c,
                (None, Some(r)) => r,
                (None, None) => first(&[Presence::Partial])
                    .or_else(|| first(&[Presence::Relocated]))
                    .unwrap_or(State::ABSENT),
            }
        }
    }
}

fn apply(state: State, id: ObjectId, effect: Option<Match>) -> State {
    let Some(effect) = effect else {
        return state;
    };
    let carried = matches!(
        state.presence,
        Presence::Carried | Presence::PartiallyReverted | Presence::Ambiguous
    );
    match effect.relation {
        relation if relation.carries() => State {
            presence: Presence::Carried,
            carrier: Some(id),
            reverter: None,
            partial: None,
        },
        relation if relation.reverts() && carried => State {
            presence: Presence::Reverted,
            reverter: Some(id),
            ..state
        },
        Relation::PartialRevert if carried => State {
            presence: Presence::PartiallyReverted,
            reverter: Some(id),
            ..state
        },
        Relation::Partial | Relation::Similar
            if matches!(
                state.presence,
                Presence::Absent | Presence::Relocated | Presence::Reverted
            ) =>
        {
            State {
                presence: Presence::Partial,
                partial: Some(id),
                ..state
            }
        }
        Relation::Relocated if state.presence == Presence::Absent => State {
            presence: Presence::Relocated,
            partial: Some(id),
            ..state
        },
        _ => state,
    }
}

pub(crate) fn subject(message: &[u8]) -> String {
    let end = message
        .iter()
        .take(240)
        .position(|b| *b == b'\n')
        .unwrap_or(message.len().min(240));
    String::from_utf8_lossy(&message[..end]).into_owned()
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

/// One labelled history in a repository-level trace.
#[derive(Debug, Serialize)]
pub struct HeadTrace {
    pub label: String,
    pub head: String,
    #[serde(flatten)]
    pub state: State,
    pub by_ancestry: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replay: Option<ReplayPreview>,
}

#[derive(Debug, Serialize)]
pub struct RepositoryTrace {
    pub target: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git: Option<String>,
    pub subject: String,
    pub identity: String,
    pub fragments: usize,
    pub paths: Vec<String>,
    /// The target's fragments, in identity order.
    pub parts: Vec<crate::patch_identity::Fragment>,
    pub relocated: bool,
    pub heads: Vec<HeadTrace>,
    pub carriers: Vec<CarrierRow>,
    pub stats: TraceStats,
}

impl Repository {
    /// Trace one change across labelled heads. Read-only; no ref, staging,
    /// worktree or pool write.
    pub fn trace_change(
        &self,
        target: ObjectId,
        heads: &[(String, ObjectId)],
        relocated: bool,
        budget: usize,
        plan: bool,
    ) -> io::Result<RepositoryTrace> {
        if heads.is_empty() || heads.len() > 10_000 {
            return Err(invalid("change trace needs 1–10,000 heads"));
        }
        let mut tracer = ChangeTracer::new(self, target, relocated, budget)?;
        let mut rows = Vec::new();
        let mut previews: BTreeMap<ObjectId, ReplayPreview> = BTreeMap::new();
        for (label, head) in heads {
            let state = tracer.state(*head)?;
            let replay = if plan && needs_replay(&state) {
                let preview = match previews.entry(*head) {
                    std::collections::btree_map::Entry::Occupied(found) => found.into_mut(),
                    std::collections::btree_map::Entry::Vacant(slot) => {
                        slot.insert(self.preview_replay(tracer.target(), *head)?)
                    }
                };
                Some(preview.copy())
            } else {
                None
            };
            rows.push(HeadTrace {
                label: label.clone(),
                head: head.to_string(),
                by_ancestry: state.by_ancestry(target),
                state,
                replay,
            });
        }
        let carriers = tracer.carriers()?;
        let commit = load_commit(self, target)?;
        let signature = tracer.target();
        Ok(RepositoryTrace {
            target: target.to_string(),
            git: commit.git_witness.as_ref().map(|w| hex(&w.source_id)),
            subject: subject(&commit.message),
            identity: signature.identity.to_string(),
            fragments: signature.fragments.len(),
            paths: signature.paths().into_iter().map(str::to_owned).collect(),
            parts: signature.fragments.clone(),
            relocated,
            heads: rows,
            carriers,
            stats: std::mem::take(&mut tracer.stats),
        })
    }
}

impl Repository {
    /// Every branch and every tag naming a Commit, labelled `branch:NAME` and
    /// `tag:NAME`, read in one pass. Tags of other objects are skipped.
    pub fn trace_default_heads(&self) -> io::Result<Vec<(String, ObjectId)>> {
        let mut heads: Vec<(String, ObjectId)> = self
            .branches()?
            .into_iter()
            .map(|(name, id)| (format!("branch:{}", name.as_str()), id))
            .collect();
        for tag in self.tags()? {
            if let Ok(id) = tag.commit_target() {
                heads.push((format!("tag:{}", tag.name.as_str()), id));
            }
        }
        Ok(heads)
    }
}
