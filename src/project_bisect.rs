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
        let evidence = read_evidence(&self.info().root.join(METADATA), task, ids, |run| {
            let at = *known.get(&run.history).ok_or_else(|| {
                io::Error::other("bisect Run is outside the exact selected ancestry")
            })?;
            if range[at].content.to_string() != run.content {
                return invalid("bisect Run content does not match its Snapshot");
            }
            Ok(at)
        })?;
        let Evidence {
            pipeline,
            config,
            docker,
            ordered,
        } = evidence;
        let Boundary {
            status,
            latest_good,
            earliest_bad,
            next,
        } = boundary(range.len(), &ordered);
        let mut changed_components = Vec::new();
        if status == "adjacent_observed_boundary" {
            if let (Some(g), Some(b)) = (latest_good, earliest_bad) {
                let before: BTreeMap<_, _> =
                    range[g].pins.iter().map(|p| (p.component, p)).collect();
                let after: BTreeMap<_, _> =
                    range[b].pins.iter().map(|p| (p.component, p)).collect();
                let all: BTreeSet<_> = before.keys().chain(after.keys()).copied().collect();
                changed_components
                    .extend(all.into_iter().filter(|id| before.get(id) != after.get(id)));
            }
        }
        Ok(BisectReport {
            status,
            task: task.into(),
            pipeline,
            config,
            provider: if docker { "docker" } else { "trusted_host" },
            snapshots: range.len(),
            latest_good: latest_good.map(|i| range[i].id.to_string()),
            earliest_bad: earliest_bad.map(|i| range[i].id.to_string()),
            next: next.map(|i| range[i].id.to_string()),
            changed_components,
            observations: ordered.into_values().collect(),
        })
    }
}

#[cfg(unix)]
#[derive(Clone, Copy, Eq, PartialEq)]
pub enum BisectProvider {
    TrustedHost,
    Docker,
}

#[cfg(unix)]
pub struct BisectProbeSpec<'a> {
    pub component: &'a str,
    pub path: &'a crate::path::RepoPath,
    pub provider: BisectProvider,
    pub budget: u8,
}

#[cfg(unix)]
#[derive(Debug, Serialize)]
pub struct BisectProbes {
    pub report: BisectReport,
    pub runs: Vec<Uuid>,
    pub stop: &'static str,
}

#[cfg(unix)]
impl Project {
    /// Probe published history only, after checked endpoint evidence and explicit
    /// provider authorization. A caller resumes with the returned Run IDs.
    pub fn bisect_probe(
        &self,
        good: &SnapshotSelector,
        bad: &SnapshotSelector,
        task: &str,
        prior: &[Uuid],
        spec: BisectProbeSpec<'_>,
    ) -> io::Result<BisectProbes> {
        if !(1..=12).contains(&spec.budget)
            || prior.len().saturating_add(usize::from(spec.budget)) > 256
        {
            return invalid("Project bisect needs a 1–12 Run budget within the 256-evidence limit");
        }
        // Ref selectors may move after the first command. All later probes and
        // reports use immutable IDs, including if a pipeline modifies other data.
        let good = SnapshotSelector::Id(self.resolve_snapshot(good)?.id);
        let bad = SnapshotSelector::Id(self.resolve_snapshot(bad)?.id);
        let mut evidence = prior.to_vec();
        let mut report = self.bisect_evidence(&good, &bad, task, &evidence)?;
        let docker = spec.provider == BisectProvider::Docker;
        let provider = if docker { "docker" } else { "trusted_host" };
        if report.provider != provider {
            return invalid("bisect provider must match the explicit original Run evidence");
        }

        let metadata = self.info().root.join(METADATA);
        let mut fresh = Vec::new();
        let stop = loop {
            let Some(next) = report.next.as_deref() else {
                break "no_next_probe";
            };
            if fresh.len() == usize::from(spec.budget) {
                break "budget_reached";
            }
            if report.observations.iter().any(|seen| seen.snapshot == next) {
                // The advisory tool can suggest a human retest, but never
                // automatically repeat inconclusive work on the same Snapshot.
                break "only_inconclusive_candidates";
            }
            let exact = SnapshotSelector::Id(next.parse().map_err(io::Error::other)?);
            let plan = match self.pipeline_plan(&exact, spec.component, spec.path) {
                Ok(plan) => plan,
                Err(error) if error.kind() == io::ErrorKind::NotFound => break "pipeline_missing",
                Err(error) => return Err(error),
            };
            if report.pipeline != plan.pipeline.to_string()
                || report.config != plan.config.to_string()
                || plan.definition.uses_oci() != docker
            {
                break "pipeline_changed";
            }
            let store = RunStore::open(&metadata, true)?;
            let materialize = |destination: &std::path::Path| {
                self.materialize_snapshot(&exact, destination).map(|_| ())
            };
            let run = if docker {
                store.run_local_docker(&plan, materialize)?
            } else {
                store.run_trusted_host(&plan, materialize)?
            };
            fresh.push(run.id);
            evidence.push(run.id);
            report = self.bisect_evidence(&good, &bad, task, &evidence)?;
        };
        Ok(BisectProbes {
            report,
            runs: fresh,
            stop,
        })
    }
}

