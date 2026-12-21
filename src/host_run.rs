//! Run lifecycle, logs and artifacts shared by explicitly authorized trusted
//! host execution and the local Linux Docker provider.
pub(crate) use crate::owned_run::attempt;
use crate::owned_run::{OWNED_LAUNCH, finish, finish_from};
use crate::{
    impact::{CompilerObservation, Impact},
    oci::{self, Docker},
    path::RepoPath,
    pipeline::{PipelinePlan, Task},
    restore::open_parent,
    run_store::{IMPACT_SKIP_REASON, RunReceipt, RunScope, RunStore},
};
use cap_std::{ambient_authority, fs::Dir};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{self, Read, Write},
    os::{fd::AsFd, unix::process::CommandExt},
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

const LOG_CAP: usize = 1 << 20;

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub struct GitlinkRunOptions<'a> {
    pub pipeline: &'a RepoPath,
    pub commit: crate::object::ObjectId,
    pub bindings: &'a [crate::materialize::GitlinkBinding],
    pub donor_bytes: u64,
    pub large_bytes: Option<u64>,
    pub scratch: Option<&'a Path>,
    pub output_bytes: Option<u64>,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn run_native_gitlink_inputs(
    repo: &crate::repository::Repository,
    request: GitlinkRunOptions<'_>,
) -> io::Result<RunReceipt> {
    use crate::{materialize::GitlinkExportOptions, selector::Revision};
    if request.bindings.is_empty() || request.donor_bytes == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Gitlink runs require explicit local bindings and a positive donor budget",
        ));
    }
    let revision = Revision::Commit(request.commit);
    let plan = repo.pipeline_plan(&revision, request.pipeline)?;
    if plan.definition.uses_oci() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Gitlink development Runs require trusted host tasks, not OCI tasks",
        ));
    }
    let owner = &repo.info().root;
    let scratch = request.scratch.or_else(|| owner.parent()).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "provide --scratch outside the repository on the same filesystem",
        )
    })?;
    let scratch = fs::canonicalize(scratch)?;
    if scratch.starts_with(owner) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Gitlink Run scratch must be independent of the repository",
        ));
    }
    let captured = tempfile::Builder::new()
        .prefix("ravel-gitlink-capture-")
        .tempdir_in(scratch)?;
    let source = captured.path().join("source");
    // Capture and verify all source bytes before recording the Run. The
    // runtime receives a fresh private directory, never a donor checkout.
    let export = repo.materialize_bound_gitlinks_with_options(
        &revision,
        request.bindings,
        &source,
        GitlinkExportOptions {
            donor_budget: request.donor_bytes,
            large_blob_budget: request.large_bytes,
            safe_links: false,
            literal_links: false,
        },
    )?;
    if export.tree.commit != request.commit.to_string()
        || export.bindings.is_empty()
        || export.bindings.iter().any(|row| row.projected)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Gitlink capture differs from the exact complete requested source",
        ));
    }
    let mut bindings = export.bindings;
    bindings.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    let encoded = serde_json::to_vec(&bindings).map_err(io::Error::other)?;
    let mut id = blake3::Hasher::new();
    id.update(b"RAVEL\0GITLINK-RUN-INPUTS\0v1");
    id.update(&request.commit.0);
    id.update(&plan.content.0);
    id.update(&(encoded.len() as u64).to_le_bytes());
    id.update(&encoded);
    let inputs = crate::run_store::GitlinkInputs {
        identity: id.finalize().to_hex().to_string(),
        history: request.commit.to_string(),
        bindings,
    };
    let store = RunStore::open(&owner.join(".ravel"), true)?
        .with_artifact_byte_budget(request.output_bytes);
    store.run_tasks(&plan, RunScope::GitlinkInputs(&inputs), None, None, None, |into| {
        crate::io::move_directory_new(&source, into).map_err(|error| {
            if error.kind() == io::ErrorKind::CrossesDevices {
                io::Error::new(error.kind(), "Gitlink Run scratch must be on the same filesystem as the repository Runtime")
            } else {
                error
            }
        })
    })
}

