//! Controlled interventions between two exact observed Project compositions.
mod ledger;
use super::{
    BisectObservation, BisectProvider, EvidenceScope, check_project_evidence, classify_fresh,
    invalid, read_evidence,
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
    pub budget: u32,
    pub repeats: u8,
    pub verdict: super::VerdictScope,
    pub compact_ledger: bool,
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
    pub search: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verdict: Option<&'static str>,
    pub changes: Vec<PinChange>,
    pub observations: Vec<CompositionObservation>,
    pub fully_observed: bool,
    pub non_monotone: bool,
    pub unstable: bool,
    pub minimal_observed_failures: Vec<Vec<String>>,
    pub single_removal_witnesses: Vec<Vec<String>>,
    // Keep persisted PLAN/REPORT bytes compatible with existing ledgers.
    #[serde(skip)]
    pub recommendation: Option<ObservedPassingComposition>,
}

#[derive(Debug, Serialize)]
pub struct ObservedPassingComposition {
    pub base: String,
    pub manifest: String,
    pub hypothesis: String,
    pub effective_content: String,
    pub verdict_scope: &'static str,
    pub selected_newer: Vec<String>,
    pub exact_pins: Vec<ObservedPassingPin>,
    pub passing_runs: Vec<Uuid>,
}

#[derive(Debug, Serialize)]
pub struct ObservedPassingPin {
    pub component: String,
    pub repository: Uuid,
    pub commit: String,
    pub tree: String,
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
    mask: u64,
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
        self.bisect_composition_with(spec, false, false, false)
    }

    pub fn bisect_composition_adaptive(
        &self,
        spec: CompositionExperiment<'_>,
    ) -> io::Result<CompositionReport> {
        self.bisect_composition_with(spec, true, false, false)
    }

    /// Continue an independently pinned adaptive experiment without replaying
    /// completed observations or importing its Runs as validation evidence.
    pub fn resume_bisect_composition(
        &self,
        spec: CompositionExperiment<'_>,
    ) -> io::Result<CompositionReport> {
        self.bisect_composition_with(spec, true, true, false)
    }

    /// After refining one observed failing composition, seek distinct
    /// failures among remaining pins without assuming monotonicity.
    pub fn bisect_composition_disjoint(
        &self,
        spec: CompositionExperiment<'_>,
        resume: bool,
    ) -> io::Result<CompositionReport> {
        self.bisect_composition_with(spec, true, resume, true)
    }

    fn bisect_composition_with(
        &self,
        spec: CompositionExperiment<'_>,
        adaptive: bool,
        resume: bool,
        disjoint: bool,
    ) -> io::Result<CompositionReport> {
        #[cfg(windows)]
        spec.provider.require_windows_host()?;
        check_project_evidence(spec.task, spec.anchors)?;
        if spec.budget == 0 || spec.repeats == 0 {
            return invalid("composition requires a positive Run budget and repetition count");
        }
        let search = if disjoint {
            "adaptive_disjoint"
        } else if adaptive {
            "adaptive"
        } else {
            "exhaustive"
        };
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
            EvidenceScope::project(),
            spec.verdict,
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
        if !(2..=64).contains(&changed.len()) {
            return invalid("composition requires 2–64 changed trees");
        }
        let names = |mask: u64| {
            changed
                .iter()
                .enumerate()
                .filter(|(i, _)| mask & (1 << i) != 0)
                .map(|(_, row)| row.component.clone())
                .collect::<Vec<_>>()
        };
        let all = u64::MAX >> (64 - changed.len());
        let assemble = |mask| {
            let pins = good
                .pins
                .iter()
                .zip(&bad.pins)
                .enumerate()
                .map(|(i, (older, newer))| {
                    if positions.get(&i).is_some_and(|bit| mask & (1 << *bit) != 0) {
                        *newer
                    } else {
                        *older
                    }
                })
                .collect();
            Snapshot::assemble(&manifest, vec![good.id, bad.id], pins)
        };
        let plan_one = |mask| {
            let snapshot = assemble(mask)?;
            let mut pipeline = self.pipeline_from_snapshot(&snapshot, spec.component, spec.path)?;
            if pipeline.pipeline.to_string() != evidence.pipeline
                || pipeline.config.to_string() != evidence.config
                || pipeline.definition.uses_oci() != evidence.docker
            {
                return invalid("composition changes the exact pipeline or its provider");
            }
            pipeline.history = hypothesis_id(good.id, bad.id, snapshot.id);
            Ok(Planned {
                mask,
                snapshot,
                pipeline,
            })
        };
        let planned = if adaptive {
            // With one manifest and two fixed versions of every component,
            // freeze both pipeline variants before launching an adaptive probe.
            plan_one(0)?;
            plan_one(all)?;
            Vec::new()
        } else {
            let admitted = usize::try_from(spec.budget.div_ceil(u32::from(spec.repeats)))
                .map_err(io::Error::other)?;
            exhaustive_prefix(changed.len(), all, admitted)
                .into_iter()
                .map(plan_one)
                .collect::<io::Result<Vec<_>>>()?
        };

        let into = self.composition_ledger(spec.into, &good, resume)?;
        let plan_rows: Vec<_> = planned
            .iter()
            .map(|row| {
                serde_json::json!({
                    "selected":names(row.mask),"identity":row.pipeline.history.to_string(),
                    "effective_content":row.pipeline.content.to_string(),
                })
            })
            .collect();
        let mut plan = serde_json::json!({
            "schema":1,"resume_protocol":u8::from(adaptive),"project":self.info().id,
            "good":good_key,"bad":bad_key,"task":spec.task,"anchors":spec.anchors,
            "pipeline":evidence.pipeline,"configuration":evidence.config,
            "provider":spec.provider.name(),"component":spec.component,"path":spec.path.as_str(),
            "repeats":spec.repeats,"budget":spec.budget,"search":search,"changes":changed,
            "candidates":plan_rows,
        });
        if spec.verdict == super::VerdictScope::Task {
            plan["verdict"] = serde_json::Value::String("task".into());
        }
        if spec.compact_ledger {
            // Old/default ledgers retain byte-identical plan scope on resume.
            plan["discard_conclusive_checkouts"] = serde_json::Value::Bool(true);
        }
        // Do not create a lock in an unrelated or mismatched directory.
        if resume {
            ledger::check_plan(&into, &plan, spec.budget)?;
        }
        let _lease = adaptive.then(|| ledger::acquire(&into)).transpose()?;
        if resume {
            ledger::check_plan(&into, &plan, spec.budget)?;
        } else {
            write_json(&into.join("PLAN.json"), &plan)?;
        }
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
        if resume {
            let probes = ledger::known_probes(&into, all, spec.budget, plan_one, names)?;
            let mut retained = BTreeMap::new();
            for probe in probes.values() {
                retained.insert(
                    probe.mask,
                    BisectObservation {
                        snapshot: probe.pipeline.history.to_string(),
                        passed: Vec::new(),
                        failed: Vec::new(),
                        inconclusive: Vec::new(),
                    },
                );
            }
            ledger::visit_retained_runs(&store, &probes, spec.budget, |mask, receipt| {
                remaining -= 1;
                let entry = retained
                    .get_mut(&mask)
                    .ok_or_else(|| io::Error::other("unknown retained probe"))?;
                let id = receipt.id;
                classify_fresh(
                    &receipt,
                    spec.task,
                    id,
                    evidence.docker,
                    spec.verdict,
                    entry,
                );
                discard_conclusive_capture(spec.compact_ledger, &into, id, entry)?;
                Ok(())
            })?;
            let mut incomplete = 0;
            for probe in probes.values() {
                let evidence = &retained[&probe.mask];
                let count =
                    evidence.passed.len() + evidence.failed.len() + evidence.inconclusive.len();
                if count > usize::from(spec.repeats) {
                    return invalid("adaptive probe exceeded its original repetition setting");
                }
                incomplete += usize::from(count < usize::from(spec.repeats));
                rows.insert(
                    probe.mask,
                    (
                        observation(
                            names(probe.mask),
                            evidence.snapshot.clone(),
                            probe.snapshot.content,
                            evidence,
                        ),
                        spec.repeats,
                    ),
                );
            }
            if incomplete > 1 {
                return invalid("adaptive ledger contains more than one unfinished serial probe");
            }
        }
        let mut planned = planned.into_iter();
        loop {
            let row = if adaptive {
                if remaining == 0 {
                    break;
                }
                let seen = rows
                    .iter()
                    .map(|(&mask, (row, n))| (mask, state(row, *n)))
                    .collect();
                let pending = rows.iter().find_map(|(&mask, (row, n))| {
                    (mask != 0 && mask != all && sample_count(row) < usize::from(*n))
                        .then_some(mask)
                });
                let Some(mask) = pending.or_else(|| {
                    if disjoint {
                        disjoint_candidate(&seen, all)
                    } else {
                        adaptive_candidate(&seen)
                    }
                }) else {
                    break;
                };
                let next = plan_one(mask)?;
                ledger::record_probe(&into, &next, &names(mask))?;
                next
            } else {
                let Some(next) = planned.next() else {
                    break;
                };
                next
            };
            let previous = rows.get(&row.mask).map(|(prior, _)| prior);
            let mut bucket = BisectObservation {
                snapshot: row.pipeline.history.to_string(),
                passed: previous
                    .map(|prior| prior.passes.clone())
                    .unwrap_or_default(),
                failed: previous
                    .map(|prior| prior.failures.clone())
                    .unwrap_or_default(),
                inconclusive: previous
                    .map(|prior| prior.inconclusive.clone())
                    .unwrap_or_default(),
            };
            let needed = spec.repeats - previous.map_or(0, |prior| sample_count(prior) as u8);
            for _ in 0..remaining.min(u32::from(needed)) {
                remaining -= 1;
                let receipt = store.run_composition(&row.pipeline, |dest| self.materialize_exact(&row.snapshot, dest).map(|_| ()))
                    .map_err(|error| io::Error::new(error.kind(), format!("experiment stopped; plan and recorded Runs retained at {}: {error}", into.display())))?;
                ledger::verify_receipt(&row, &receipt)?;
                classify_fresh(
                    &receipt,
                    spec.task,
                    receipt.id,
                    evidence.docker,
                    spec.verdict,
                    &mut bucket,
                );
                discard_conclusive_capture(spec.compact_ledger, &into, receipt.id, &bucket)?;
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

        let states = rows
            .iter_mut()
            .map(|(&mask, (row, repeats))| {
                row.status = state(row, *repeats);
                (mask, row.status)
            })
            .collect::<BTreeMap<_, _>>();
        let (fully_observed, non_monotone, unstable, minima) =
            classify_sparse(&states, changed.len());
        let minimal_observed_failures = minima.into_iter().map(names).collect();
        let single_removal_witnesses = states
            .iter()
            .filter(|entry| {
                let (&mask, &observed) = *entry;
                observed == "fail"
                    && (0..64)
                        .filter(|bit| mask & (1 << bit) != 0)
                        .all(|bit| states.get(&(mask & !(1 << bit))) == Some(&"pass"))
            })
            .map(|(&mask, _)| names(mask))
            .collect();
        let recommendation = states
            .iter()
            .filter(|&(&mask, state)| mask != 0 && mask != all && *state == "pass")
            .map(|(&mask, _)| mask)
            .min_by_key(|&mask| (std::cmp::Reverse(mask.count_ones()), mask))
            .map(|mask| -> io::Result<ObservedPassingComposition> {
                let row = &rows[&mask].0;
                let snapshot = assemble(mask)?;
                if snapshot.content.to_string() != row.effective_content
                    || hypothesis_id(good.id, bad.id, snapshot.id).to_string() != row.identity
                {
                    return invalid("passing observation differs from its reassembled exact pins");
                }
                let exact_pins = snapshot
                    .pins
                    .iter()
                    .map(|pin| {
                        let component = manifest
                            .manifest
                            .components
                            .iter()
                            .find(|component| component.id == pin.component)
                            .ok_or_else(|| {
                                io::Error::other("passing composition pin is unbound")
                            })?;
                        Ok(ObservedPassingPin {
                            component: component.name.clone(),
                            repository: pin.repository,
                            commit: pin.commit.to_string(),
                            tree: pin.tree.to_string(),
                        })
                    })
                    .collect::<io::Result<Vec<_>>>()?;
                Ok(ObservedPassingComposition {
                    base: bad_key.clone(),
                    manifest: manifest.id.to_string(),
                    hypothesis: row.identity.clone(),
                    effective_content: row.effective_content.clone(),
                    verdict_scope: if spec.verdict == super::VerdictScope::Task {
                        "task"
                    } else {
                        "run"
                    },
                    selected_newer: row.selected.clone(),
                    exact_pins,
                    passing_runs: row.passes.clone(),
                })
            })
            .transpose()?;
        let report = CompositionReport {
            good: good_key,
            bad: bad_key,
            task: spec.task.into(),
            pipeline: evidence.pipeline,
            configuration: evidence.config,
            provider: spec.provider.name(),
            search,
            verdict: (spec.verdict == super::VerdictScope::Task).then_some("task"),
            changes: changed,
            observations: rows.into_values().map(|(row, _)| row).collect(),
            fully_observed,
            non_monotone,
            unstable,
            minimal_observed_failures,
            single_removal_witnesses,
            recommendation,
        };
        if resume {
            ledger::prove_report(&into.join(format!("REPORT-{}.json", spec.budget)), &report)?;
        } else {
            write_json(&into.join("REPORT.json"), &report)?;
        }
        Ok(report)
    }

    fn composition_ledger(
        &self,
        into: &Path,
        source: &Snapshot,
        resume: bool,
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
        if resume {
            if !fs::symlink_metadata(&dest)?.is_dir() {
                return invalid("adaptive ledger is not an ordinary directory");
            }
        } else {
            fs::create_dir(&dest)?;
        }
        Ok(dest)
    }
}

fn discard_conclusive_capture(
    compact: bool,
    ledger: &Path,
    id: Uuid,
    observations: &BisectObservation,
) -> io::Result<()> {
    if compact
        && (observations.passed.last() == Some(&id) || observations.failed.last() == Some(&id))
    {
        ledger::discard_capture(ledger, id).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("could not compact checkout for Run {id}; evidence retained: {error}"),
            )
        })?;
    }
    Ok(())
}

