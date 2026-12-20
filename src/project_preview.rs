//! A disposable preview of an immutable prepared Project composition.
use crate::{
    object::ObjectId,
    path::RepoPath,
    preview::{SpooledStaticSite, StaticSite},
    project::{Project, bindings},
    run_store::RunStore,
    snapshots::{SnapshotPhase, bound_repository},
};
use serde::Serialize;
use std::{
    fs, io,
    net::{Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
};
use uuid::Uuid;

pub struct ProposalPreview<'a> {
    pub operation: Uuid,
    pub path: &'a RepoPath,
    pub component: &'a str,
    pub task: &'a str,
    pub focused: bool,
    pub docker: bool,
    pub port: u16,
    pub requests: Option<usize>,
    pub serve_for_seconds: Option<u64>,
    pub evidence: Option<&'a Path>,
    pub output_budget: Option<u64>,
    pub spool_budget: Option<u64>,
}

#[derive(Debug, Serialize)]
pub struct ProposalPreviewReady {
    pub operation: Uuid,
    pub base: Option<String>,
    pub snapshot: String,
    pub content: String,
    pub pipeline: String,
    pub run: Uuid,
    pub task: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub selected_tasks: Vec<String>,
    pub artifact: String,
    pub url: String,
    pub full_coverage: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serve_for_seconds: Option<u64>,
    pub evidence: Option<PathBuf>,
}