impl RunStore {
    pub fn run_trusted_host(
        &self,
        plan: &PipelinePlan,
        materialize: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<RunReceipt> {
        if plan.definition.uses_oci() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "OCI tasks cannot run on the host",
            ));
        }
        self.run_tasks(plan, RunScope::Full, None, None, None, materialize)
    }

    #[cfg(all(
        target_os = "linux",
        target_arch = "x86_64",
        feature = "linux-static-policy"
    ))]
    pub fn run_restricted_static(
        &self,
        plan: &PipelinePlan,
        materialize: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<RunReceipt> {
        self.restricted_static_tasks(plan, None, materialize)
    }

    #[cfg(all(
        target_os = "linux",
        target_arch = "x86_64",
        feature = "linux-static-policy"
    ))]
    pub fn run_restricted_static_project(
        &self,
        plan: &PipelinePlan,
        materialize: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<RunReceipt> {
        self.restricted_static_tasks(plan, Some(plan.history), materialize)
    }

    #[cfg(all(
        target_os = "linux",
        target_arch = "x86_64",
        feature = "linux-static-policy"
    ))]
    fn restricted_static_tasks(
        &self,
        plan: &PipelinePlan,
        snapshot: Option<crate::object::ObjectId>,
        materialize: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<RunReceipt> {
        if plan.definition.uses_oci()
            || plan.definition.isolated_jobs.is_some()
            || plan.definition.tasks.iter().any(|task| {
                !task.environment.is_empty()
                    || task.argv.first().is_none_or(|word| !word.starts_with("./"))
            })
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "restricted static mode requires serial ./program tasks without task environment overrides",
            ));
        }
        crate::linux_static_policy::preflight()?;
        self.run_tasks(
            plan,
            RunScope::RestrictedStatic(snapshot),
            None,
            None,
            None,
            materialize,
        )
    }

    pub fn run_local_docker(
        &self,
        plan: &PipelinePlan,
        materialize: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<RunReceipt> {
        if !plan.definition.uses_oci() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Docker mode requires a pinned image in every task",
            ));
        }
        self.run_tasks(plan, RunScope::Full, None, None, None, materialize)
    }

    pub(crate) fn run_projected_docker(
        &self,
        plan: &PipelinePlan,
        identity: crate::object::ObjectId,
        materialize: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<RunReceipt> {
        if !plan.definition.uses_oci() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "scoped input execution requires digest-pinned Docker",
            ));
        }
        self.run_tasks(
            plan,
            RunScope::Projected(identity),
            None,
            None,
            None,
            materialize,
        )
    }

    pub fn retry_full_run(
        &self,
        plan: &PipelinePlan,
        prior: Uuid,
        local_docker: bool,
        materialize: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<RunReceipt> {
        if local_docker != plan.definition.uses_oci() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "retry provider must match the pinned pipeline",
            ));
        }
        self.run_tasks(plan, RunScope::Full, Some(prior), None, None, materialize)
    }

    pub fn run_focused(
        &self,
        plan: &PipelinePlan,
        impact: &Impact,
        local_docker: bool,
        materialize: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<RunReceipt> {
        self.run_focused_with_observations(plan, impact, &[], local_docker, materialize)
    }

    pub fn run_focused_with_observations(
        &self,
        plan: &PipelinePlan,
        impact: &Impact,
        observed: &[CompilerObservation],
        local_docker: bool,
        materialize: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<RunReceipt> {
        if local_docker != plan.definition.uses_oci()
            || impact.target != plan.history.to_string()
            || impact.pipeline != plan.pipeline.to_string()
            || impact.tasks.len() != plan.order.len()
            || !impact
                .tasks
                .iter()
                .zip(&plan.order)
                .all(|(task, name)| task.name == *name)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "focused Run selection does not match its pinned pipeline and provider",
            ));
        }
        let selected: BTreeSet<_> = impact
            .tasks
            .iter()
            .filter(|t| t.selected)
            .map(|t| t.name.as_str())
            .collect();
        if (impact.full && selected.len() != plan.order.len())
            || plan
                .definition
                .tasks
                .iter()
                .filter(|t| selected.contains(t.name.as_str()))
                .any(|task| !task.needs.iter().all(|dep| selected.contains(dep.as_str())))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "focused Run selection omits required tasks",
            ));
        }
        self.run_tasks(
            plan,
            RunScope::Focused(impact, observed),
            None,
            None,
            None,
            materialize,
        )
    }

    pub(crate) fn run_proposal_preview(
        &self,
        plan: &PipelinePlan,
        operation: Uuid,
        selected: Option<&Impact>,
        materialize: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<RunReceipt> {
        self.run_tasks(
            plan,
            RunScope::ProposalPreview(operation, selected),
            None,
            None,
            None,
            materialize,
        )
    }

    pub(crate) fn run_archive_rebuild(
        &self,
        plan: &PipelinePlan,
        archive: crate::object::ObjectId,
        selected: Option<&Impact>,
        materialize: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<RunReceipt> {
        self.run_tasks(
            plan,
            RunScope::ArchiveRebuild(archive, selected),
            None,
            None,
            None,
            materialize,
        )
    }

    pub(crate) fn run_composition(
        &self,
        plan: &PipelinePlan,
        materialize: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<RunReceipt> {
        self.run_tasks(
            plan,
            RunScope::Composition(plan.history),
            None,
            None,
            None,
            materialize,
        )
    }

    pub(crate) fn run_watched(
        &self,
        plan: &PipelinePlan,
        rule: crate::object::ObjectId,
        materialize: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<RunReceipt> {
        self.run_tasks(plan, RunScope::Full, None, Some(rule), None, materialize)
    }

    pub(crate) fn run_cached_isolated_host(
        &self,
        plan: &PipelinePlan,
        scope: &str,
        materialize: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<RunReceipt> {
        self.run_tasks(plan, RunScope::Full, None, None, Some(scope), materialize)
    }

    fn run_tasks(
        &self,
        plan: &PipelinePlan,
        scope: RunScope<'_>,
        retry_of: Option<Uuid>,
        watch: Option<crate::object::ObjectId>,
        cache_scope: Option<&str>,
        materialize: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<RunReceipt> {
        #[cfg(all(
            target_os = "linux",
            target_arch = "x86_64",
            feature = "linux-static-policy"
        ))]
        let restricted = matches!(scope, RunScope::RestrictedStatic(_));
        #[cfg(not(all(
            target_os = "linux",
            target_arch = "x86_64",
            feature = "linux-static-policy"
        )))]
        let restricted = false;
        let impact = scope.task_selection();
        let (id, run, lock) = self.begin_owned_execution(plan, scope, retry_of, watch)?;
        #[cfg(test)]
        if std::env::var_os("RAVEL_TEST_RUN_BEFORE_START").is_some() {
            std::process::exit(87);
        }
        let captured = run.join("source");
        let c = self.connection()?;
        if c.execute(
            "UPDATE runs SET state='running' WHERE id=?1 AND state='planned'",
            [id.to_string()],
        )
        .map_err(crate::repository::sql_error)?
            != 1
        {
            return Err(io::Error::other("Run changed before launch"));
        }
        #[cfg(test)]
        if std::env::var_os("RAVEL_TEST_RUN_AFTER_RUNNING").is_some() {
            std::process::exit(88);
        }
        if impact.is_some_and(|selection| selection.tasks.iter().all(|task| !task.selected)) {
            if self.cancellation_requested(id)? {
                finish(self, id, "cancelled", Some("cancelled by request"))?;
            } else {
                for task in &plan.order {
                    attempt(
                        &c,
                        id,
                        task,
                        "queued",
                        "blocked",
                        None,
                        Some(IMPACT_SKIP_REASON),
                    )?;
                }
                finish(self, id, "succeeded", None)?;
            }
            return self.receipt(id);
        }
        if let Err(error) = materialize(&captured) {
            finish(self, id, "failed", Some("source materialization failed"))?;
            return Err(io::Error::new(error.kind(), format!("Run {id}: {error}")));
        }
        let def = self.definition(id)?;
        let docker = if def.uses_oci() {
            match Docker::local(&run) {
                Ok(provider) => Some(provider),
                Err(error) => {
                    finish(self, id, "failed", Some(&error.to_string()))?;
                    return Err(io::Error::new(error.kind(), format!("Run {id}: {error}")));
                }
            }
        } else {
            None
        };
        if let Some(jobs) = def.isolated_jobs {
            use crate::host_parallel::Outcome;
            let options = crate::host_parallel::Options {
                jobs,
                cache_scope,
                docker: docker.as_ref(),
                focus: impact,
            };
            let outcome = crate::host_parallel::schedule(
                self, &def, plan, &captured, &run, id, options,
            )
            .map_err(|error| {
                if docker.is_some() && error.kind() == io::ErrorKind::WouldBlock {
                    io::Error::other(format!(
                        "Run {id}: {error}; repair Docker availability then run pipeline recover"
                    ))
                } else {
                    error
                }
            })?;
            match outcome {
                Outcome::Succeeded(timing) => {
                    finish(self, id, "succeeded", None)?;
                    if let Some(timing) = timing {
                        // Timing information may change only future ready-queue order,
                        // never whether this Run succeeded or what it produced.
                        let _ = crate::host_task_timing::remember(self, plan, timing);
                    }
                }
                Outcome::Failed => finish(self, id, "failed", None)?,
                Outcome::Cancelled => finish(self, id, "cancelled", Some("cancelled by request"))?,
            }
            let receipt = self.receipt(id)?;
            if receipt.state == "succeeded" && receipt.task_replays.len() == plan.order.len() {
                // Every task was a replay: no command used this private source
                // or produced unrecorded workspace state. Remove only the new
                // owned capture, after the durable Run and artifact receipts.
                // Interrupted or partly executed checkouts are never swept.
                if let Err(error) = Dir::open_ambient_dir(&run, ambient_authority())
                    .and_then(|owned| owned.remove_dir_all("source"))
                {
                    if error.kind() != io::ErrorKind::NotFound {
                        eprintln!(
                            "Could not discard replay source for Run {id}: {}",
                            error.to_string().escape_debug()
                        );
                    }
                }
            }
            fs2::FileExt::unlock(&lock)?;
            return Ok(receipt);
        }
        let base = Dir::open_ambient_dir(&captured, ambient_authority())?;
        let mut passed = BTreeSet::new();
        let mut failed_any = false;
        for (i, task_name) in plan.order.iter().enumerate() {
            if self.cancellation_requested(id)? {
                finish(self, id, "cancelled", Some("cancelled by request"))?;
                return self.receipt(id);
            }
            if impact.is_some_and(|impact| !impact.tasks[i].selected) {
                attempt(
                    &c,
                    id,
                    task_name,
                    "queued",
                    "blocked",
                    None,
                    Some(IMPACT_SKIP_REASON),
                )?;
                continue;
            }
            let task = def
                .tasks
                .iter()
                .find(|t| &t.name == task_name)
                .ok_or_else(|| io::Error::other("task absent from frozen pipeline"))?;
            if !task.needs.iter().all(|n| passed.contains(n)) {
                attempt(
                    &c,
                    id,
                    task_name,
                    "queued",
                    "blocked",
                    None,
                    Some("dependency did not succeed"),
                )?;
                failed_any = true;
                continue;
            }
            attempt(&c, id, task_name, "queued", "running", None, None)?;
            let container = docker.as_ref().map(|provider| (provider, oci::name(id, i)));
            let result = execute_with_profile(
                task,
                &base,
                &captured,
                &run,
                i,
                container
                    .as_ref()
                    .map(|(provider, name)| (*provider, name.as_str())),
                restricted,
                || self.cancellation_requested(id),
            );
            match result {
                Ok((true, code, None)) => match self.capture_outputs(id, task, &captured) {
                    Ok(Some(_)) => {
                        passed.insert(task_name.clone());
                    }
                    Ok(None) => {
                        passed.insert(task_name.clone());
                        attempt(&c, id, task_name, "running", "succeeded", code, None)?;
                    }
                    Err(error) => {
                        failed_any = true;
                        attempt(
                            &c,
                            id,
                            task_name,
                            "running",
                            "failed",
                            code,
                            Some(&error.to_string()),
                        )?;
                    }
                },
                Ok((_, code, Some(why))) if why == "cancelled by request" => {
                    attempt(&c, id, task_name, "running", "cancelled", code, Some(&why))?;
                    finish(self, id, "cancelled", Some(&why))?;
                    return self.receipt(id);
                }
                Ok((_, code, why)) => {
                    failed_any = true;
                    attempt(&c, id, task_name, "running", "failed", code, why.as_deref())?;
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock && docker.is_some() => {
                    return Err(io::Error::other(format!(
                        "Run {id}: {error}; repair Docker availability then run pipeline recover"
                    )));
                }
                Err(error) => {
                    failed_any = true;
                    attempt(
                        &c,
                        id,
                        task_name,
                        "running",
                        "failed",
                        None,
                        Some(&error.to_string()),
                    )?;
                }
            }
        }
        finish(
            self,
            id,
            if failed_any { "failed" } else { "succeeded" },
            None,
        )?;
        fs2::FileExt::unlock(&lock)?;
        self.receipt(id)
    }

    pub fn recover_interrupted(&self, id: Uuid) -> io::Result<RunReceipt> {
        let current = self.receipt(id)?;
        if !matches!(current.state.as_str(), "planned" | "running") {
            return Ok(current);
        }
        let p = self.root().join(id.to_string()).join("owner.lock");
        let mut lock = match fs::OpenOptions::new().read(true).write(true).open(p) {
            Err(e) if e.kind() == io::ErrorKind::NotFound && current.state == "planned" => {
                // An ordinary plan or a legacy reservation is not owned execution.
                return Ok(current);
            }
            result => result?,
        };
        fs2::FileExt::try_lock_exclusive(&lock)?;
        let current = self.receipt(id)?;
        if current.state == "planned" {
            let mut marker = [0; OWNED_LAUNCH.len()];
            match lock.read_exact(&mut marker) {
                Ok(()) if &marker == OWNED_LAUNCH => finish_from(
                    self,
                    id,
                    "planned",
                    "interrupted",
                    Some("runner exited before starting the Run"),
                )?,
                Ok(()) => (),
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => (),
                Err(e) => return Err(e),
            }
        } else if current.state == "running" {
            if self.definition(id)?.uses_oci() {
                let run = self.root().join(id.to_string());
                let docker = Docker::local(&run)?;
                // Only the active attempt can still own a container: an
                // earlier attempt cannot advance on unverified cleanup.
                for (index, attempt) in current.attempts.iter().enumerate() {
                    if attempt.state == "running" {
                        remove_container(&docker, &oci::name(id, index))?;
                    }
                }
            }
            finish(
                self,
                id,
                "interrupted",
                Some("runner exited before writing its terminal receipt"),
            )?;
        }
        fs2::FileExt::unlock(&lock)?;
        self.receipt(id)
    }
}

