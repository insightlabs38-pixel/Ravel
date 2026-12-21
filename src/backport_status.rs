//! Which upstream changes a release history carries, by exact patch identity.
//!
//! A release branch receives fixes as cherry-picks, squashed backports and
//! occasionally reverts; ancestry says nothing about any of them. This
//! compares the two sides of a fork directly: every non-merge Commit only on
//! the upstream side is classified against the Commits only on the release
//! side. Instead of relating every pair, the release side is indexed once by
//! fragment, inverse and line keys, so each upstream Commit is related only
//! to the release Commits that share at least one exact key with it. The cost
//! is one patch identity per Commit on either side plus the shared-key pairs.
use crate::{
    change_trace::{hex, subject},
    history::load_commit,
    object::ObjectId,
    patch_identity::{Key, PatchSignature, Relation, relate},
    repository::Repository,
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};

mod series;
pub use series::{BackportSeries, BackportSeriesStep};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BackportPreview {
    None,
    Individual,
    Series,
}

impl From<bool> for BackportPreview {
    fn from(value: bool) -> Self {
        if value { Self::Individual } else { Self::None }
    }
}

pub const DEFAULT_BACKPORT_BUDGET: usize = 50_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BackportStatus {
    /// An exact copy on the release side, not reverted there afterwards.
    Copied,
    /// Contained whole in a larger release Commit (a squashed backport).
    Contained,
    /// A whole copy exists, but every copy was reverted on the release side.
    Reverted,
    /// Only some fragments, or most changed lines, appear (adapted copy).
    Partial,
    /// No exact fragment of this change is on the release side.
    Missing,
}

#[derive(Debug, Serialize)]
pub struct BackportRow {
    pub commit: String,
    /// Patch identity of this Commit's own change.
    pub identity: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git: Option<String>,
    pub subject: String,
    pub fragments: usize,
    pub status: BackportStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relation: Option<Relation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reverted_by: Option<String>,
    pub matched: usize,
    pub total: usize,
    /// With `plan`, an in-memory replay of this Commit alone onto the release.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replay: Option<crate::change_trace::ReplayPreview>,
}

#[derive(Debug, Default, Serialize)]
pub struct BackportStats {
    pub upstream_only: usize,
    pub release_only: usize,
    pub merges_skipped: usize,
    pub signatures: usize,
    /// Upstream/release pairs related because they share an exact key.
    pub related_pairs: usize,
}

#[derive(Debug, Serialize)]
pub struct BackportReport {
    pub upstream: String,
    pub release: String,
    pub counts: BTreeMap<BackportStatus, usize>,
    pub rows: Vec<BackportRow>,
    pub stats: BackportStats,
    /// An independently computed read-only prefix, not an update request.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub series: Option<BackportSeries>,
}

struct Side {
    order: Vec<ObjectId>,
    members: BTreeSet<ObjectId>,
}

impl Repository {
    /// Read-only. `budget` bounds the Commits loaded on both sides together.
    pub fn backport_status(
        &self,
        upstream: ObjectId,
        release: ObjectId,
        budget: usize,
        plan: bool,
    ) -> io::Result<BackportReport> {
        self.backport_status_with_preview(upstream, release, budget, plan.into())
    }

