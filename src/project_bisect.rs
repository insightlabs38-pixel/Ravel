//! Regression search over exact local Run evidence, with explicitly authorized probes.
use crate::{
    object::ObjectId,
    project::{METADATA, ManifestVersion, Project},
    project_manifest::valid_name,
    project_manifest_delta::describe_manifest_change,
    run_store::{RunStore, VERIFIED_OCI_FAILURE},
    snapshots::SnapshotSelector,
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};
use uuid::Uuid;

#[cfg(any(unix, all(windows, feature = "windows-host")))]
mod composition;
#[cfg(any(unix, all(windows, feature = "windows-host")))]
pub use composition::{CompositionExperiment, CompositionReport};

pub use crate::project_manifest_delta::{
    ManifestComponentDelta as BisectComponentChange, ManifestDelta as BisectManifestChange,
};

#[derive(Debug, Serialize)]
pub struct BisectReport {
    pub status: &'static str,
    pub task: String,
    pub pipeline: String,
    pub config: String,
    pub provider: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evidence_scope: Option<&'static str>,
    pub snapshots: usize,
    pub latest_good: Option<String>,
    pub earliest_bad: Option<String>,
    pub next: Option<String>,
    pub observations: Vec<BisectObservation>,
    pub changed_components: Vec<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub manifest_change: Option<BisectManifestChange>,
}

#[derive(Debug, Serialize)]
pub struct BisectObservation {
    pub snapshot: String,
    pub passed: Vec<Uuid>,
    pub failed: Vec<Uuid>,
    pub inconclusive: Vec<Uuid>,
}

struct ProjectBisectRange {
    snapshots: Vec<crate::snapshot_identity::Snapshot>,
    positions: BTreeMap<String, usize>,
    manifests: BTreeMap<ObjectId, ManifestVersion>,
}

impl Project {
    fn bisect_range(
        &self,
        good: &SnapshotSelector,
        bad: &SnapshotSelector,
    ) -> io::Result<ProjectBisectRange> {
        let (snapshots, manifests) = self.bisect_exchange_history(good, bad)?;
        if snapshots.len() < 2 {
            return invalid("Project bisect needs distinct good and bad bounds");
        }
        let positions = snapshots
            .iter()
            .enumerate()
            .map(|(i, row)| (row.id.to_string(), i))
            .collect();
        Ok(ProjectBisectRange {
            snapshots,
            positions,
            manifests,
        })
    }

    pub fn bisect_evidence(
        &self,
        good: &SnapshotSelector,
        bad: &SnapshotSelector,
        task: &str,
        ids: &[Uuid],
    ) -> io::Result<BisectReport> {
        check_project_evidence(task, ids)?;
        self.bisect_frozen_evidence(&self.bisect_range(good, bad)?, task, ids)
    }

    fn bisect_frozen_evidence(
        &self,
        frozen: &ProjectBisectRange,
        task: &str,
        ids: &[Uuid],
    ) -> io::Result<BisectReport> {
        let range = &frozen.snapshots;
        // Continue to check actual Run evidence when it is used. Only the
        // immutable Snapshot ancestry/manifest proof is frozen for this search.
        let scope = EvidenceScope::project();
        let evidence = read_evidence(
            &self.info().root.join(METADATA),
            task,
            ids,
            scope,
            VerdictScope::Run,
            |run| {
                let at = *frozen.positions.get(&run.history).ok_or_else(|| {
                    io::Error::other("bisect Run is outside the exact selected ancestry")
                })?;
                if range[at].content.to_string() != run.content {
                    return invalid("bisect Run content does not match its Snapshot");
                }
                Ok(at)
            },
        )?;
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
        let mut manifest_change = None;
        if status == "adjacent_observed_boundary" {
            if let (Some(g), Some(b)) = (latest_good, earliest_bad) {
                let before: BTreeMap<_, _> =
                    range[g].pins.iter().map(|p| (p.component, p)).collect();
                let after: BTreeMap<_, _> =
                    range[b].pins.iter().map(|p| (p.component, p)).collect();
                let all: BTreeSet<_> = before.keys().chain(after.keys()).copied().collect();
                changed_components
                    .extend(all.into_iter().filter(|id| before.get(id) != after.get(id)));
                let (before_id, after_id) = (range[g].manifest, range[b].manifest);
                if before_id != after_id {
                    let verified = |id| {
                        frozen.manifests.get(&id).ok_or_else(|| {
                            io::Error::other("Project bisect boundary lacks a verified manifest")
                        })
                    };
                    manifest_change = Some(describe_manifest_change(
                        verified(before_id)?,
                        verified(after_id)?,
                    ));
                }
            }
        }
        Ok(BisectReport {
            status,
            task: task.into(),
            pipeline,
            config,
            provider: if docker { "docker" } else { "trusted_host" },
            evidence_scope: scope.label(),
            snapshots: range.len(),
            latest_good: latest_good.map(|i| range[i].id.to_string()),
            earliest_bad: earliest_bad.map(|i| range[i].id.to_string()),
            next: next.map(|i| range[i].id.to_string()),
            changed_components,
            manifest_change,
            observations: ordered.into_values().collect(),
        })
    }
}

