//! Speculative exact replays: would a missing change apply as is?
use super::{PatchSignature, Presence, State};
use crate::{
    object::ObjectId,
    patch_identity::{Relation, relate},
    repository::Repository,
};
use serde::Serialize;
use std::{collections::BTreeMap, io};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplayOutcome {
    /// The change replays without conflicts.
    Clean,
    /// The exact replay stops on conflicts.
    Conflicted,
    /// The replay would change nothing: the content is already there.
    NoChange,
}

#[derive(Debug, Serialize)]
pub struct ReplayConflict {
    pub path: String,
    pub kind: String,
}

/// An in-memory three-way replay of one Commit's change onto another Commit.
/// Nothing is written: no Blob, Tree, Commit, ref, index or worktree.
#[derive(Debug, Serialize)]
pub struct ReplayPreview {
    pub onto: String,
    pub outcome: ReplayOutcome,
    pub changed_paths: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<ReplayConflict>,
    /// For a clean replay: whether the result would introduce exactly the
    /// target's patch identity (an exact copy), and how many of its
    /// fragments it would carry otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exact: Option<bool>,
    pub matched: usize,
    pub total: usize,
}

impl Repository {
    /// Speculatively replay `target`'s first-parent change onto `onto`.
    pub fn preview_replay(
        &self,
        target: &PatchSignature,
        onto: ObjectId,
    ) -> io::Result<ReplayPreview> {
        if target.merge || target.is_empty() {
            return Err(invalid(
                "only a non-empty, non-merge change can be replayed",
            ));
        }
        let label = "trace-preview"
            .parse()
            .map_err(|_| io::Error::other("invalid internal preview label"))?;
        let planned = self.plan_replay_exact(label, Some(onto), target.commit, target.parent)?;
        let total = target.fragments.len();
        if !planned.plan.conflicts.is_empty() {
            return Ok(ReplayPreview {
                onto: onto.to_string(),
                outcome: ReplayOutcome::Conflicted,
                changed_paths: planned.changed.len(),
                conflicts: planned
                    .plan
                    .conflicts
                    .iter()
                    .map(|c| ReplayConflict {
                        path: c.path.as_str().to_owned(),
                        kind: format!("{:?}", c.kind),
                    })
                    .collect(),
                exact: None,
                matched: 0,
                total,
            });
        }
        let before = self.tree_files(Some(onto))?;
        let mut pending = BTreeMap::new();
        for (path, bytes) in &planned.plan.synthesized {
            if let Some((_, id)) = planned.plan.files.get(path) {
                pending.insert(*id, bytes.clone());
            }
        }
        let result = self.speculative_signature(&before, &planned.plan.files, &pending)?;
        if result.is_empty() {
            return Ok(ReplayPreview {
                onto: onto.to_string(),
                outcome: ReplayOutcome::NoChange,
                changed_paths: 0,
                conflicts: Vec::new(),
                exact: Some(false),
                matched: 0,
                total,
            });
        }
        let found = relate(target, &result, false);
        Ok(ReplayPreview {
            onto: onto.to_string(),
            outcome: ReplayOutcome::Clean,
            changed_paths: planned.changed.len(),
            conflicts: Vec::new(),
            exact: Some(result.identity == target.identity),
            matched: found.map_or(0, |m| {
                if m.relation.carries() || m.relation == Relation::Partial {
                    m.matched
                } else {
                    0
                }
            }),
            total,
        })
    }
}

/// Whether a history lacks the whole change, so a replay preview helps.
pub fn needs_replay(state: &State) -> bool {
    !matches!(
        state.presence,
        Presence::Carried | Presence::PartiallyReverted | Presence::Ambiguous
    )
}

impl ReplayPreview {
    pub(crate) fn copy(&self) -> Self {
        Self {
            onto: self.onto.clone(),
            outcome: self.outcome,
            changed_paths: self.changed_paths,
            conflicts: self
                .conflicts
                .iter()
                .map(|c| ReplayConflict {
                    path: c.path.clone(),
                    kind: c.kind.clone(),
                })
                .collect(),
            exact: self.exact,
            matched: self.matched,
            total: self.total,
        }
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