    pub fn backport_status_with_preview(
        &self,
        upstream: ObjectId,
        release: ObjectId,
        budget: usize,
        preview: BackportPreview,
    ) -> io::Result<BackportReport> {
        if !(1..=1_000_000).contains(&budget) {
            return Err(invalid(
                "backport status budget must be 1–1,000,000 Commits",
            ));
        }
        let mut graph = Graph::default();
        let up = graph.ancestors(self, upstream, budget)?;
        let rel = graph.ancestors(self, release, budget)?;
        let upstream_side = graph.side(&up, &rel);
        let release_side = graph.side(&rel, &up);
        let mut stats = BackportStats {
            upstream_only: upstream_side.order.len(),
            release_only: release_side.order.len(),
            ..BackportStats::default()
        };
        // Index the release side once.
        let mut signatures: BTreeMap<ObjectId, PatchSignature> = BTreeMap::new();
        let mut by_key: BTreeMap<Key, Vec<ObjectId>> = BTreeMap::new();
        for &id in &release_side.order {
            if graph.parents[&id].len() > 1 {
                stats.merges_skipped += 1;
                continue;
            }
            let signature = self.patch_signature(id)?;
            stats.signatures += 1;
            for fragment in &signature.fragments {
                by_key.entry(fragment.key).or_default().push(id);
                for line in &fragment.lines {
                    by_key.entry(*line).or_default().push(id);
                }
            }
            signatures.insert(id, signature);
        }
        let mut rows = Vec::new();
        let mut selected = BTreeSet::new();
        let mut reverted_excluded = 0;
        for &id in &upstream_side.order {
            if graph.parents[&id].len() > 1 {
                stats.merges_skipped += 1;
                continue;
            }
            let target = self.patch_signature(id)?;
            stats.signatures += 1;
            let commit = load_commit(self, id)?;
            let mut candidates = BTreeSet::new();
            for fragment in &target.fragments {
                for key in [fragment.key, fragment.inverse]
                    .into_iter()
                    .chain(fragment.lines.iter().copied())
                {
                    if let Some(found) = by_key.get(&key) {
                        candidates.extend(found.iter().copied());
                    }
                }
            }
            let mut carriers = Vec::new();
            let mut reverters = Vec::new();
            let mut partial: Option<(ObjectId, crate::patch_identity::Match)> = None;
            for candidate in candidates {
                stats.related_pairs += 1;
                let Some(found) = relate(&target, &signatures[&candidate], false) else {
                    continue;
                };
                if found.relation.carries() {
                    carriers.push((candidate, found));
                } else if found.relation.reverts() {
                    reverters.push(candidate);
                } else if matches!(found.relation, Relation::Partial | Relation::Similar)
                    && partial.is_none_or(|(_, best)| {
                        found.matched * best.total > best.matched * found.total
                    })
                {
                    partial = Some((candidate, found));
                }
            }
            let live = carriers.iter().find(|(carrier, _)| {
                !reverters
                    .iter()
                    .any(|r| graph.reaches(*r, *carrier, &release_side.members))
            });
            let (status, via, relation, reverted_by, matched) = match (live, carriers.first()) {
                (Some((carrier, found)), _) => (
                    if found.relation == Relation::Contains {
                        BackportStatus::Contained
                    } else {
                        BackportStatus::Copied
                    },
                    Some(carrier.to_string()),
                    Some(found.relation),
                    None,
                    found.matched,
                ),
                (None, Some((carrier, found))) => (
                    BackportStatus::Reverted,
                    Some(carrier.to_string()),
                    Some(found.relation),
                    reverters
                        .iter()
                        .find(|r| graph.reaches(**r, *carrier, &release_side.members))
                        .map(ToString::to_string),
                    found.matched,
                ),
                (None, None) => match partial {
                    Some((candidate, found)) => (
                        BackportStatus::Partial,
                        Some(candidate.to_string()),
                        Some(found.relation),
                        None,
                        found.matched,
                    ),
                    None => (BackportStatus::Missing, None, None, None, 0),
                },
            };
            let total = match relation {
                Some(Relation::Similar) => partial.map_or(0, |(_, m)| m.total),
                _ => target.fragments.len(),
            };
            let replay = (preview == BackportPreview::Individual
                && status != BackportStatus::Copied
                && status != BackportStatus::Contained
                && !target.is_empty())
            .then(|| self.preview_replay(&target, release))
            .transpose()?;
            if preview == BackportPreview::Series {
                match status {
                    BackportStatus::Missing | BackportStatus::Partial if !target.is_empty() => {
                        selected.insert(id);
                    }
                    BackportStatus::Reverted => reverted_excluded += 1,
                    _ => {}
                }
            }
            rows.push(BackportRow {
                replay,
                identity: target.identity.to_string(),
                commit: id.to_string(),
                git: commit.git_witness.as_ref().map(|w| hex(&w.source_id)),
                subject: subject(&commit.message),
                fragments: target.fragments.len(),
                status,
                via,
                relation,
                reverted_by,
                matched,
                total,
            });
        }
        let mut counts = BTreeMap::new();
        for row in &rows {
            *counts.entry(row.status).or_default() += 1;
        }
        let series = (preview == BackportPreview::Series)
            .then(|| {
                let ordered = graph.parent_first(&upstream_side.members, &selected)?;
                self.preview_backport_series(release, &ordered, reverted_excluded)
            })
            .transpose()?;
        Ok(BackportReport {
            upstream: upstream.to_string(),
            release: release.to_string(),
            counts,
            rows,
            stats,
            series,
        })
    }
}