#[cfg(test)]
mod manifest_change_tests {
    use super::*;
    use crate::project_manifest::{Component, Manifest};

    #[test]
    fn reports_exact_membership_and_definition_fields_in_component_order() {
        let component = |number, name: &str| Component {
            id: Uuid::from_u128(number),
            repository: Uuid::from_u128(number + 10),
            name: name.into(),
            mount: name.into(),
            role: "source".into(),
            requires: Vec::new(),
            pipeline: None,
            deployment: None,
        };
        let old = Manifest {
            schema: 1,
            id: Uuid::from_u128(100),
            name: "old".into(),
            required_pipeline: None,
            components: vec![
                component(1, "app"),
                component(2, "old-dep"),
                component(4, "unaffected"),
            ],
        };
        let mut new = old.clone();
        new.name = "new".into();
        new.components[0].mount = "nested/app".into();
        new.components[0].requires = vec![Uuid::from_u128(3)];
        new.components[1] = component(3, "new-dep");
        let before = ManifestVersion {
            id: old.identity().unwrap(),
            manifest: old,
        };
        let after = ManifestVersion {
            id: new.identity().unwrap(),
            manifest: new,
        };
        let compared = describe_manifest_change(&before, &after);
        assert_eq!(compared.before, before.id.to_string());
        assert_eq!(compared.after, after.id.to_string());
        assert_eq!(compared.project_fields, ["name"]);
        let rows = compared.components;
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].component, Uuid::from_u128(1));
        assert_eq!(rows[0].kind, "modified");
        assert_eq!(rows[0].fields, ["mount", "requires"]);
        assert_eq!(rows[0].after_mount.as_deref(), Some("nested/app"));
        assert_eq!(rows[1].kind, "removed");
        assert_eq!(rows[1].after_mount, None);
        assert_eq!(rows[2].kind, "added");
        assert_eq!(rows[2].before_mount, None);
    }
}

fn check_project_evidence(task: &str, ids: &[Uuid]) -> io::Result<()> {
    if !valid_name(task) || !(2..=256).contains(&ids.len()) {
        return invalid("Project bisect needs a valid task and 2–256 explicit Run IDs");
    }
    Ok(())
}

#[cfg(any(unix, all(windows, feature = "windows-host")))]
#[derive(Clone, Copy, Eq, PartialEq)]
pub enum BisectProvider {
    TrustedHost,
    Docker,
}

#[cfg(any(unix, all(windows, feature = "windows-host")))]
impl BisectProvider {
    #[cfg(windows)]
    fn require_windows_host(self) -> io::Result<()> {
        if self != Self::TrustedHost {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Windows history probes support only the native trusted-host provider",
            ));
        }
        Ok(())
    }

    fn name(self) -> &'static str {
        match self {
            Self::TrustedHost => "trusted_host",
            Self::Docker => "docker",
        }
    }
}