pub(crate) type Execution = (bool, Option<i32>, Option<String>);
pub(crate) fn execute(
    task: &Task,
    root: &Dir,
    source: &Path,
    run: &Path,
    index: usize,
    container: Option<(&Docker, &str)>,
    cancelled: impl Fn() -> io::Result<bool>,
) -> io::Result<Execution> {
    execute_with_profile(task, root, source, run, index, container, false, cancelled)
}

#[allow(clippy::too_many_arguments)]
fn execute_with_profile(
    task: &Task,
    root: &Dir,
    source: &Path,
    run: &Path,
    index: usize,
    container: Option<(&Docker, &str)>,
    restricted: bool,
    cancelled: impl Fn() -> io::Result<bool>,
) -> io::Result<Execution> {
    let directory = match &task.directory {
        Some(path) => {
            let _ = open_parent(root.try_clone()?, path)?;
            source.join(path)
        }
        None => source.to_owned(),
    };
    let mut logs = Logs::new(run, index)?;
    let deadline = Instant::now() + Duration::from_secs(u64::from(task.timeout_seconds));
    let (status, termination) = if let Some((docker, name)) = container {
        let source = fs::canonicalize(source)?;
        let mut create = docker.create(task, &source, name)?;
        let result = (|| -> io::Result<(std::process::ExitStatus, Option<String>)> {
            let (created, termination) = logs.process(&mut create, deadline, &cancelled, false)?;
            if termination.is_some() {
                return Ok((created, termination));
            }
            if !created.success() {
                return Ok((
                    created,
                    Some("Docker could not create the pinned task container".into()),
                ));
            }
            if cancelled()? {
                return Ok((created, Some("cancelled by request".into())));
            }
            if Instant::now() >= deadline {
                return Ok((created, Some("task deadline exceeded".into())));
            }
            let mut inspect = docker.inspect_created(name);
            let identity = match wait_docker_until(
                &mut inspect,
                deadline.min(Instant::now() + Duration::from_secs(5)),
                16 << 10,
                &cancelled,
            )
            .and_then(|raw| oci::verify_created(&raw, task, &source, name))
            {
                Ok(id) => id,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                    return Ok((created, Some("cancelled by request".into())));
                }
                Err(error)
                    if error.kind() == io::ErrorKind::TimedOut && Instant::now() >= deadline =>
                {
                    return Ok((created, Some("task deadline exceeded".into())));
                }
                Err(error) => {
                    return Ok((
                        created,
                        Some(format!("Docker task policy was not verified: {error}")),
                    ));
                }
            };
            if cancelled()? {
                return Ok((created, Some("cancelled by request".into())));
            }
            if Instant::now() >= deadline {
                return Ok((created, Some("task deadline exceeded".into())));
            }
            let mut attach = docker.command();
            attach.args(["container", "start", "--attach", &identity]);
            let (status, reason) = logs.process(&mut attach, deadline, &cancelled, true)?;
            if reason.is_some() || status.success() {
                return Ok((status, reason));
            }
            // A Docker CLI failure is not itself evidence that the task ran.
            // Check the exact stopped container before cleaning it up.
            let verified = status
                .code()
                .is_some_and(|code| verify_docker_failure(docker, &identity, name, code));
            let reason = if verified {
                crate::run_store::VERIFIED_OCI_FAILURE
            } else {
                "Docker attach failed without a verified task exit"
            };
            Ok((status, Some(reason.into())))
        })();
        remove_container(docker, name)
            .map_err(|error| io::Error::new(io::ErrorKind::WouldBlock, error))?;
        result?
    } else {
        let mut command = if restricted {
            #[cfg(all(
                target_os = "linux",
                target_arch = "x86_64",
                feature = "linux-static-policy"
            ))]
            {
                crate::linux_static_policy::command(source, &directory, &task.argv)?
            }
            #[cfg(not(all(
                target_os = "linux",
                target_arch = "x86_64",
                feature = "linux-static-policy"
            )))]
            {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "restricted static provider is unavailable",
                ));
            }
        } else {
            let mut command = Command::new(&task.argv[0]);
            command
                .args(&task.argv[1..])
                .current_dir(&directory)
                .env_clear()
                .env("PATH", "/usr/local/bin:/usr/bin:/bin")
                .envs(&task.environment);
            command
        };
        logs.process(&mut command, deadline, &cancelled, true)?
    };
    logs.out.sync_all()?;
    logs.err.sync_all()?;
    if let Some(reason) = termination {
        return Ok((false, status.code(), Some(reason)));
    }
    if !status.success() {
        return Ok((false, status.code(), Some("command failed".into())));
    }
    for expected in &task.outputs {
        let _: RepoPath = expected.parse().map_err(io::Error::other)?;
        let (parent, leaf) = expected.rsplit_once('/').unwrap_or(("", expected));
        let cap = Dir::open_ambient_dir(&directory, ambient_authority())?;
        let at = if parent.is_empty() {
            cap
        } else {
            open_parent(cap, parent)?
        };
        if !at.symlink_metadata(leaf).is_ok_and(|m| m.is_file()) {
            return Ok((
                false,
                status.code(),
                Some(format!("missing or nonregular declared output {expected}")),
            ));
        }
    }
    Ok((true, status.code(), None))
}
struct Logs {
    out: File,
    err: File,
    captured_out: usize,
    captured_err: usize,
}
impl Logs {
    fn new(run: &Path, index: usize) -> io::Result<Self> {
        Ok(Self {
            out: File::create_new(run.join(format!("{index}.stdout")))?,
            err: File::create_new(run.join(format!("{index}.stderr")))?,
            captured_out: 0,
            captured_err: 0,
        })
    }