impl Project {
    /// Build and serve exactly one prepared proposal. The Run never enters the
    /// Project Runtime, never counts as full qualification and changes no ref.
    pub fn preview_proposal(
        &self,
        spec: ProposalPreview<'_>,
        announce: impl FnOnce(ProposalPreviewReady) -> io::Result<()>,
    ) -> io::Result<()> {
        let lease = crate::preview::validate_preview_lease(spec.serve_for_seconds)?;
        let proposal = self
            .snapshot_intent(spec.operation)?
            .filter(|proposal| proposal.phase == SnapshotPhase::Prepared)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "preview requires one exact prepared Project proposal",
                )
            })?;
        #[cfg(windows)]
        if spec.docker {
            return Err(invalid(
                "Windows proposal preview supports only trusted native tasks",
            ));
        }
        let base = proposal.expected;
        let plan = self.pipeline_from_snapshot(&proposal.snapshot, spec.component, spec.path)?;
        if plan.definition.uses_oci() != spec.docker
            || plan
                .definition
                .tasks
                .iter()
                .filter(|task| task.name == spec.task && !task.outputs.is_empty())
                .count()
                != 1
        {
            return Err(invalid(
                "preview requires a matching trusted provider and a task declaring outputs",
            ));
        }
        let selection = spec
            .focused
            .then(|| {
                crate::impact::required_tasks(
                    &plan.definition,
                    plan.history.to_string(),
                    plan.pipeline.to_string(),
                    [spec.task],
                    "selected_preview_task_dependency",
                    "outside_selected_preview_task",
                )
            })
            .transpose()?;
        let selected_tasks = selection.as_ref().map_or_else(Vec::new, |selection| {
            selection
                .tasks
                .iter()
                .filter(|task| task.selected)
                .map(|task| task.name.clone())
                .collect()
        });
        let reported_selection = selection
            .as_ref()
            .map(serde_json::to_value)
            .transpose()
            .map_err(io::Error::other)?;
        let listener = StaticSite::listen(SocketAddr::from((Ipv4Addr::LOCALHOST, spec.port)))?;
        let address = listener.local_addr()?;
        let evidence = spec
            .evidence
            .map(|into| self.preview_ledger(into, &proposal.snapshot))
            .transpose()?;
        let temp = evidence
            .is_none()
            .then(|| tempfile::Builder::new().prefix("ravel-preview-").tempdir())
            .transpose()?;
        let ledger = evidence
            .as_deref()
            .or_else(|| temp.as_ref().map(tempfile::TempDir::path))
            .ok_or_else(|| io::Error::other("preview workspace unavailable"))?;
        let store = RunStore::open(ledger, true)?.with_artifact_byte_budget(spec.output_budget);
        let run =
            store.run_proposal_preview(&plan, spec.operation, selection.as_ref(), |into| {
                self.materialize_exact(&proposal.snapshot, into).map(|_| ())
            })?;
        if run.state != "succeeded"
            || run.full_coverage
            || run.history != proposal.snapshot.id.to_string()
            || run.content != proposal.snapshot.content.to_string()
            || run.pipeline != plan.pipeline.to_string()
            || run
                .impact
                .as_ref()
                .and_then(|scope| scope.get("preview_task_selection"))
                != reported_selection.as_ref()
            || run
                .impact
                .as_ref()
                .and_then(|x| x.get("proposal_preview"))
                .and_then(|x| x.as_str())
                != Some(spec.operation.to_string().as_str())
        {
            let failed = run
                .attempts
                .iter()
                .find(|a| a.state == "failed")
                .map(|a| a.task.as_str());
            return Err(io::Error::other(format!(
                "Preview Run {} did not succeed ({:?}); no site was opened",
                run.id, failed
            )));
        }
        let artifacts = store.run_artifacts(run.id)?;
        let mut found = artifacts.iter().filter(|(task, _)| task == spec.task);
        let (_, output) = found
            .next()
            .filter(|_| found.next().is_none())
            .ok_or_else(|| invalid("preview task did not yield one artifact"))?;
        let id: ObjectId = output.id.parse().map_err(io::Error::other)?;
        let site = if let Some(bytes) = spec.spool_budget {
            let site = SpooledStaticSite::load(&store, id, bytes)?;
            if !site.has_index() {
                return Err(invalid("preview artifact needs an ordinary index.html"));
            }
            ProposalSite::Spooled(site)
        } else {
            let site = StaticSite::load(&store, id)?;
            if !site.has_index() {
                return Err(invalid("preview artifact needs an ordinary index.html"));
            }
            ProposalSite::Resident(site)
        };
        let ready = ProposalPreviewReady {
            operation: spec.operation,
            base: base.map(|id| id.to_string()),
            snapshot: proposal.snapshot.id.to_string(),
            content: proposal.snapshot.content.to_string(),
            pipeline: plan.pipeline.to_string(),
            run: run.id,
            task: spec.task.into(),
            selected_tasks,
            artifact: id.to_string(),
            url: format!("http://{address}"),
            full_coverage: false,
            serve_for_seconds: spec.serve_for_seconds,
            evidence: evidence.clone(),
        };
        // A named ledger survives the process with its explicit scope.
        if spec.evidence.is_some() {
            crate::io::publish_new(
                &ledger.join("PREVIEW.json"),
                &serde_json::to_vec_pretty(&ready).map_err(io::Error::other)?,
            )?;
        }
        announce(ready)?;
        match site {
            ProposalSite::Resident(site) => site.serve_with_lease(listener, spec.requests, lease),
            ProposalSite::Spooled(mut site) => {
                site.serve_with_lease(listener, spec.requests, lease)
            }
        }
    }

    fn preview_ledger(
        &self,
        into: &Path,
        source: &crate::snapshot_identity::Snapshot,
    ) -> io::Result<PathBuf> {
        let leaf = into
            .file_name()
            .ok_or_else(|| invalid("preview evidence requires a fresh directory name"))?;
        let parent = into
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let target = fs::canonicalize(parent)?.join(leaf);
        let overlaps = |p: &Path| target.starts_with(p) || p.starts_with(&target);
        if overlaps(&self.info().root) {
            return Err(invalid(
                "preview evidence must be independent of the Project",
            ));
        }
        let local = bindings(&self.connection()?)?;
        for pin in &source.pins {
            let repo = bound_repository(&local, pin.component, pin.repository)?;
            if overlaps(&repo.info().root) || overlaps(repo.pool().root()) {
                return Err(invalid(
                    "preview evidence must be independent of component repositories and pools",
                ));
            }
        }
        fs::create_dir(&target)?;
        Ok(target)
    }
}
enum ProposalSite {
    Resident(StaticSite),
    Spooled(SpooledStaticSite),
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
