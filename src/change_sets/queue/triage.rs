//! Observe order-preserving subsets with fresh scoped Runs. A skipped
//! or structurally blocked candidate is never treated as passing.
use super::{Project, SnapshotSelector, invalid, queue_trial_identity};
use crate::{
    object::ObjectId,
    path::RepoPath,
    project_bisect::{BisectObservation, VerdictScope, classify_fresh},
    run_store::RunStore,
};
use serde::Serialize;
use std::{fs, io, path::Path};
use uuid::Uuid;

pub struct QueueTriage<'a> {
    pub base: &'a SnapshotSelector,
    pub sets: &'a [String],
    pub expected: ObjectId,
    pub pipeline: &'a RepoPath,
    pub component: &'a str,
    pub task: &'a str,
    pub docker: bool,
    pub verdict: VerdictScope,
    /// Maximum candidates, including the base, blocked cases and actual Runs.
    pub budget: usize,
    pub evidence: &'a Path,
}

#[derive(Debug, Serialize)]
pub struct QueueTriageReport {
    pub queue: String,
    pub base: String,
    pub task: String,
    pub verdict: &'static str,
    pub configuration: String,
    pub budget: usize,
    pub combinations: usize,
    pub all_combinations_checked: bool,
    pub conclusive_for_all_compatible_candidates: bool,
    pub baseline_passed: bool,
    pub observed_non_monotone: bool,
    pub observations: Vec<QueueTriageObservation>,
    /// Indices into observations, not claims about unsampled combinations.
    pub minimal_observed_failures: Vec<usize>,
    pub maximal_observed_passes: Vec<usize>,
}