    fn process(
        &mut self,
        command: &mut Command,
        deadline: Instant,
        cancelled: &impl Fn() -> io::Result<bool>,
        record_stdout: bool,
    ) -> io::Result<(std::process::ExitStatus, Option<String>)> {
        command
            .stdin(Stdio::null())
            .stdout(if record_stdout {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stderr(Stdio::piped())
            .process_group(0);
        let mut guard = ChildGuard(Some(command.spawn()?));
        let child = guard
            .0
            .as_mut()
            .ok_or_else(|| io::Error::other("missing running child"))?;
        let mut stdout = child.stdout.take();
        let mut stderr = child
            .stderr
            .take()
            .ok_or_else(|| io::Error::other("missing stderr"))?;
        if let Some(stdout) = &stdout {
            nonblocking(stdout)?;
        }
        nonblocking(&stderr)?;
        let mut next_check = Instant::now();
        let (status, termination) = loop {
            if let Some(stdout) = &mut stdout {
                drain(stdout, &mut self.out, &mut self.captured_out)?;
            }
            drain(&mut stderr, &mut self.err, &mut self.captured_err)?;
            if let Some(status) = finished_task_group(child)? {
                break (status, None);
            }
            if Instant::now() >= deadline {
                stop(child);
                break (child.wait()?, Some("task deadline exceeded".into()));
            }
            if Instant::now() >= next_check {
                if cancelled()? {
                    stop(child);
                    break (child.wait()?, Some("cancelled by request".into()));
                }
                next_check = Instant::now() + Duration::from_millis(50);
            }
            thread::sleep(Duration::from_millis(10));
        };
        guard.0.take();
        if let Some(stdout) = &mut stdout {
            drain(stdout, &mut self.out, &mut self.captured_out)?;
        }
        drain(&mut stderr, &mut self.err, &mut self.captured_err)?;
        Ok((status, termination))
    }
}

fn matches_docker_failure(name: &str, code: i32, state: &[u8]) -> bool {
    // Docker's reserved CLI failures and signal/OOM conventions are
    // intentionally inconclusive, even if reported by an exited container.
    (1..=124).contains(&code) && state == format!("/{name}|exited|{code}|false|ok\n").as_bytes()
}

fn verify_docker_failure(docker: &Docker, identity: &str, name: &str, code: i32) -> bool {
    if !(1..=124).contains(&code) {
        return false;
    }
    let mut inspect = docker.command();
    inspect.args([
        "container",
        "inspect",
        "--format={{.Name}}|{{.State.Status}}|{{.State.ExitCode}}|{{.State.OOMKilled}}|{{if .State.Error}}engine-error{{else}}ok{{end}}",
        identity,
    ]).stdout(Stdio::piped());
    wait_docker(&mut inspect).is_ok_and(|state| matches_docker_failure(name, code, &state))
}

fn remove_container(docker: &Docker, name: &str) -> io::Result<()> {
    // Query the exact generated name (including Docker's leading slash), so
    // a missing container is distinguished from an unreachable daemon.
    let mut find = docker.command();
    find.args(["container", "ls", "--all"])
        .arg(format!("--filter=name=^/{name}$"))
        .arg("--format={{.Names}}")
        .stdout(Stdio::piped());
    let out = wait_docker(&mut find)?;
    if out.is_empty() {
        return Ok(());
    }
    if out != format!("{name}\n").as_bytes() {
        return Err(io::Error::other(
            "Docker cleanup returned an unexpected container name",
        ));
    }
    let mut remove = docker.command();
    remove
        .args(["container", "rm", "--force", "--volumes", name])
        .stdout(Stdio::null());
    wait_docker(&mut remove)?;
    Ok(())
}

fn wait_docker(command: &mut Command) -> io::Result<Vec<u8>> {
    wait_docker_until(
        command,
        Instant::now() + Duration::from_secs(5),
        512,
        &|| Ok(false),
    )
}

fn wait_docker_until(
    command: &mut Command,
    deadline: Instant,
    limit: usize,
    cancelled: &impl Fn() -> io::Result<bool>,
) -> io::Result<Vec<u8>> {
    command
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    let mut guard = ChildGuard(Some(command.spawn()?));
    let mut pipe = guard
        .0
        .as_mut()
        .ok_or_else(|| io::Error::other("missing Docker child"))?
        .stdout
        .take();
    if let Some(pipe) = &pipe {
        nonblocking(pipe)?;
    }
    let mut output = Vec::new();
    let mut status = None;
    let mut buffer = [0; 4096];
    loop {
        if let Some(reader) = &mut pipe {
            match reader.read(&mut buffer) {
                Ok(0) => pipe = None,
                Ok(n) if output.len() + n <= limit => output.extend_from_slice(&buffer[..n]),
                Ok(_) => return Err(io::Error::other("Docker control output exceeds its bound")),
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) => {}
                Err(error) => return Err(error),
            }
        }
        if status.is_none() {
            status = guard
                .0
                .as_mut()
                .ok_or_else(|| io::Error::other("missing Docker child"))?
                .try_wait()?;
            if status.is_some() {
                // Do not signal a process group after the child is reaped.
                guard.0.take();
            }
        }
        if let Some(status) = status.filter(|_| pipe.is_none()) {
            return if status.success() {
                Ok(output)
            } else {
                Err(io::Error::other("Docker control command failed"))
            };
        }
        if cancelled()? {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "Docker control cancelled by request",
            ));
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Docker control timed out",
            ));
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn nonblocking(fd: &impl AsFd) -> io::Result<()> {
    use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
    fcntl_setfl(fd, fcntl_getfl(fd)? | OFlags::NONBLOCK)?;
    Ok(())
}
fn drain(reader: &mut impl Read, writer: &mut File, total: &mut usize) -> io::Result<()> {
    let mut buffer = [0u8; 16 * 1024];
    for _ in 0..32 {
        let n = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        let allowed = n.min(LOG_CAP.saturating_sub(*total));
        if allowed != 0 {
            writer.write_all(&buffer[..allowed])?;
        }
        if *total <= LOG_CAP && allowed < n {
            writer.write_all(b"\n[Ravel truncated this stream]\n")?;
        }
        *total = total.saturating_add(n);
    }
    Ok(())
}
struct ChildGuard(Option<std::process::Child>);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(child) = self.0.as_mut() {
            stop(child);
            let _ = child.wait();
        }
    }
}
// On Linux, retain the exited leader until its owned process group has
// stopped. Reaping it first could allow the PID/group number to be reused.
#[cfg(target_os = "linux")]
fn finished_task_group(
    child: &mut std::process::Child,
) -> io::Result<Option<std::process::ExitStatus>> {
    use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};
    let id = i32::try_from(child.id()).map_err(io::Error::other)?;
    let group =
        Pid::from_raw(id).ok_or_else(|| io::Error::other("task has no owned process group"))?;
    match waitid(
        WaitId::Pid(group),
        WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT,
    ) {
        Ok(Some(_)) => {}
        Ok(None) | Err(rustix::io::Errno::INTR) => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    let pgid = group.as_raw_nonzero().get();
    let leader = std::fs::read(format!("/proc/{pgid}/stat"))?;
    if task_group_stat(&leader).is_none_or(|(_, group)| group != pgid) {
        return Err(io::Error::other(
            "cannot verify the owned task process group",
        ));
    }
    match kill_process_group(group, Signal::KILL) {
        Ok(()) | Err(rustix::io::Errno::SRCH) => {}
        Err(error) => return Err(error.into()),
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while live_task_group(pgid)? {
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "owned task processes did not stop after the leader exited",
            ));
        }
        thread::sleep(Duration::from_millis(10));
    }
    child.wait().map(Some)
}