/// Ordered proper subsets up to the admitted Run frontier. Do not allocate
/// or iterate the full lattice when many component trees changed.
fn exhaustive_prefix(width: usize, all: u64, admitted: usize) -> Vec<u64> {
    let mut masks = Vec::new();
    for size in 1..width {
        let mut mask = (1u64 << size) - 1;
        while mask < all && masks.len() < admitted {
            masks.push(mask);
            let low = mask & mask.wrapping_neg();
            let Some(higher) = mask.checked_add(low) else {
                break;
            };
            // Advance to the numerically next mask of this cardinality.
            mask = higher | (((higher ^ mask) >> 2) / low);
        }
        if masks.len() == admitted {
            break;
        }
    }
    masks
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
        passes: sorted_runs(&row.passed),
        failures: sorted_runs(&row.failed),
        inconclusive: sorted_runs(&row.inconclusive),
        status: "untested",
    }
}
fn sorted_runs(runs: &[Uuid]) -> Vec<Uuid> {
    let mut values = runs.to_vec();
    values.sort_unstable();
    values
}

fn sample_count(row: &CompositionObservation) -> usize {
    row.passes.len() + row.failures.len() + row.inconclusive.len()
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
// Passing sets are never evidence for an unobserved set.
fn adaptive_candidate(seen: &BTreeMap<u64, &str>) -> Option<u64> {
    let witness = seen
        .iter()
        .filter(|(_, state)| **state == "fail")
        .map(|(&mask, _)| mask)
        .min_by_key(|mask| (mask.count_ones(), *mask))?;
    refine_candidate(seen, witness)
}

fn disjoint_candidate(seen: &BTreeMap<u64, &str>, mut eligible: u64) -> Option<u64> {
    while eligible != 0 {
        let known_failure = seen
            .iter()
            .filter(|&(&mask, state)| *state == "fail" && mask & eligible == mask)
            .map(|(&mask, _)| mask)
            .min_by_key(|mask| (mask.count_ones(), *mask));
        if let Some(witness) = known_failure {
            if let Some(next) = refine_candidate(seen, witness) {
                return Some(next);
            }
            // This objective is disjointness, not proof the closed witness
            // is globally minimal or unique.
            eligible &= !witness;
        } else {
            if !seen.contains_key(&eligible) {
                return Some(eligible);
            }
            // A passing or inconclusive complement is not evidence for
            // any smaller composition in a non-monotone system.
            return refine_candidate(seen, eligible);
        }
    }
    None
}

fn refine_candidate(seen: &BTreeMap<u64, &str>, witness: u64) -> Option<u64> {
    let bits: Vec<u64> = (0..64)
        .map(|n| 1u64 << n)
        .filter(|bit| bit & witness != 0)
        .collect();
    if bits.len() > 1 {
        let mut groups = 2;
        loop {
            let width = bits.len().div_ceil(groups);
            for chunk in bits.chunks(width) {
                let part = chunk.iter().fold(0u64, |mask, &bit| mask | bit);
                for next in [part, witness & !part] {
                    if next != 0 && next != witness && !seen.contains_key(&next) {
                        return Some(next);
                    }
                }
            }
            if width == 1 {
                break;
            }
            groups *= 2;
        }
    }
    // Finish checking the proper subsets of a small discovered witness.
    if bits.len() <= 8 {
        let mut sub = witness;
        while sub != 0 {
            sub = sub.wrapping_sub(1) & witness;
            if !seen.contains_key(&sub) {
                return Some(sub);
            }
        }
    }
    None
}

fn classify_sparse(seen: &BTreeMap<u64, &str>, width: usize) -> (bool, bool, bool, Vec<u64>) {
    let complete = seen.len() as u128 == 1u128 << width
        && seen.values().all(|s| matches!(*s, "pass" | "fail"));
    let unstable = seen.values().any(|s| *s == "unstable");
    let non_monotone = seen.iter().any(|(&a, &value)| {
        value == "fail"
            && seen
                .iter()
                .any(|(&b, &other)| a != b && a & b == a && other == "pass")
    });
    let minima = seen
        .iter()
        .filter_map(|(&mask, &value)| {
            if value != "fail" {
                return None;
            }
            // Count exact observed passing subsets without allocating the lattice.
            let passing = seen
                .iter()
                .filter(|entry| {
                    let (&before, &state) = *entry;
                    before != mask && before & mask == before && state == "pass"
                })
                .count() as u128;
            (passing == (1u128 << mask.count_ones()) - 1).then_some(mask)
        })
        .collect();
    (complete, non_monotone, unstable, minima)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_exhaustive_frontier_matches_full_lattices_without_the_wide_allocation() {
        for width in 2..=10 {
            let all = (1u64 << width) - 1;
            let mut truth: Vec<_> = (1..all).collect();
            truth.sort_unstable_by_key(|mask| (mask.count_ones(), *mask));
            for budget in [0, 1, 7, 32, 255, 1024] {
                assert_eq!(
                    exhaustive_prefix(width, all, budget),
                    truth.iter().copied().take(budget).collect::<Vec<_>>()
                );
            }
        }
        let wide = exhaustive_prefix(64, u64::MAX, 67);
        assert_eq!(&wide[..64], &(0..64).map(|i| 1u64 << i).collect::<Vec<_>>());
        assert_eq!(&wide[64..], &[3, 5, 6]);
    }

    #[test]
    fn disjoint_search_finds_a_second_witness_contained_in_a_passing_complement() {
        let state = |mask: u64| {
            if (mask & 3 == 3 && mask & 4 == 0) || mask & 40 == 40 {
                "fail"
            } else {
                "pass"
            }
        };
        let run = |disjoint: bool| {
            let mut seen = BTreeMap::from([(0, "pass"), (63, "fail")]);
            for _ in 0..32 {
                let next = if disjoint {
                    disjoint_candidate(&seen, 63)
                } else {
                    adaptive_candidate(&seen)
                };
                let Some(mask) = next else { break };
                assert!(seen.insert(mask, state(mask)).is_none());
            }
            seen
        };
        let baseline = run(false);
        let tested = run(true);
        assert_eq!(classify_sparse(&baseline, 6).3, [40]);
        let (complete, non_monotone, unstable, witnesses) = classify_sparse(&tested, 6);
        assert!(!complete && non_monotone && !unstable);
        assert_eq!(witnesses, [3, 40]);
        assert_eq!(tested[&(63 & !40)], "pass");
        assert!(tested.len() < 32);
    }

    fn classify_lattice(states: &[&'static str]) -> (bool, bool, bool, Vec<u64>) {
        let known = states
            .iter()
            .enumerate()
            .map(|(mask, &state)| (mask as u64, state))
            .collect();
        classify_sparse(&known, states.len().ilog2() as usize)
    }

    #[test]
    fn adaptive_checks_an_interaction_without_enumerating_the_lattice() {
        let all = 255u64;
        let pair = 0b100001;
        let mut states = BTreeMap::from([(0, "pass"), (all, "fail")]);
        while let Some(next) = adaptive_candidate(&states) {
            assert!(states.len() < 40);
            assert!(!states.contains_key(&next));
            states.insert(next, if next & pair == pair { "fail" } else { "pass" });
        }
        let (complete, non_monotone, unstable, minima) = classify_sparse(&states, 8);
        assert!(!complete && !non_monotone && !unstable);
        assert_eq!(minima, [pair]);
        assert!(
            classify_sparse(&BTreeMap::from([(0, "pass"), (u64::MAX, "fail")]), 64)
                .3
                .is_empty()
        );
    }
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
