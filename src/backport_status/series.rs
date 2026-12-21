//! A read-only ordered replay prefix for release engineering.
use crate::{
    change_trace::{ReplayConflict, ReplayOutcome},
    history::load_commit,
    merge::{MERGE_SYNTHESIS_LIMIT, projected_tree_id},
    object::ObjectId,
    repository::Repository,
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};

#[derive(Debug, Serialize)]
pub struct BackportSeries {
    pub release: String,
    pub start_tree: String,
    /// Exact last conflict-free tree. It has not been written to storage.
    pub prefix_tree: String,
    pub considered: usize,
    pub completed: usize,
    pub remaining: usize,
    /// Reverts may be intentional; never synthesize their reapplication.
    pub reverted_excluded: usize,
    pub steps: Vec<BackportSeriesStep>,
}

#[derive(Debug, Serialize)]
pub struct BackportSeriesStep {
    pub source: String,
    pub before_tree: String,
    pub after_tree: Option<String>,
    pub outcome: ReplayOutcome,
    pub changed_paths: usize,
    pub exact_patch: Option<bool>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<ReplayConflict>,
}

impl Repository {
    pub(super) fn preview_backport_series(
        &self,
        release: ObjectId,
        ordered: &[ObjectId],
        reverted_excluded: usize,
    ) -> io::Result<BackportSeries> {
        let mut root = load_commit(self, release)?.root;
        let start = root;
        let mut before = if ordered.is_empty() {
            Default::default()
        } else {
            self.tree_files(Some(release))?
        };
        let mut pending = BTreeMap::new();
        let mut steps = Vec::new();
        let mut completed = 0;
        for &source in ordered {
            let target = self.patch_signature(source)?;
            if target.merge {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "backport series has a merge without a selected mainline",
                ));
            }
            let before_tree = root.to_string();
            let planned =
                self.plan_replay_after_preview(source, target.parent, &before, &pending)?;
            let plan = planned.plan;
            if !plan.conflicts.is_empty() {
                steps.push(BackportSeriesStep {
                    source: source.to_string(),
                    before_tree,
                    after_tree: None,
                    outcome: ReplayOutcome::Conflicted,
                    changed_paths: planned.changed.len(),
                    exact_patch: None,
                    conflicts: plan
                        .conflicts
                        .into_iter()
                        .map(|conflict| ReplayConflict {
                            path: conflict.path.as_str().to_owned(),
                            kind: format!("{:?}", conflict.kind),
                        })
                        .collect(),
                });
                break;
            }
            let outcome = if planned.changed.is_empty() {
                ReplayOutcome::NoChange
            } else {
                ReplayOutcome::Clean
            };
            for (path, bytes) in plan.synthesized {
                let id = plan.files[&path].1;
                pending.entry(id).or_insert(bytes);
            }
            let exact_patch = if outcome == ReplayOutcome::Clean {
                root = projected_tree_id(&plan.files)?;
                self.speculative_signature(&before, &plan.files, &pending)?
                    .identity
                    == target.identity
            } else {
                false
            };
            if !pending.is_empty() {
                let retained: BTreeSet<_> = plan
                    .files
                    .values()
                    .map(|&(_, id)| id)
                    .filter(|id| pending.contains_key(id))
                    .collect();
                pending.retain(|id, _| retained.contains(id));
                if pending.values().map(Vec::len).sum::<usize>() > MERGE_SYNTHESIS_LIMIT {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "backport series exceeds the live synthesized-content budget",
                    ));
                }
            }
            completed += 1;
            before = plan.files;
            steps.push(BackportSeriesStep {
                source: source.to_string(),
                before_tree,
                after_tree: Some(root.to_string()),
                outcome,
                changed_paths: planned.changed.len(),
                exact_patch: Some(exact_patch),
                conflicts: Vec::new(),
            });
        }
        Ok(BackportSeries {
            release: release.to_string(),
            start_tree: start.to_string(),
            prefix_tree: root.to_string(),
            considered: ordered.len(),
            completed,
            remaining: ordered.len() - completed,
            reverted_excluded,
            steps,
        })
    }
}