#[cfg(target_os = "linux")]
fn live_task_group(pgid: i32) -> io::Result<bool> {
    for entry in std::fs::read_dir("/proc")? {
        let entry = entry?;
        if !entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.bytes().all(|byte| byte.is_ascii_digit()))
        {
            continue;
        }
        if live_group_member(std::fs::read(entry.path().join("stat")), pgid)? {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(target_os = "linux")]
fn live_group_member(observed: io::Result<Vec<u8>>, pgid: i32) -> io::Result<bool> {
    match observed {
        Ok(stat) => Ok(task_group_stat(&stat)
            .is_some_and(|(state, group)| group == pgid && !matches!(state, b'Z' | b'X' | b'x'))),
        // The observed entry is not our pinned leader. An unrelated
        // process can exit between readdir, open and read of procfs stat.
        // Linux reports either ENOENT or ESRCH depending on the cut.
        Err(error)
            if error.raw_os_error() == Some(rustix::io::Errno::SRCH.raw_os_error())
                || matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied
                ) =>
        {
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

#[cfg(target_os = "linux")]
fn task_group_stat(bytes: &[u8]) -> Option<(u8, i32)> {
    let end = bytes.iter().rposition(|&byte| byte == b')')?;
    let mut fields = bytes[end + 1..]
        .split(u8::is_ascii_whitespace)
        .filter(|field| !field.is_empty());
    let state = *fields.next()?.first()?;
    let group = std::str::from_utf8(fields.nth(1)?).ok()?.parse().ok()?;
    Some((state, group))
}

#[cfg(not(target_os = "linux"))]
fn finished_task_group(
    child: &mut std::process::Child,
) -> io::Result<Option<std::process::ExitStatus>> {
    child.try_wait()
}

fn stop(child: &mut std::process::Child) {
    if let Some(pid) = rustix::process::Pid::from_raw(child.id() as i32) {
        let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
    }
    let _ = child.kill();
}

#[cfg(test)]
mod launch_tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn vanished_proc_entries_do_not_mask_live_members_or_other_io_errors() {
        use rustix::io::Errno;
        for error in [Errno::NOENT, Errno::SRCH] {
            assert!(!live_group_member(Err(error.into()), 12).unwrap());
        }
        let unexpected = live_group_member(Err(Errno::IO.into()), 12).unwrap_err();
        assert_eq!(unexpected.raw_os_error(), Some(Errno::IO.raw_os_error()));
        assert!(live_group_member(Ok(b"13 (command) S 1 12 1".to_vec()), 12).unwrap());
        assert!(!live_group_member(Ok(b"13 (command) Z 1 12 1".to_vec()), 12).unwrap());
        assert!(!live_group_member(Ok(b"13 (command) S 1 14 1".to_vec()), 12).unwrap());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn successful_task_stops_the_group_it_still_owns() {
        let mut child = Command::new("/bin/sh")
            .args([
                "-c",
                "sleep 10 </dev/null >/dev/null 2>&1 & printf '%s\n' $!",
            ])
            .stdout(Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap();
        let mut pid = String::new();
        child
            .stdout
            .take()
            .unwrap()
            .read_to_string(&mut pid)
            .unwrap();
        let pid = pid.trim().parse::<i32>().unwrap();
        let deadline = Instant::now() + Duration::from_secs(4);
        let status = loop {
            if let Some(status) = finished_task_group(&mut child).unwrap() {
                break status;
            }
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(5));
        };
        assert!(status.success());
        assert!(
            !std::fs::read(format!("/proc/{pid}/stat"))
                .ok()
                .is_some_and(|stat| {
                    task_group_stat(&stat)
                        .is_some_and(|(state, _)| !matches!(state, b'Z' | b'X' | b'x'))
                })
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn task_group_stat_parses_literal_process_names_without_utf8_assumptions() {
        assert_eq!(
            task_group_stat(b"12 (with ) and \xff) S 1 232 1 0"),
            Some((b'S', 232))
        );
    }

    use crate::{object::ObjectId, pipeline::Pipeline};

    fn plan() -> PipelinePlan {
        let definition = Pipeline::parse(
            "schema=1\nname='cut'\n[[tasks]]\nname='check'\nargv=['sh','-c','printf ready']\n",
        )
        .unwrap();
        PipelinePlan {
            pipeline: definition.identity().unwrap(),
            order: definition.order().unwrap(),
            definition,
            history: ObjectId([1; 32]),
            content: ObjectId([2; 32]),
            config: ObjectId([3; 32]),
        }
    }

    #[test]
    fn docker_failure_requires_exact_confirmed_task_exit() {
        assert!(matches_docker_failure(
            "owned",
            7,
            b"/owned|exited|7|false|ok
"
        ));
        for state in [
            b"/other|exited|7|false|ok
"
            .as_slice(),
            b"/owned|running|7|false|ok
",
            b"/owned|exited|7|false|engine-error
",
            b"/owned|exited|7|true|ok
",
            b"/owned|exited|8|false|ok
",
            b"/owned|exited|7|false|ok
/other|exited|7|false|ok
",
        ] {
            assert!(!matches_docker_failure("owned", 7, state));
        }
        for code in [0, 125, 126, 127, 137, 255] {
            assert!(!matches_docker_failure(
                "owned",
                code,
                format!(
                    "/owned|exited|{code}|false|ok
"
                )
                .as_bytes()
            ));
        }
    }

    #[test]
    fn launch_child() {
        let Some(path) = std::env::var_os("RAVEL_TEST_RUN_META") else {
            return;
        };
        let store = RunStore::open(Path::new(&path), true).unwrap();
        let _ = store.run_trusted_host(&plan(), |_| panic!("task started after fixture cut"));
        panic!("launch cut did not exit");
    }

    #[test]
    fn interrupted_prelaunch_run_recovers_and_retries_without_running_commands_twice() {
        let root = tempfile::tempdir().unwrap();
        let exited = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "host_run::launch_tests::launch_child"])
            .env("RAVEL_TEST_RUN_META", root.path())
            .env("RAVEL_TEST_RUN_BEFORE_START", "1")
            .output()
            .unwrap();
        assert_eq!(exited.status.code(), Some(87));
        let store = RunStore::open(root.path(), false).unwrap();
        let planned = store.recent(2).unwrap().pop().unwrap();
        assert_eq!(planned.state, "planned");
        let run = store.root().join(planned.id.to_string());
        assert!(!run.join("source").exists());
        assert!(!run.join("0.stdout").exists());
        let stopped = store.recover_interrupted(planned.id).unwrap();
        assert_eq!(stopped.state, "interrupted");
        assert_eq!(stopped.attempts[0].state, "interrupted");
        let retry = store
            .retry_full_run(&plan(), planned.id, false, |p| fs::create_dir(p))
            .unwrap();
        assert_eq!(retry.retry_of, Some(planned.id));
        assert_eq!(retry.state, "succeeded");
        assert_eq!(store.log(retry.id, "check", false).unwrap(), b"ready");
        assert!(!run.join("0.stdout").exists());
    }

    #[test]
    fn recovery_refuses_live_owner_and_leaves_unowned_plan_alone() {
        let root = tempfile::tempdir().unwrap();
        let store = RunStore::open(root.path(), true).unwrap();
        let plan = plan();
        let unowned = store.record(&plan).unwrap();
        assert_eq!(store.recover_interrupted(unowned).unwrap().state, "planned");
        let (owned, _, lock) = store
            .begin_owned_execution(&plan, RunScope::Full, None, None)
            .unwrap();
        assert!(store.recover_interrupted(owned).is_err());
        assert_eq!(store.receipt(owned).unwrap().state, "planned");
        drop(lock);
        assert_eq!(
            store.recover_interrupted(owned).unwrap().state,
            "interrupted"
        );
    }
}
