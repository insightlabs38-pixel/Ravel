//! Controlled interventions between two exact observed Project compositions.
use super::{
    BisectObservation, BisectProvider, check_project_evidence, classify_fresh, invalid,
    read_evidence,
};
use crate::{
    io::publish_new,
    object::ObjectId,
    path::RepoPath,
    pipeline::PipelinePlan,
    project::{METADATA, Project, bindings},
    run_store::RunStore,
    snapshot_identity::Snapshot,
    snapshots::{SnapshotSelector, bound_repository},
};
use serde::Serialize;
use std::{collections::BTreeMap, fs, io, path::Path};
use uuid::Uuid;

pub struct CompositionExperiment<'a> {
    pub good: &'a SnapshotSelector,
    pub bad: &'a SnapshotSelector,
    pub task: &'a str,
    pub anchors: &'a [Uuid],
    pub path: &'a RepoPath,
    pub component: &'a str,
    pub provider: BisectProvider,
    pub budget: u8,
    pub repeats: u8,
    pub into: &'a Path,
}

#[derive(Debug, Serialize)]
pub struct CompositionReport {
    pub good: String,
    pub bad: String,
    pub task: String,
    pub pipeline: String,
    pub configuration: String,
    pub provider: &'static str,
    pub changes: Vec<PinChange>,
    pub observations: Vec<CompositionObservation>,
    pub fully_observed: bool,
    pub non_monotone: bool,
    pub unstable: bool,
    pub minimal_observed_failures: Vec<Vec<String>>,
}

#[derive(Debug, Serialize)]
pub struct PinChange {
    pub component: String,
    pub before: String,
    pub after: String,
}

#[derive(Debug, Serialize)]
pub struct CompositionObservation {
    pub selected: Vec<String>,
    pub identity: String,
    pub effective_content: String,
    pub passes: Vec<Uuid>,
    pub failures: Vec<Uuid>,
    pub inconclusive: Vec<Uuid>,
    pub status: &'static str,
}

struct Planned {
    mask: usize,
    snapshot: Snapshot,
    pipeline: PipelinePlan,
}