#[cfg(any(unix, all(windows, feature = "windows-host")))]
pub struct BisectProbeSpec<'a> {
    pub component: &'a str,
    pub path: &'a crate::path::RepoPath,
    pub provider: BisectProvider,
    pub budget: u8,
}

#[cfg(any(unix, all(windows, feature = "windows-host")))]
#[derive(Debug, Serialize)]
pub struct BisectProbes<R = BisectReport> {
    pub report: R,
    pub runs: Vec<Uuid>,
    pub stop: &'static str,
}

#[cfg(any(unix, all(windows, feature = "windows-host")))]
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
        #[cfg(windows)]
        spec.provider.require_windows_host()?;
        if !(1..=12).contains(&spec.budget)
            || prior.len().saturating_add(usize::from(spec.budget)) > 256
        {
            return invalid("Project bisect needs a 1–12 Run budget within the 256-evidence limit");
        }
        check_project_evidence(task, prior)?;
        // Both selectors and the checked ancestry belong to one native read
        // transaction. Probes use only these frozen IDs even if refs move.
        let range = self.bisect_range(good, bad)?;
        let mut evidence = prior.to_vec();
        let mut report = self.bisect_frozen_evidence(&range, task, &evidence)?;
        if report.provider != spec.provider.name() {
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
            let run = match run_exact_probe(
                &metadata,
                spec.provider,
                EvidenceScope::project(),
                (&report.pipeline, &report.config),
                self.pipeline_plan(&exact, spec.component, spec.path),
                |destination| self.materialize_snapshot(&exact, destination).map(|_| ()),
            )? {
                Probe::Run(id) => id,
                Probe::Stop(reason) => break reason,
            };
            fresh.push(run);
            evidence.push(run);
            report = self.bisect_frozen_evidence(&range, task, &evidence)?;
        };
        Ok(BisectProbes {
            report,
            runs: fresh,
            stop,
        })
    }
}