#[derive(Debug, Serialize)]
pub struct QueueTriageObservation {
    pub sets: Vec<String>,
    pub plan: Option<String>,
    pub snapshot: Option<String>,
    pub content: Option<String>,
    pub run: Option<Uuid>,
    pub status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

impl Project {
    /// A review probe does not publish, prepare or authorize a Project ref.
    pub fn triage_change_queue(&self, spec: QueueTriage<'_>) -> io::Result<QueueTriageReport> {
        if spec.budget == 0 {
            return Err(invalid("queue triage needs a positive candidate budget"));
        }
        let frozen = self.freeze_change_queue(spec.base, spec.sets)?;
        if frozen.report.id != spec.expected.to_string() {
            return Err(invalid(
                "queue triage differs from the exact expected ordered plan",
            ));
        }
        let exact_base = SnapshotSelector::Id(frozen.base.id);
        let initial = self.pipeline_from_snapshot(&frozen.base, spec.component, spec.pipeline)?;
        if initial.definition.uses_oci() != spec.docker
            || !initial
                .definition
                .tasks
                .iter()
                .any(|task| task.name == spec.task)
        {
            return Err(invalid(
                "queue triage task or provider does not match the exact baseline pipeline",
            ));
        }
        let evidence = self.queue_target(&frozen.base, spec.evidence)?;
        fs::create_dir(&evidence)?;
        crate::io::publish_new(
            &evidence.join("PLAN.json"),
            &serde_json::to_vec_pretty(&frozen.report).map_err(io::Error::other)?,
        )?;
        let runtime = RunStore::open(&evidence, true)?;
        let width = spec.sets.len();
        let combinations = 1usize << width;
        let mut report = QueueTriageReport {
            queue: frozen.report.id.clone(),
            base: frozen.report.base.clone(),
            task: spec.task.to_owned(),
            verdict: if spec.verdict == VerdictScope::Task {
                "task"
            } else {
                "run"
            },
            configuration: initial.config.to_string(),
            budget: spec.budget,
            combinations,
            all_combinations_checked: false,
            conclusive_for_all_compatible_candidates: false,
            baseline_passed: false,
            observed_non_monotone: false,
            observations: Vec::new(),
            minimal_observed_failures: Vec::new(),
            maximal_observed_passes: Vec::new(),
        };
        let mut states = vec![0_u8; combinations];
        let mut observed_masks = Vec::new();
        for mask in schedule(width, spec.budget) {
            let indices = (0..width)
                .filter(|i| mask & (1 << i) != 0)
                .collect::<Vec<_>>();
            let selected = indices
                .iter()
                .map(|&i| spec.sets[i].clone())
                .collect::<Vec<_>>();
            let subset = if mask == 0 {
                None
            } else {
                let subset = self.freeze_change_queue(&exact_base, &selected)?;
                if !subset
                    .report
                    .prefixes
                    .iter()
                    .zip(&indices)
                    .all(|(actual, &i)| {
                        let pinned = &frozen.report.prefixes[i];
                        actual.change_set == pinned.change_set
                            && actual.selection == pinned.selection
                    })
                {
                    return Err(invalid(
                        "a queued Change Set moved after the exact triage plan",
                    ));
                }
                Some(subset)
            };
            let (snapshot, plan) = match &subset {
                Some(subset) => (
                    subset.prefixes.last().and_then(Option::as_ref),
                    subset.report.id.as_str(),
                ),
                None => (Some(&frozen.base), frozen.report.id.as_str()),
            };
            let mut observation = QueueTriageObservation {
                sets: selected,
                plan: subset.as_ref().map(|_| plan.to_owned()),
                snapshot: snapshot.map(|s| s.id.to_string()),
                content: snapshot.map(|s| s.content.to_string()),
                run: None,
                status: "structurally_blocked",
                problem: None,
            };
            if let Some(snapshot) = snapshot {
                match self.pipeline_from_snapshot(snapshot, spec.component, spec.pipeline) {
                    Err(e) => {
                        observation.status = "pipeline_unavailable";
                        observation.problem = Some(e.to_string());
                    }
                    Ok(mut handling) => {
                        if handling.config != initial.config
                            || handling.pipeline != initial.pipeline
                        {
                            observation.status = "configuration_changed";
                        } else {
                            handling.history = queue_trial_identity(
                                plan.parse().map_err(io::Error::other)?,
                                indices.len(),
                                snapshot.id,
                            );
                            match runtime.run_composition(&handling, |into| {
                                self.materialize_exact(snapshot, into).map(|_| ())
                            }) {
                                Err(e) => {
                                    observation.status = "inconclusive";
                                    observation.problem = Some(e.to_string());
                                }
                                Ok(run) => {
                                    if run.full_coverage
                                        || run.history != handling.history.to_string()
                                        || run.content != snapshot.content.to_string()
                                    {
                                        return Err(invalid(
                                            "queue triage Run did not preserve exact scoped evidence",
                                        ));
                                    }
                                    observation.run = Some(run.id);
                                    let mut classified = BisectObservation {
                                        snapshot: snapshot.id.to_string(),
                                        passed: Vec::new(),
                                        failed: Vec::new(),
                                        inconclusive: Vec::new(),
                                    };
                                    classify_fresh(
                                        &run,
                                        spec.task,
                                        run.id,
                                        spec.docker,
                                        spec.verdict,
                                        &mut classified,
                                    );
                                    observation.status = if !classified.passed.is_empty() {
                                        states[mask] = 1;
                                        "passed"
                                    } else if !classified.failed.is_empty() {
                                        states[mask] = 2;
                                        "failed"
                                    } else {
                                        "inconclusive"
                                    };
                                }
                            }
                        }
                    }
                }
            }
            crate::io::publish_new(
                &evidence.join(format!("case-{mask:04x}.json")),
                &serde_json::to_vec_pretty(&observation).map_err(io::Error::other)?,
            )?;
            report.observations.push(observation);
            observed_masks.push(mask);
            if mask == 0 {
                report.baseline_passed = states[0] == 1;
                if !report.baseline_passed {
                    break;
                }
            }
        }
        report.all_combinations_checked = report.observations.len() == combinations;
        report.conclusive_for_all_compatible_candidates = report.all_combinations_checked
            && report
                .observations
                .iter()
                .all(|case| matches!(case.status, "passed" | "failed" | "structurally_blocked"));
        if report.baseline_passed {
            let (fail, pass, non_monotone) = extrema(&states, &observed_masks, width);
            report.minimal_observed_failures = fail;
            report.maximal_observed_passes = pass;
            report.observed_non_monotone = non_monotone;
        }
        crate::io::publish_new(
            &evidence.join("REPORT.json"),
            &serde_json::to_vec_pretty(&report).map_err(io::Error::other)?,
        )?;
        Ok(report)
    }
}

fn schedule(width: usize, budget: usize) -> Vec<usize> {
    let all = (1usize << width) - 1;
    let mut queued = vec![false; all + 1];
    let mut order = Vec::new();
    let mut push = |mask: usize| {
        if order.len() < budget && !queued[mask] {
            queued[mask] = true;
            order.push(mask);
        }
    };
    push(0);
    push(all);
    for bit in 0..width {
        push(1 << bit);
    }
    for bit in 0..width {
        push(all ^ (1 << bit));
    }
    // The existing queue-size bound on width also bounds the schedule.
    // Small combinations get first chance after the complementary controls.
    for cardinality in 2..width {
        for mask in 1..all {
            if mask.count_ones() as usize == cardinality {
                push(mask);
            }
        }
    }
    order
}

fn extrema(states: &[u8], observed: &[usize], width: usize) -> (Vec<usize>, Vec<usize>, bool) {
    let mut fail = states.iter().map(|s| *s == 2).collect::<Vec<_>>();
    let mut pass = states.iter().map(|s| *s == 1).collect::<Vec<_>>();
    // Subset and superset transforms are O(n*2^n), not quadratic in
    // observed candidates. Unknowns are never filled speculatively.
    for bit in 0..width {
        for mask in 0..states.len() {
            if mask & (1 << bit) != 0 {
                fail[mask] |= fail[mask ^ (1 << bit)];
            } else {
                pass[mask] |= pass[mask | (1 << bit)];
            }
        }
    }
    let mut minimal = Vec::new();
    let mut maximal = Vec::new();
    let mut non_monotone = false;
    for (i, &mask) in observed.iter().enumerate() {
        let strict_failure = (0..width).any(|b| mask & (1 << b) != 0 && fail[mask ^ (1 << b)]);
        let strict_success = (0..width).any(|b| mask & (1 << b) == 0 && pass[mask | (1 << b)]);
        if states[mask] == 2 {
            non_monotone |= strict_success;
            if !strict_failure {
                minimal.push(i);
            }
        }
        if mask != 0 && states[mask] == 1 && !strict_success {
            maximal.push(i);
        }
    }
    (minimal, maximal, non_monotone)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subset_transform_matches_pairwise_witness_oracle_on_partial_lattices() {
        let mut random = 1_u32;
        for width in 1..=8 {
            for _ in 0..40 {
                let states: Vec<u8> = (0..(1 << width))
                    .map(|_| {
                        random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        ((random >> 17) % 3) as u8
                    })
                    .collect();
                let observed: Vec<_> = (0..states.len())
                    .rev()
                    .filter(|&i| states[i] != 0)
                    .collect();
                let mut fail = Vec::new();
                let mut pass = Vec::new();
                let mut non_monotone = false;
                for (i, &mask) in observed.iter().enumerate() {
                    let failed_with_fewer = observed
                        .iter()
                        .any(|&a| a != mask && a & mask == a && states[a] == 2);
                    let passed_with_more = observed
                        .iter()
                        .any(|&a| a != mask && a & mask == mask && states[a] == 1);
                    if states[mask] == 2 {
                        if !failed_with_fewer {
                            fail.push(i);
                        }
                        non_monotone |= passed_with_more;
                    }
                    if mask != 0 && states[mask] == 1 && !passed_with_more {
                        pass.push(i);
                    }
                }
                assert_eq!(
                    extrema(&states, &observed, width),
                    (fail, pass, non_monotone)
                );
            }
            let full = schedule(width, 1 << width);
            assert_eq!(
                full.iter()
                    .copied()
                    .collect::<std::collections::BTreeSet<_>>()
                    .len(),
                1 << width
            );
            assert_eq!(schedule(width, 2), [0, (1 << width) - 1]);
        }
    }
}