impl Project {
    /// Test explicitly pinned interventions, never a published Snapshot or
    /// protected qualification. Every fresh Run stays in a separate ledger.
    pub fn bisect_composition(
        &self,
        spec: CompositionExperiment<'_>,
    ) -> io::Result<CompositionReport> {
        check_project_evidence(spec.task, spec.anchors)?;
        if !(1..=32).contains(&spec.budget) || !(1..=2).contains(&spec.repeats) {
            return invalid(
                "composition experiment needs a 1–32 Run budget and one or two repeats",
            );
        }
        let (good, bad) = self.snapshot_pair(spec.good, spec.bad)?;
        if good.project != self.info().id
            || bad.project != good.project
            || good.id == bad.id
            || good.manifest != bad.manifest
        {
            return invalid(
                "composition experiment needs different Snapshots with one exact Project manifest",
            );
        }
        let good_key = good.id.to_string();
        let bad_key = bad.id.to_string();
        let evidence = read_evidence(
            &self.info().root.join(METADATA),
            spec.task,
            spec.anchors,
            |run| {
                if run.history == good_key && run.content == good.content.to_string() {
                    Ok(0)
                } else if run.history == bad_key && run.content == bad.content.to_string() {
                    Ok(1)
                } else {
                    invalid("composition anchor Run differs from the exact endpoints")
                }
            },
        )?;
        if evidence.docker != (spec.provider == BisectProvider::Docker) {
            return invalid("composition experiment provider differs from the accepted anchors");
        }
        let a = evidence
            .ordered
            .get(&0)
            .ok_or_else(|| io::Error::other("a passing anchor is required"))?;
        let b = evidence
            .ordered
            .get(&1)
            .ok_or_else(|| io::Error::other("a failing anchor is required"))?;
        if a.passed.is_empty()
            || b.failed.is_empty()
            || !a.failed.is_empty()
            || !b.passed.is_empty()
            || !a.inconclusive.is_empty()
            || !b.inconclusive.is_empty()
        {
            return invalid("composition anchors need clean passing and failing task evidence");
        }

        let manifest = self.snapshot_manifest(good.manifest)?;
        let mut changed = Vec::new();
        let mut positions = BTreeMap::new();
        for (i, (older, newer)) in good.pins.iter().zip(&bad.pins).enumerate() {
            if older.component != newer.component || older.repository != newer.repository {
                return invalid("composition endpoint pins are not aligned");
            }
            if older.tree != newer.tree {
                let component = manifest
                    .manifest
                    .components
                    .iter()
                    .find(|row| row.id == older.component)
                    .ok_or_else(|| io::Error::other("composition component is missing"))?;
                positions.insert(i, changed.len());
                changed.push(PinChange {
                    component: component.name.clone(),
                    before: older.commit.to_string(),
                    after: newer.commit.to_string(),
                });
            }
        }
        if !(2..=4).contains(&changed.len()) {
            return invalid("composition experiment requires 2–4 changed component trees");
        }
        let names = |mask: usize| {
            changed
                .iter()
                .enumerate()
                .filter(|(i, _)| mask & (1 << i) != 0)
                .map(|(_, row)| row.component.clone())
                .collect::<Vec<_>>()
        };
        let all = (1 << changed.len()) - 1;
        let mut masks: Vec<usize> = (1..all).collect();
        masks.sort_unstable_by_key(|mask| (mask.count_ones(), *mask));

        // Every candidate's task and provider are checked before starting any
        // probe. A changing pipeline is not an independent source intervention.
        let mut planned = Vec::with_capacity(masks.len());
        for mask in masks {
            let pins = good
                .pins
                .iter()
                .zip(&bad.pins)
                .enumerate()
                .map(|(i, (before, after))| {
                    if positions.get(&i).is_some_and(|bit| mask & (1 << *bit) != 0) {
                        *after
                    } else {
                        *before
                    }
                })
                .collect();
            let snapshot = Snapshot::assemble(&manifest, vec![good.id, bad.id], pins)?;
            let mut pipeline = self.pipeline_from_snapshot(&snapshot, spec.component, spec.path)?;
            if pipeline.pipeline.to_string() != evidence.pipeline
                || pipeline.config.to_string() != evidence.config
                || pipeline.definition.uses_oci() != evidence.docker
            {
                return invalid("composition changes the exact pipeline or its provider");
            }
            pipeline.history = hypothesis_id(good.id, bad.id, snapshot.id);
            planned.push(Planned {
                mask,
                snapshot,
                pipeline,
            });
        }

        let into = self.create_composition_ledger(spec.into, &good)?;
        let plan_rows: Vec<_> = planned
            .iter()
            .map(|row| {
                serde_json::json!({
                    "selected":names(row.mask),"identity":row.pipeline.history.to_string(),
                    "effective_content":row.pipeline.content.to_string(),
                })
            })
            .collect();
        write_json(
            &into.join("PLAN.json"),
            &serde_json::json!({
                "schema":1,"project":self.info().id,"good":good_key,"bad":bad_key,
                "task":spec.task,"anchors":spec.anchors,"pipeline":evidence.pipeline,
                "configuration":evidence.config,"provider":spec.provider.name(),
                "repeats":spec.repeats,"budget":spec.budget,"changes":changed,"candidates":plan_rows,
            }),
        )?;
        let store = RunStore::open(&into, true)?;
        let mut rows = BTreeMap::new();
        rows.insert(
            0,
            (
                observation(Vec::new(), good_key.clone(), good.content, a),
                1,
            ),
        );
        rows.insert(
            all,
            (observation(names(all), bad_key.clone(), bad.content, b), 1),
        );
        let mut remaining = spec.budget;
        for row in planned {
            let mut bucket = BisectObservation {
                snapshot: row.pipeline.history.to_string(),
                passed: Vec::new(),
                failed: Vec::new(),
                inconclusive: Vec::new(),
            };
            for _ in 0..remaining.min(spec.repeats) {
                remaining -= 1;
                let receipt = store.run_composition(&row.pipeline, |dest| self.materialize_exact(&row.snapshot, dest).map(|_| ()))
                    .map_err(|error| io::Error::new(error.kind(), format!("experiment stopped; plan and recorded Runs retained at {}: {error}", into.display())))?;
                if receipt.full_coverage
                    || receipt.history != bucket.snapshot
                    || receipt.content != row.pipeline.content.to_string()
                    || receipt
                        .impact
                        .as_ref()
                        .and_then(|x| x.get("composition_experiment"))
                        .and_then(|x| x.as_str())
                        != Some(bucket.snapshot.as_str())
                {
                    return Err(io::Error::other(
                        "composition Run has an unexpected scope or identity",
                    ));
                }
                classify_fresh(
                    &receipt,
                    spec.task,
                    receipt.id,
                    evidence.docker,
                    &mut bucket,
                );
            }
            rows.insert(
                row.mask,
                (
                    observation(
                        names(row.mask),
                        bucket.snapshot.clone(),
                        row.snapshot.content,
                        &bucket,
                    ),
                    spec.repeats,
                ),
            );
        }

        let mut states = vec!["untested"; all + 1];
        for (&mask, (row, repeats)) in &mut rows {
            row.status = state(row, *repeats);
            states[mask] = row.status;
        }
        let (fully_observed, non_monotone, unstable, minima) = classify_lattice(&states);
        let minimal_observed_failures = minima.into_iter().map(names).collect();
        let report = CompositionReport {
            good: good_key,
            bad: bad_key,
            task: spec.task.into(),
            pipeline: evidence.pipeline,
            configuration: evidence.config,
            provider: spec.provider.name(),
            changes: changed,
            observations: rows.into_values().map(|(row, _)| row).collect(),
            fully_observed,
            non_monotone,
            unstable,
            minimal_observed_failures,
        };
        write_json(&into.join("REPORT.json"), &report)?;
        Ok(report)
    }