/// Advisory search over one explicit first-parent path. Merged side
/// commits are not silently flattened into a fictitious total order.
#[derive(Debug, Serialize)]
pub struct CommitBisectReport {
    pub status: &'static str,
    pub task: String,
    pub pipeline: String,
    pub config: String,
    pub provider: &'static str,
    pub commits: usize,
    pub latest_good: Option<String>,
    pub earliest_bad: Option<String>,
    pub next: Option<String>,
    pub observations: Vec<CommitObservation>,
}

#[derive(Debug, Serialize)]
pub struct CommitObservation {
    pub commit: String,
    pub passed: Vec<Uuid>,
    pub failed: Vec<Uuid>,
    pub inconclusive: Vec<Uuid>,
}

impl crate::repository::Repository {
    pub fn bisect_evidence(
        &self,
        good: &crate::selector::Revision,
        bad: &crate::selector::Revision,
        task: &str,
        ids: &[Uuid],
    ) -> io::Result<CommitBisectReport> {
        if !valid_name(task) || !(2..=256).contains(&ids.len()) {
            return invalid("repository bisect needs a valid task and 2–256 explicit Run IDs");
        }
        let metadata = self.info().root.join(".ravel");
        let mut db = crate::repository::database_read_only(&metadata)?;
        let read = db.transaction().map_err(crate::repository::sql_error)?;
        let from = crate::selector::resolve(self, &read, good)?;
        let mut tip = crate::selector::resolve(self, &read, bad)?;
        read.commit().map_err(crate::repository::sql_error)?;
        if from == tip {
            return invalid("repository bisect needs distinct good and bad bounds");
        }
        let mut range = Vec::new();
        let mut seen = BTreeSet::new();
        loop {
            if range.len() == 4096 || !seen.insert(tip) {
                return invalid("repository bisect first-parent path exceeds bounds or repeats");
            }
            let commit = crate::history::load_commit(self, tip)?;
            range.push((
                tip.to_string(),
                crate::pipeline::repo_source_content(commit.root).to_string(),
            ));
            if tip == from {
                break;
            }
            tip = *commit.parents.first().ok_or_else(|| {
                io::Error::other(
                    "repository bisect good bound is not on the bad bound's first-parent path",
                )
            })?;
        }
        range.reverse();
        let known: BTreeMap<_, _> = range
            .iter()
            .enumerate()
            .map(|(i, (id, _))| (id.as_str(), i))
            .collect();
        let evidence = read_evidence(&metadata, task, ids, |run| {
            let at = *known.get(run.history.as_str()).ok_or_else(|| {
                io::Error::other("bisect Run is outside the exact first-parent path")
            })?;
            if range[at].1 != run.content {
                return invalid("bisect Run content does not match its Commit");
            }
            Ok(at)
        })?;
        let Evidence {
            pipeline,
            config,
            docker,
            ordered,
        } = evidence;
        let result = boundary(range.len(), &ordered);
        Ok(CommitBisectReport {
            status: result.status,
            task: task.into(),
            pipeline,
            config,
            provider: if docker { "docker" } else { "trusted_host" },
            commits: range.len(),
            latest_good: result.latest_good.map(|i| range[i].0.clone()),
            earliest_bad: result.earliest_bad.map(|i| range[i].0.clone()),
            next: result.next.map(|i| range[i].0.clone()),
            observations: ordered
                .into_values()
                .map(|o| CommitObservation {
                    commit: o.snapshot,
                    passed: o.passed,
                    failed: o.failed,
                    inconclusive: o.inconclusive,
                })
                .collect(),
        })
    }
}