#[cfg(any(unix, all(windows, feature = "windows-host")))]
enum Probe {
    Run(Uuid),
    Stop(&'static str),
}

#[cfg(any(unix, all(windows, feature = "windows-host")))]
fn run_exact_probe(
    metadata: &std::path::Path,
    provider: BisectProvider,
    _scope: EvidenceScope,
    (pipeline, config): (&str, &str),
    plan: io::Result<crate::pipeline::PipelinePlan>,
    materialize: impl FnOnce(&std::path::Path) -> io::Result<()>,
) -> io::Result<Probe> {
    let plan = match plan {
        Ok(plan) => plan,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(Probe::Stop("pipeline_missing"));
        }
        Err(error) => return Err(error),
    };
    let docker = provider == BisectProvider::Docker;
    if pipeline != plan.pipeline.to_string()
        || config != plan.config.to_string()
        || plan.definition.uses_oci() != docker
    {
        return Ok(Probe::Stop("pipeline_changed"));
    }
    let store = RunStore::open(metadata, true)?;
    #[cfg(unix)]
    let run = if docker {
        store.run_local_docker(&plan, materialize)?
    } else {
        store.run_trusted_host(&plan, materialize)?
    };
    #[cfg(all(windows, feature = "windows-host"))]
    let run = match _scope {
        EvidenceScope::Full => store.run_windows_trusted(&plan, None, materialize)?,
        EvidenceScope::WindowsProject => store.run_windows_project_probe(&plan, materialize)?,
    };
    Ok(Probe::Run(run.id))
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
        check_repo_evidence(task, ids)?;
        repo_evidence(
            &self.info().root.join(".ravel"),
            &self.bisect_range(good, bad)?,
            task,
            ids,
        )
    }

    /// Freeze both selectors in one read transaction, then verify this path
    /// once. Exact Commit and content IDs are reused only within this search.
    fn bisect_range(
        &self,
        good: &crate::selector::Revision,
        bad: &crate::selector::Revision,
    ) -> io::Result<Vec<(String, String)>> {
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
        Ok(range)
    }

    /// Use the same pinned fresh-execution checks as Project bisect. Never
    /// switch the author's checkout or turn skipped observations into labels.
    #[cfg(any(unix, all(windows, feature = "windows-host")))]
    pub fn bisect_probe(
        &self,
        good: &crate::selector::Revision,
        bad: &crate::selector::Revision,
        task: &str,
        prior: &[Uuid],
        spec: RepositoryBisectProbe<'_>,
    ) -> io::Result<BisectProbes<CommitBisectReport>> {
        #[cfg(windows)]
        if spec.provider != BisectProvider::TrustedHost {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Windows repository bisect runs only the native trusted-host provider",
            ));
        }
        if !(1..=12).contains(&spec.budget)
            || prior.len().saturating_add(usize::from(spec.budget)) > 256
        {
            return invalid(
                "repository bisect needs a 1–12 Run budget within the 256-evidence limit",
            );
        }
        check_repo_evidence(task, prior)?;
        let metadata = self.info().root.join(".ravel");
        let range = self.bisect_range(good, bad)?;
        let mut evidence = prior.to_vec();
        let mut report = repo_evidence(&metadata, &range, task, &evidence)?;
        if report.provider != spec.provider.name() {
            return invalid("bisect provider must match the explicit original Run evidence");
        }
        let mut fresh = Vec::new();
        let stop = loop {
            let Some(next) = report.next.as_deref() else {
                break "no_next_probe";
            };
            if fresh.len() == usize::from(spec.budget) {
                break "budget_reached";
            }
            if report.observations.iter().any(|seen| seen.commit == next) {
                break "only_inconclusive_candidates";
            }
            let exact = crate::selector::Revision::Commit(next.parse().map_err(io::Error::other)?);
            let run = match run_exact_probe(
                &metadata,
                spec.provider,
                EvidenceScope::Full,
                (&report.pipeline, &report.config),
                self.pipeline_plan(&exact, spec.path),
                |destination| self.materialize_run_source(&exact, destination).map(|_| ()),
            )? {
                Probe::Run(id) => id,
                Probe::Stop(reason) => break reason,
            };
            fresh.push(run);
            evidence.push(run);
            report = repo_evidence(&metadata, &range, task, &evidence)?;
        };
        Ok(BisectProbes {
            report,
            runs: fresh,
            stop,
        })
    }
}

#[cfg(any(unix, all(windows, feature = "windows-host")))]
pub struct RepositoryBisectProbe<'a> {
    pub path: &'a crate::path::RepoPath,
    pub provider: BisectProvider,
    pub budget: u8,
}

fn check_repo_evidence(task: &str, ids: &[Uuid]) -> io::Result<()> {
    if !valid_name(task) || !(2..=256).contains(&ids.len()) {
        return invalid("repository bisect needs a valid task and 2–256 explicit Run IDs");
    }
    Ok(())
}

fn repo_evidence(
    metadata: &std::path::Path,
    range: &[(String, String)],
    task: &str,
    ids: &[Uuid],
) -> io::Result<CommitBisectReport> {
    let known: BTreeMap<_, _> = range
        .iter()
        .enumerate()
        .map(|(i, (id, _))| (id.as_str(), i))
        .collect();
    let evidence = read_evidence(
        metadata,
        task,
        ids,
        EvidenceScope::Full,
        VerdictScope::Run,
        |run| {
            let at = *known.get(run.history.as_str()).ok_or_else(|| {
                io::Error::other("bisect Run is outside the exact first-parent path")
            })?;
            if range[at].1 != run.content {
                return invalid("bisect Run content does not match its Commit");
            }
            Ok(at)
        },
    )?;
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

#[derive(Clone, Copy)]
enum EvidenceScope {
    Full,
    #[cfg(all(windows, feature = "windows-host"))]
    WindowsProject,
}

impl EvidenceScope {
    fn project() -> Self {
        #[cfg(all(windows, feature = "windows-host"))]
        return Self::WindowsProject;
        #[cfg(not(all(windows, feature = "windows-host")))]
        Self::Full
    }

    fn label(self) -> Option<&'static str> {
        match self {
            Self::Full => None,
            #[cfg(all(windows, feature = "windows-host"))]
            Self::WindowsProject => Some("windows_project_development"),
        }
    }

    fn covers(self, run: &crate::run_store::RunReceipt, _docker: bool) -> bool {
        match self {
            Self::Full => run.full_coverage,
            #[cfg(all(windows, feature = "windows-host"))]
            Self::WindowsProject => checked_windows_project_observation(run, _docker),
        }
    }
}