#[derive(Default)]
struct Graph {
    parents: BTreeMap<ObjectId, Vec<ObjectId>>,
    seconds: BTreeMap<ObjectId, i64>,
}

impl Graph {
    fn ancestors(
        &mut self,
        repo: &Repository,
        start: ObjectId,
        budget: usize,
    ) -> io::Result<BTreeSet<ObjectId>> {
        let mut set = BTreeSet::from([start]);
        let mut pending = vec![start];
        while let Some(id) = pending.pop() {
            if !self.parents.contains_key(&id) {
                if self.parents.len() >= budget {
                    return Err(invalid(
                        "backport status exceeds its Commit budget; raise --budget",
                    ));
                }
                let commit = load_commit(repo, id)?;
                self.seconds.insert(id, commit.committer.seconds);
                self.parents.insert(id, commit.parents);
            }
            for parent in self.parents[&id].clone() {
                if set.insert(parent) {
                    pending.push(parent);
                }
            }
        }
        Ok(set)
    }

    /// Members of `mine` not in `theirs`, newest committer time first.
    fn side(&self, mine: &BTreeSet<ObjectId>, theirs: &BTreeSet<ObjectId>) -> Side {
        let members: BTreeSet<ObjectId> = mine.difference(theirs).copied().collect();
        let mut order: Vec<ObjectId> = members.iter().copied().collect();
        order.sort_by_key(|id| (std::cmp::Reverse(self.seconds[id]), *id));
        Side { order, members }
    }

    /// Upstream-only parents precede children, even through omitted merges
    /// and with skewed commit times. Order ties without reference to traversal.
    fn parent_first(
        &self,
        members: &BTreeSet<ObjectId>,
        selected: &BTreeSet<ObjectId>,
    ) -> io::Result<Vec<ObjectId>> {
        let mut degree = BTreeMap::new();
        let mut children = BTreeMap::<ObjectId, Vec<ObjectId>>::new();
        let mut ready = BTreeSet::new();
        for &node in members {
            let mut parents = 0usize;
            for parent in &self.parents[&node] {
                if members.contains(parent) {
                    parents += 1;
                    children.entry(*parent).or_default().push(node);
                }
            }
            degree.insert(node, parents);
            if parents == 0 {
                ready.insert((self.seconds[&node], node));
            }
        }
        let mut ordered = Vec::with_capacity(selected.len());
        let mut visited = 0;
        while let Some((_, node)) = ready.pop_first() {
            visited += 1;
            if selected.contains(&node) {
                ordered.push(node);
            }
            for child in children.get(&node).into_iter().flatten() {
                let remaining = degree
                    .get_mut(child)
                    .ok_or_else(|| invalid("invalid backport parent graph"))?;
                *remaining = remaining
                    .checked_sub(1)
                    .ok_or_else(|| invalid("invalid backport parent count"))?;
                if *remaining == 0 {
                    ready.insert((self.seconds[child], *child));
                }
            }
        }
        if visited != members.len() || ordered.len() != selected.len() {
            return Err(invalid(
                "backport ancestry does not admit a parent-first replay order",
            ));
        }
        Ok(ordered)
    }

    /// Whether `from` descends from `to` without leaving `within`.
    fn reaches(&self, from: ObjectId, to: ObjectId, within: &BTreeSet<ObjectId>) -> bool {
        let mut seen = BTreeSet::from([from]);
        let mut pending = vec![from];
        while let Some(id) = pending.pop() {
            if id == to {
                return true;
            }
            for parent in self.parents.get(&id).into_iter().flatten() {
                if within.contains(parent) && seen.insert(*parent) {
                    pending.push(*parent);
                }
            }
        }
        false
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
