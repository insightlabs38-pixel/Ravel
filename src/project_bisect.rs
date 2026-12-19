//! Read-only Project regression search over explicit recorded local Run evidence.
use crate::{
    project::{METADATA, Project},
    project_manifest::valid_name,
    run_store::{RunStore, VERIFIED_OCI_FAILURE},
    snapshots::SnapshotSelector,
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};
use uuid::Uuid;

#[derive(Debug, Serialize)]
pub struct BisectReport {
    pub status: &'static str,
    pub task: String,
    pub pipeline: String,
    pub config: String,
    pub provider: &'static str,
    pub snapshots: usize,
    pub latest_good: Option<String>,
    pub earliest_bad: Option<String>,
    pub next: Option<String>,
    pub observations: Vec<BisectObservation>,
    pub changed_components: Vec<Uuid>,
}

#[derive(Debug, Serialize)]
pub struct BisectObservation {
    pub snapshot: String,
    pub passed: Vec<Uuid>,
    pub failed: Vec<Uuid>,
    pub inconclusive: Vec<Uuid>,
}

impl Project {
    pub fn bisect_evidence(
        &self,
        good: &SnapshotSelector,
        bad: &SnapshotSelector,
        task: &str,
        ids: &[Uuid],
    ) -> io::Result<BisectReport> {
        if !valid_name(task) || !(2..=256).contains(&ids.len()) {
            return invalid("Project bisect needs a valid task and 2–256 explicit Run IDs");
        }
        let (history, _, _) = self.exchange_selection(bad)?;
        let from = self.resolve_snapshot(good)?.id;
        let start = history.iter().position(|s| s.id == from).ok_or_else(|| {
            io::Error::other("Project bisect good bound is not an ancestor of the bad bound")
        })?;
        if start + 1 == history.len() {
            return invalid("Project bisect needs distinct good and bad bounds");
        }
        let range = &history[start..];
        let known: BTreeMap<_, _> = range
            .iter()
            .enumerate()
            .map(|(i, s)| (s.id.to_string(), i))
            .collect();
        let store = RunStore::open(&self.info().root.join(METADATA), false)?;
        let mut ordered = BTreeMap::<usize, BisectObservation>::new();
        let mut identity = None;
        let mut docker = false;
        let mut uniq = BTreeSet::new();
        for &id in ids {
            if !uniq.insert(id) {
                return invalid("duplicate Project bisect Run ID");
            }
            let run = store.receipt(id)?;
            let at = *known.get(&run.history).ok_or_else(|| {
                io::Error::other("bisect Run is outside the exact selected ancestry")
            })?;
            if range[at].content.to_string() != run.content {
                return invalid("bisect Run content does not match its Snapshot");
            }
            let keys = (run.pipeline, run.config);
            if let Some(expected) = &identity {
                if expected != &keys {
                    return invalid(
                        "bisect Runs must use the same pinned pipeline and configuration",
                    );
                }
            } else {
                docker = store.definition(id)?.uses_oci();
                identity = Some(keys);
            }
            let observation = ordered.entry(at).or_insert_with(|| BisectObservation {
                snapshot: range[at].id.to_string(),
                passed: Vec::new(),
                failed: Vec::new(),
                inconclusive: Vec::new(),
            });
            let mut matching = run.attempts.iter().filter(|a| a.task == task);
            let attempt = matching.next();
            if !run.full_coverage || matching.next().is_some() {
                observation.inconclusive.push(id);
            } else if attempt.is_some_and(|a| a.state == "succeeded") && run.state == "succeeded" {
                observation.passed.push(id);
            } else if run.state == "failed"
                && attempt.is_some_and(|a| {
                    a.state == "failed"
                        && a.exit_code.is_some_and(|code| {
                            if docker {
                                (1..=124).contains(&code)
                            } else {
                                code > 0
                            }
                        })
                        && a.reason.as_deref()
                            == Some(if docker {
                                VERIFIED_OCI_FAILURE
                            } else {
                                "command failed"
                            })
                })
            {
                observation.failed.push(id);
            } else {
                observation.inconclusive.push(id);
            }
        }
        let (pipeline, config) =
            identity.ok_or_else(|| io::Error::other("missing bisect pipeline"))?;
        let latest_good = ordered
            .iter()
            .rfind(|(_, o)| !o.passed.is_empty())
            .map(|(&i, _)| i);
        let earliest_bad = ordered
            .iter()
            .find(|(_, o)| !o.failed.is_empty())
            .map(|(&i, _)| i);
        let flaky = ordered
            .values()
            .any(|o| !o.passed.is_empty() && !o.failed.is_empty());
        let anchored = ordered.get(&0).is_some_and(|o| !o.passed.is_empty())
            && ordered
                .get(&(range.len() - 1))
                .is_some_and(|o| !o.failed.is_empty());
        let mut next = None;
        let mut changed_components = Vec::new();
        let status = if flaky {
            "flaky"
        } else if !anchored {
            "missing_boundary_evidence"
        } else if let (Some(g), Some(b)) = (latest_good, earliest_bad) {
            if b <= g {
                "non_monotone"
            } else if b == g + 1 {
                let before: BTreeMap<_, _> =
                    range[g].pins.iter().map(|p| (p.component, p)).collect();
                let after: BTreeMap<_, _> =
                    range[b].pins.iter().map(|p| (p.component, p)).collect();
                let all: BTreeSet<_> = before.keys().chain(after.keys()).copied().collect();
                changed_components
                    .extend(all.into_iter().filter(|id| before.get(id) != after.get(id)));
                "adjacent_observed_boundary"
            } else {
                // An inconclusive exact Run does not make its Snapshot pass or fail.
                // Prefer an untested midpoint; retry the midpoint if all are inconclusive.
                let mid = g + (b - g) / 2;
                let i = ((g + 1)..b)
                    .filter(|i| !ordered.contains_key(i))
                    .min_by_key(|i| i.abs_diff(mid))
                    .unwrap_or(mid);
                next = Some(range[i].id.to_string());
                "probe_needed"
            }
        } else {
            "missing_boundary_evidence"
        };
        Ok(BisectReport {
            status,
            task: task.into(),
            pipeline,
            config,
            provider: if docker { "docker" } else { "trusted_host" },
            snapshots: range.len(),
            latest_good: latest_good.map(|i| range[i].id.to_string()),
            earliest_bad: earliest_bad.map(|i| range[i].id.to_string()),
            next,
            changed_components,
            observations: ordered.into_values().collect(),
        })
    }
}

fn invalid<T>(message: &str) -> io::Result<T> {
    Err(io::Error::new(io::ErrorKind::InvalidInput, message))
}