#[cfg(any(test, all(windows, feature = "windows-host")))]
fn checked_windows_project_observation(run: &crate::run_store::RunReceipt, docker: bool) -> bool {
    !docker
        && !run.full_coverage
        && run.impact.as_ref().is_some_and(|impact| {
            impact.as_object().is_some_and(|table| {
                table.len() == 1
                    && table
                        .get("windows_project_snapshot")
                        .and_then(serde_json::Value::as_str)
                        == Some(run.history.as_str())
            })
        })
}

#[cfg(test)]
#[test]
fn windows_project_labels_require_exact_development_scope_without_authority() {
    let history = ObjectId([7; 32]).to_string();
    let mut receipt = crate::run_store::RunReceipt {
        id: Uuid::new_v4(),
        history: history.clone(),
        content: ObjectId([9; 32]).to_string(),
        pipeline: ObjectId([1; 32]).to_string(),
        config: ObjectId([2; 32]).to_string(),
        state: "succeeded".into(),
        full_coverage: false,
        native_programs: None,
        cache_of: None,
        retry_of: None,
        impact: Some(serde_json::json!({"windows_project_snapshot": history})),
        projected_inputs: None,
        task_replays: vec![],
        attempts: vec![],
    };
    assert!(checked_windows_project_observation(&receipt, false));
    assert!(!checked_windows_project_observation(&receipt, true));
    assert!(!EvidenceScope::Full.covers(&receipt, false));
    receipt.full_coverage = true;
    assert!(!checked_windows_project_observation(&receipt, false));
    receipt.full_coverage = false;
    receipt.impact.as_mut().unwrap()["windows_project_snapshot"] = serde_json::json!("other");
    assert!(!checked_windows_project_observation(&receipt, false));
    receipt.impact =
        Some(serde_json::json!({"windows_project_snapshot": receipt.history, "focused": true}));
    assert!(!checked_windows_project_observation(&receipt, false));
}

/// Advisory verdict boundary. Task scope never grants Run qualification.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum VerdictScope {
    #[default]
    Run,
    Task,
}
impl std::str::FromStr for VerdictScope {
    type Err = io::Error;
    fn from_str(value: &str) -> io::Result<Self> {
        match value {
            "run" => Ok(Self::Run),
            "task" => Ok(Self::Task),
            _ => invalid("verdict must be run or task"),
        }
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
    scope: EvidenceScope,
    verdict: VerdictScope,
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
        if scope.covers(&run, docker) {
            classify_fresh(&run, task, id, docker, verdict, observation);
        } else {
            observation.inconclusive.push(id);
        }
    }
    let (pipeline, config) = identity.ok_or_else(|| io::Error::other("missing bisect pipeline"))?;
    Ok(Evidence {
        pipeline,
        config,
        docker,
        ordered,
    })
}

pub(crate) fn classify_fresh(
    run: &crate::run_store::RunReceipt,
    task: &str,
    id: Uuid,
    docker: bool,
    verdict: VerdictScope,
    observation: &mut BisectObservation,
) {
    let mut matching = run.attempts.iter().filter(|a| a.task == task);
    let attempt = matching.next();
    if run.cache_of.is_some() || !run.task_replays.is_empty() || matching.next().is_some() {
        observation.inconclusive.push(id);
    } else if attempt.is_some_and(|attempt| {
        attempt.state == "succeeded"
            && (run.state == "succeeded"
                || (verdict == VerdictScope::Task
                    && run.state == "failed"
                    && attempt.exit_code == Some(0)))
    }) {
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
                    } else if cfg!(windows) {
                        crate::run_store::VERIFIED_WINDOWS_FAILURE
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
