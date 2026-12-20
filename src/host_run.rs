//! Run lifecycle, logs and artifacts shared by explicitly authorized trusted
//! host execution and the local Linux Docker provider.
use crate::{
    impact::{CompilerObservation, Impact},
    oci::{self, Docker},
    path::RepoPath,
    pipeline::{PipelinePlan, Task},
    restore::open_parent,
    run_store::{IMPACT_SKIP_REASON, RunReceipt, RunScope, RunStore},
};
use cap_std::{ambient_authority, fs::Dir};
use rusqlite::{TransactionBehavior, params};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{self, Read, Write},
    os::{fd::AsFd, unix::process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

const LOG_CAP: usize = 1 << 20;
const OWNED_LAUNCH: &[u8; 16] = b"ravel-run-owner1";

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
        materialize: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<RunReceipt> {
        self.run_tasks(
            plan,
            RunScope::ProposalPreview(operation),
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
        let impact = match scope {
            RunScope::Focused(impact, _) => Some(impact),
            _ => None,
        };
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
            let result = execute(
                task,
                &base,
                &captured,
                &run,
                i,
                container
                    .as_ref()
                    .map(|(provider, name)| (*provider, name.as_str())),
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

    fn begin_owned_execution(
        &self,
        plan: &PipelinePlan,
        scope: RunScope<'_>,
        retry_of: Option<Uuid>,
        watch: Option<crate::object::ObjectId>,
    ) -> io::Result<(Uuid, PathBuf, File)> {
        let id = Uuid::new_v4();
        let run = self.root().join(id.to_string());
        let mut c = self.connection()?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(crate::repository::sql_error)?;
        Self::insert_execution(&tx, id, plan, scope, retry_of)?;
        if let Some(rule) = watch {
            tx.execute(
                "INSERT INTO project_watch_runs(rule,history,run) VALUES(?1,?2,?3)",
                params![&rule.0[..], &plan.history.0[..], id.to_string()],
            )
            .map_err(crate::repository::sql_error)?;
        }
        // No reader can see a planned execution before its owner is locked.
        fs::create_dir(&run)?;
        let mut lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(run.join("owner.lock"))?;
        fs2::FileExt::try_lock_exclusive(&lock)?;
        lock.write_all(OWNED_LAUNCH)?;
        lock.sync_all()?;
        File::open(&run)?.sync_all()?;
        File::open(self.root())?.sync_all()?;
        tx.commit().map_err(crate::repository::sql_error)?;
        Ok((id, run, lock))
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

pub(crate) fn attempt(
    c: &rusqlite::Connection,
    id: Uuid,
    task: &str,
    prior: &str,
    state: &str,
    code: Option<i32>,
    reason: Option<&str>,
) -> io::Result<()> {
    if c.execute("UPDATE attempts SET state=?1,exit_code=?2,reason=?3 WHERE run=?4 AND task=?5 AND attempt=1 AND state=?6",
        params![state,code,reason,id.to_string(),task,prior]).map_err(crate::repository::sql_error)?!=1{
        return Err(io::Error::other("Run attempt state changed"));
    }
    Ok(())
}
fn finish(store: &RunStore, id: Uuid, state: &str, reason: Option<&str>) -> io::Result<()> {
    finish_from(store, id, "running", state, reason)
}
fn finish_from(
    store: &RunStore,
    id: Uuid,
    prior: &str,
    state: &str,
    reason: Option<&str>,
) -> io::Result<()> {
    let mut c = store.connection()?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(crate::repository::sql_error)?;
    let task_state = match state {
        "interrupted" => "interrupted",
        "cancelled" => "cancelled",
        _ => "blocked",
    };
    tx.execute(
        "UPDATE attempts SET state=?1,reason=?2 WHERE run=?3 AND state IN ('queued','running')",
        params![task_state, reason, id.to_string()],
    )
    .map_err(crate::repository::sql_error)?;
    if tx
        .execute(
            "UPDATE runs SET state=?1 WHERE id=?2 AND state=?3",
            params![state, id.to_string(), prior],
        )
        .map_err(crate::repository::sql_error)?
        != 1
    {
        return Err(io::Error::other("Run terminal state changed"));
    }
    tx.commit().map_err(crate::repository::sql_error)?;
    if state == "succeeded" {
        crate::deployment_events::run_committed(&c, id);
    }
    Ok(())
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
        let mut command = Command::new(&task.argv[0]);
        command
            .args(&task.argv[1..])
            .current_dir(&directory)
            .env_clear()
            .env("PATH", "/usr/local/bin:/usr/bin:/bin")
            .envs(&task.environment);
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
            if let Some(status) = child.try_wait()? {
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
fn stop(child: &mut std::process::Child) {
    if let Some(pid) = rustix::process::Pid::from_raw(child.id() as i32) {
        let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
    }
    let _ = child.kill();
}

#[cfg(test)]
mod launch_tests {
    use super::*;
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