    fn create_composition_ledger(
        &self,
        into: &Path,
        source: &Snapshot,
    ) -> io::Result<std::path::PathBuf> {
        let leaf = into
            .file_name()
            .ok_or_else(|| io::Error::other("experiment needs a fresh destination name"))?;
        let parent = into
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let dest = fs::canonicalize(parent)?.join(leaf);
        let overlapping = |root: &Path| dest.starts_with(root) || root.starts_with(&dest);
        let local = bindings(&self.connection()?)?;
        if overlapping(&self.info().root) {
            return invalid("experiment ledger must be independent of the Project root");
        }
        for pin in &source.pins {
            let repo = bound_repository(&local, pin.component, pin.repository)?;
            if overlapping(&repo.info().root) || overlapping(repo.pool().root()) {
                return invalid(
                    "experiment ledger must be independent of component repositories and pools",
                );
            }
        }
        fs::create_dir(&dest)?;
        Ok(dest)
    }
}

fn hypothesis_id(good: ObjectId, bad: ObjectId, synthetic: ObjectId) -> ObjectId {
    let mut h = blake3::Hasher::new();
    h.update(b"RAVEL\0COMPOSITION-EXPERIMENT\0v1\0");
    h.update(&good.0);
    h.update(&bad.0);
    h.update(&synthetic.0);
    ObjectId(*h.finalize().as_bytes())
}
fn write_json(path: &Path, contents: &impl Serialize) -> io::Result<()> {
    publish_new(
        path,
        &serde_json::to_vec_pretty(contents).map_err(io::Error::other)?,
    )
}
fn observation(
    names: Vec<String>,
    identity: String,
    content: ObjectId,
    row: &BisectObservation,
) -> CompositionObservation {
    CompositionObservation {
        selected: names,
        identity,
        effective_content: content.to_string(),
        passes: row.passed.clone(),
        failures: row.failed.clone(),
        inconclusive: row.inconclusive.clone(),
        status: "untested",
    }
}
fn state(row: &CompositionObservation, repeats: u8) -> &'static str {
    if !row.passes.is_empty() && !row.failures.is_empty() {
        "unstable"
    } else if !row.inconclusive.is_empty() {
        "inconclusive"
    } else if row.passes.len() >= usize::from(repeats) {
        "pass"
    } else if row.failures.len() >= usize::from(repeats) {
        "fail"
    } else if !row.passes.is_empty() || !row.failures.is_empty() {
        "under_sampled"
    } else {
        "untested"
    }
}
fn classify_lattice(states: &[&str]) -> (bool, bool, bool, Vec<usize>) {
    let complete = states.iter().all(|s| matches!(*s, "pass" | "fail"));
    let flaky = states.contains(&"unstable");
    let non_monotone = states.iter().enumerate().any(|(a, &who)| {
        who == "fail"
            && states
                .iter()
                .enumerate()
                .any(|(b, &other)| a != b && a & b == a && other == "pass")
    });
    let minima = states
        .iter()
        .enumerate()
        .filter_map(|(mask, &who)| {
            (who == "fail"
                && states.iter().enumerate().all(|(smaller, &other)| {
                    smaller == mask || smaller & mask != smaller || other == "pass"
                }))
            .then_some(mask)
        })
        .collect();
    (complete, non_monotone, flaky, minima)
}

#[cfg(test)]
mod tests {
    use super::classify_lattice;
    #[test]
    fn minima_require_every_subset_and_allow_non_monotonicity() {
        assert_eq!(
            classify_lattice(&["pass", "pass", "pass", "fail"]),
            (true, false, false, vec![3])
        );
        assert_eq!(
            classify_lattice(&["pass", "pass", "untested", "fail"]),
            (false, false, false, vec![])
        );
        assert_eq!(
            classify_lattice(&[
                "pass", "fail", "pass", "pass", "pass", "unstable", "fail", "fail"
            ]),
            (false, true, true, vec![1, 6])
        );
    }
}