struct Evidence {
    pipeline: String,
    config: String,
    docker: bool,
    ordered: BTreeMap<usize, BisectObservation>,
}

fn read_evidence(
    metadata: &std::path::Path,
    task: &str,
    ids: &[Uuid],
    position: impl Fn(&crate::run_store::RunReceipt) -> io::Result<usize>,
) -> io::Result<Evidence> {
    let store = RunStore::open_read_only(metadata)?;
    let mut ordered = BTreeMap::new();
    let mut identity = None;
    let mut docker = false;
    let mut uniq = BTreeSet::new();
    for &id in ids {
        if !uniq.insert(id) {
            return invalid("duplicate bisect Run ID");
        }
        let run = store.receipt(id)?;
        let at = position(&run)?;
        let keys = (run.pipeline.clone(), run.config.clone());
        if let Some(expected) = &identity {
            if expected != &keys {
                return invalid("bisect Runs must use the same pinned pipeline and configuration");
            }
        } else {
            docker = store.definition(id)?.uses_oci();
            identity = Some(keys);
        }
        let observation = ordered.entry(at).or_insert_with(|| BisectObservation {
            snapshot: run.history.clone(),
            passed: Vec::new(),
            failed: Vec::new(),
            inconclusive: Vec::new(),
        });
        classify(&run, task, id, docker, observation);
    }
    let (pipeline, config) = identity.ok_or_else(|| io::Error::other("missing bisect pipeline"))?;
    Ok(Evidence {
        pipeline,
        config,
        docker,
        ordered,
    })
}

fn classify(
    run: &crate::run_store::RunReceipt,
    task: &str,
    id: Uuid,
    docker: bool,
    observation: &mut BisectObservation,
) {
    let mut matching = run.attempts.iter().filter(|a| a.task == task);
    let attempt = matching.next();
    if !run.full_coverage
        || run.cache_of.is_some()
        || !run.task_replays.is_empty()
        || matching.next().is_some()
    {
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

struct Boundary {
    status: &'static str,
    latest_good: Option<usize>,
    earliest_bad: Option<usize>,
    next: Option<usize>,
}

fn boundary(len: usize, evidence: &BTreeMap<usize, BisectObservation>) -> Boundary {
    let latest_good = evidence
        .iter()
        .rfind(|(_, o)| !o.passed.is_empty())
        .map(|(&i, _)| i);
    let earliest_bad = evidence
        .iter()
        .find(|(_, o)| !o.failed.is_empty())
        .map(|(&i, _)| i);
    let flaky = evidence
        .values()
        .any(|o| !o.passed.is_empty() && !o.failed.is_empty());
    let anchored = evidence.get(&0).is_some_and(|o| !o.passed.is_empty())
        && evidence
            .get(&(len - 1))
            .is_some_and(|o| !o.failed.is_empty());
    let mut next = None;
    let status = if flaky {
        "flaky"
    } else if !anchored {
        "missing_boundary_evidence"
    } else if let (Some(g), Some(b)) = (latest_good, earliest_bad) {
        if b <= g {
            "non_monotone"
        } else if b == g + 1 {
            "adjacent_observed_boundary"
        } else {
            // Prefer an untested midpoint. Inconclusive outcomes are never used as labels.
            let midpoint = g + (b - g) / 2;
            next = Some(
                ((g + 1)..b)
                    .filter(|i| !evidence.contains_key(i))
                    .min_by_key(|i| i.abs_diff(midpoint))
                    .unwrap_or(midpoint),
            );
            "probe_needed"
        }
    } else {
        "missing_boundary_evidence"
    };
    Boundary {
        status,
        latest_good,
        earliest_bad,
        next,
    }
}

fn invalid<T>(message: &str) -> io::Result<T> {
    Err(io::Error::new(io::ErrorKind::InvalidInput, message))
}
