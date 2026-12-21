//! Explicit, trusted serial native executables under an owned Windows Job.
//! Process lifetime is controlled; this is not a sandbox.
use crate::{
    owned_run::{OWNED_LAUNCH, attempt, finish, finish_from},
    pipeline::{PipelinePlan, Task},
    run_store::{RunReceipt, RunScope, RunStore, VERIFIED_WINDOWS_FAILURE},
};
use cap_std::{ambient_authority, fs::Dir};
use std::{
    collections::BTreeSet,
    env,
    ffi::{OsStr, OsString},
    fs::{self, File},
    io::{self, Read, Write},
    os::windows::{ffi::OsStrExt, io::AsRawHandle},
    path::{Component, Path, PathBuf, Prefix},
    process::{Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;
use win32job::{ExtendedLimitInfo, Job};

const WORKER: &str = "__ravel_owned_task_worker";
const LOG_CAP: usize = 1 << 20;
// A worker-side start/wait error is not a task's observed exit. This
// reserved status is also inconclusive if a task returns it deliberately.
const WORKER_START_FAILURE: i32 = -255;

/// Internal entry point for the Ravel executable's gated helper.
#[doc(hidden)]
pub fn dispatch_worker() {
    let mut args = env::args_os().skip(1);
    if args.next().as_deref() != Some(OsStr::new(WORKER)) {
        return;
    }
    let result = (|| {
        let mut gate = [0];
        // No process can start until the owner assigned this exact helper.
        io::stdin().read_exact(&mut gate)?;
        if gate != *b"G" {
            return Err(bad("invalid owned Windows task gate"));
        }
        let program = args
            .next()
            .map(PathBuf::from)
            .filter(|p| p.is_absolute() && is_executable(p))
            .ok_or_else(|| bad("invalid owned Windows executable"))?;
        Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .status()
    })();
    match result {
        Ok(status) => std::process::exit(status.code().unwrap_or(WORKER_START_FAILURE)),
        Err(error) => {
            eprintln!("Windows task helper: {}", error.to_string().escape_debug());
            std::process::exit(WORKER_START_FAILURE);
        }
    }
}

fn bad(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn is_executable(path: &Path) -> bool {
    path.extension()
        .and_then(OsStr::to_str)
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
}

mod parallel;

fn admit_windows_definition(plan: &PipelinePlan, scope: RunScope<'_>) -> io::Result<()> {
    if plan.definition.uses_oci() {
        return Err(bad("Windows trusted execution does not run OCI tasks"));
    }
    if plan.definition.isolated_jobs.is_some()
        && (!matches!(
            scope,
            RunScope::Full
                | RunScope::WindowsProjectSnapshot(_)
                | RunScope::ProposalPreview(..)
                | RunScope::Focused(..)
                | RunScope::ArchiveRebuild(..)
                | RunScope::GitlinkInputs(_)
                | RunScope::LfsInputs(_)
        ) || plan
            .definition
            .tasks
            .iter()
            .any(|task| task.deterministic_host_cache))
    {
        return Err(bad(
            "Windows isolated tasks require standalone, development or preview scope without cache reuse",
        ));
    }
    Ok(())
}

impl RunStore {
    pub(crate) fn run_gitlink_scope(
        &self,
        plan: &PipelinePlan,
        inputs: &crate::run_store::GitlinkInputs,
        materialize: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<RunReceipt> {
        self.run_windows_scoped(plan, RunScope::GitlinkInputs(inputs), None, materialize)
    }

    pub(crate) fn run_lfs_scope(
        &self,
        plan: &PipelinePlan,
        inputs: &crate::run_store::LfsInputs,
        materialize: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<RunReceipt> {
        self.run_windows_scoped(plan, RunScope::LfsInputs(inputs), None, materialize)
    }

    pub fn run_windows_focused(
        &self,
        plan: &PipelinePlan,
        selection: &crate::impact::Impact,
        materialize: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<RunReceipt> {
        if plan.definition.isolated_jobs.is_none() {
            return Err(bad("focused Windows Runs require isolated task checkouts"));
        }
        crate::impact::validate_focused_selection(plan, selection, false)?;
        self.run_windows_scoped(
            plan,
            RunScope::Focused(selection, &[], None),
            None,
            materialize,
        )
    }

    /// Run a frozen native Windows pipeline. The caller must select
    /// the trusted-host provider explicitly and materialize its exact source.
    pub fn run_windows_trusted(
        &self,
        plan: &PipelinePlan,
        retry_of: Option<Uuid>,
        materialize: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<RunReceipt> {
        self.run_windows_scoped(plan, RunScope::Full, retry_of, materialize)
    }

    /// Run a pinned Project Snapshot for local Windows development. This
    /// scope is not eligible for protected validation or release promotion.
    pub fn run_windows_project_snapshot(
        project: &crate::project::Project,
        selector: &crate::snapshots::SnapshotSelector,
        component: &str,
        pipeline: &crate::path::RepoPath,
        output_budget: Option<u64>,
    ) -> io::Result<RunReceipt> {
        Self::run_windows_project_snapshot_with_retry(
            project,
            selector,
            component,
            pipeline,
            output_budget,
            None,
        )
    }

    /// Run a pinned Project Snapshot with an optional exact same-scope retry.
    /// The new Run has fresh tasks and remains development-only.
    pub fn run_windows_project_snapshot_with_retry(
        project: &crate::project::Project,
        selector: &crate::snapshots::SnapshotSelector,
        component: &str,
        pipeline: &crate::path::RepoPath,
        output_budget: Option<u64>,
        retry_of: Option<Uuid>,
    ) -> io::Result<RunReceipt> {
        let plan = project.pipeline_plan(selector, component, pipeline)?;
        admit_windows_definition(&plan, RunScope::WindowsProjectSnapshot(plan.history))?;
        let store = Self::open(&project.info().root.join(crate::project::METADATA), true)?
            .with_artifact_byte_budget(output_budget);
        let exact = crate::snapshots::SnapshotSelector::Id(plan.history);
        store.run_windows_scoped(
            &plan,
            RunScope::WindowsProjectSnapshot(plan.history),
            retry_of,
            |into| project.materialize_snapshot(&exact, into).map(|_| ()),
        )
    }

    pub(crate) fn run_windows_project_probe(
        &self,
        plan: &PipelinePlan,
        materialize: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<RunReceipt> {
        self.run_windows_scoped(
            plan,
            RunScope::WindowsProjectSnapshot(plan.history),
            None,
            materialize,
        )
    }

    pub(crate) fn run_composition(
        &self,
        plan: &PipelinePlan,
        materialize: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<RunReceipt> {
        self.run_windows_scoped(plan, RunScope::Composition(plan.history), None, materialize)
    }

    pub(crate) fn run_proposal_preview(
        &self,
        plan: &PipelinePlan,
        operation: Uuid,
        selected: Option<&crate::impact::Impact>,
        materialize: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<RunReceipt> {
        self.run_windows_scoped(
            plan,
            RunScope::ProposalPreview(operation, selected),
            None,
            materialize,
        )
    }

    pub(crate) fn run_archive_rebuild(
        &self,
        plan: &PipelinePlan,
        archive: crate::object::ObjectId,
        selected: Option<&crate::impact::Impact>,
        materialize: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<RunReceipt> {
        if let Some(impact) = selected {
            if plan.definition.isolated_jobs.is_none() {
                return Err(bad(
                    "selective Windows archive rebuild requires isolated task checkouts",
                ));
            }
            crate::impact::validate_focused_selection(plan, impact, false)?;
        }
        self.run_windows_scoped(
            plan,
            RunScope::ArchiveRebuild(archive, selected),
            None,
            materialize,
        )
    }

    fn run_windows_scoped(
        &self,
        plan: &PipelinePlan,
        scope: RunScope<'_>,
        retry_of: Option<Uuid>,
        materialize: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<RunReceipt> {
        admit_windows_definition(plan, scope)?;
        let system_root = env::var_os("SystemRoot")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .ok_or_else(|| bad("Windows SystemRoot is unavailable"))?;
        let (id, run, _owner) = self.begin_owned_execution(plan, scope, retry_of, None)?;
        let db = self.connection()?;
        if db
            .execute(
                "UPDATE runs SET state='running' WHERE id=?1 AND state='planned'",
                [id.to_string()],
            )
            .map_err(crate::repository::sql_error)?
            != 1
        {
            return Err(io::Error::other("Run changed before Windows launch"));
        }
        let skip_reason = match scope {
            RunScope::ArchiveRebuild(..) => "outside selected archived services",
            RunScope::ProposalPreview(..) => crate::run_store::PREVIEW_SKIP_REASON,
            _ => crate::run_store::IMPACT_SKIP_REASON,
        };
        if scope
            .task_selection()
            .is_some_and(|impact| impact.tasks.iter().all(|task| !task.selected))
        {
            if self.cancellation_requested(id)? {
                finish(self, id, "cancelled", Some("cancelled by request"))?;
            } else {
                for task in &plan.order {
                    attempt(&db, id, task, "queued", "blocked", None, Some(skip_reason))?;
                }
                finish(self, id, "succeeded", None)?;
            }
            return self.receipt(id);
        }
        let captured = run.join("source");
        if let Err(error) = materialize(&captured) {
            finish(self, id, "failed", Some("source materialization failed"))?;
            return Err(io::Error::new(error.kind(), format!("Run {id}: {error}")));
        }
        let frozen = self.definition(id)?;
        let scratch = run.join("temp");
        fs::create_dir(&scratch)?;
        if let Some(jobs) = frozen.isolated_jobs {
            return parallel::schedule(
                self,
                plan,
                &frozen,
                parallel::ScheduleInput {
                    captured: &captured,
                    run: &run,
                    system_root: &system_root,
                    id,
                    jobs,
                    focus: scope.task_selection(),
                    skip_reason,
                },
            );
        }
        let source = Dir::open_ambient_dir(&captured, ambient_authority())?;
        let mut passed = BTreeSet::new();
        for (index, name) in plan.order.iter().enumerate() {
            if self.cancellation_requested(id)? {
                finish(self, id, "cancelled", Some("cancelled by request"))?;
                return self.receipt(id);
            }
            let task = frozen
                .tasks
                .iter()
                .find(|task| &task.name == name)
                .ok_or_else(|| io::Error::other("missing frozen Windows task"))?;
            if !task.needs.iter().all(|needed| passed.contains(needed)) {
                attempt(
                    &db,
                    id,
                    name,
                    "queued",
                    "blocked",
                    None,
                    Some("dependency did not succeed"),
                )?;
                continue;
            }
            attempt(&db, id, name, "queued", "running", None, None)?;
            let result = run_task(
                task,
                &source,
                Work {
                    source: &captured,
                    logs: &run,
                    scratch: &scratch,
                    system_root: &system_root,
                    index,
                },
                || self.cancellation_requested(id),
            );
            match record_attempt(self, &db, id, task, &captured, result)? {
                Recorded::Succeeded(_) => {
                    passed.insert(name.clone());
                }
                Recorded::Failed => (),
                Recorded::Cancelled => {
                    finish(self, id, "cancelled", Some("cancelled by request"))?;
                    return self.receipt(id);
                }
            }
        }
        finish(
            self,
            id,
            if passed.len() == plan.order.len() {
                "succeeded"
            } else {
                "failed"
            },
            None,
        )?;
        self.receipt(id)
    }

    /// Mark a stopped Windows Run without repeating its commands.
    pub fn recover_interrupted(&self, id: Uuid) -> io::Result<RunReceipt> {
        let current = self.receipt(id)?;
        if !matches!(current.state.as_str(), "planned" | "running")
            || self.definition(id)?.uses_oci()
        {
            return Ok(current);
        }
        let path = self.root().join(id.to_string()).join("owner.lock");
        let mut owner = match fs::OpenOptions::new().read(true).write(true).open(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound && current.state == "planned" => {
                return Ok(current);
            }
            result => result?,
        };
        fs2::FileExt::try_lock_exclusive(&owner)?;
        let current = self.receipt(id)?;
        if matches!(current.state.as_str(), "planned" | "running") {
            let mut marker = [0; OWNED_LAUNCH.len()];
            owner.read_exact(&mut marker)?;
            if &marker != OWNED_LAUNCH {
                return Err(bad("Run ownership marker changed"));
            }
            finish_from(
                self,
                id,
                &current.state,
                "interrupted",
                Some("runner exited before writing its terminal receipt"),
            )?;
        }
        self.receipt(id)
    }
}

#[derive(Clone, Copy)]
enum Stop {
    Completed,
    Deadline,
    Cancelled,
}

enum Recorded {
    Succeeded(Option<crate::artifacts::Artifact>),
    Failed,
    Cancelled,
}

fn record_attempt(
    store: &RunStore,
    db: &rusqlite::Connection,
    id: Uuid,
    task: &Task,
    source: &Path,
    result: io::Result<(ExitStatus, Stop)>,
) -> io::Result<Recorded> {
    let name = &task.name;
    let (state, code, reason, outcome) = match result {
        Ok((status, Stop::Completed)) if status.success() => {
            match store.capture_outputs(id, task, source) {
                Ok(Some(artifact)) => return Ok(Recorded::Succeeded(Some(artifact))),
                Ok(None) => ("succeeded", status.code(), None, Recorded::Succeeded(None)),
                Err(error) => (
                    "failed",
                    status.code(),
                    Some(error.to_string()),
                    Recorded::Failed,
                ),
            }
        }
        Ok((_, Stop::Cancelled)) => (
            "cancelled",
            None,
            Some("cancelled by request".into()),
            Recorded::Cancelled,
        ),
        Ok((_, Stop::Deadline)) => (
            "failed",
            None,
            Some("task deadline exceeded".into()),
            Recorded::Failed,
        ),
        Ok((status, Stop::Completed)) if status.code() == Some(WORKER_START_FAILURE) => (
            "failed",
            None,
            Some("owned Windows worker could not start or observe the task".into()),
            Recorded::Failed,
        ),
        Ok((status, Stop::Completed)) => (
            "failed",
            status.code(),
            Some(VERIFIED_WINDOWS_FAILURE.into()),
            Recorded::Failed,
        ),
        Err(error) => ("failed", None, Some(error.to_string()), Recorded::Failed),
    };
    attempt(db, id, name, "running", state, code, reason.as_deref())?;
    Ok(outcome)
}

struct Work<'a> {
    source: &'a Path,
    logs: &'a Path,
    scratch: &'a Path,
    system_root: &'a Path,
    index: usize,
}

fn join_workspace_path(root: &Path, relative: &str) -> PathBuf {
    let mut native = root.to_path_buf();
    // RepoPath is slash-separated even on Windows, unlike the components
    // accepted by a verbatim Win32 path. Append typed segments separately.
    native.extend(relative.split('/'));
    native
}

fn task_path(
    task: &Task,
    source: &Dir,
    captured: &Path,
    system_root: &Path,
) -> io::Result<(PathBuf, PathBuf, OsString)> {
    let captured = fs::canonicalize(captured)?;
    let (directory, cap) = if let Some(directory) = &task.directory {
        let cap = crate::restore::open_parent(source.try_clone()?, directory)?;
        (join_workspace_path(&captured, directory), cap)
    } else {
        (captured.clone(), source.try_clone()?)
    };
    // Only the operating system's standard tool directories participate in
    // implicit discovery. An ambient PATH or a dirty working repo cannot
    // shadow a pinned command.
    let safe_path: Vec<_> = [
        system_root.join("System32"),
        system_root.join("System32/WindowsPowerShell/v1.0"),
        system_root.to_owned(),
    ]
    .into_iter()
    .filter_map(|p| fs::canonicalize(p).ok())
    .filter(|p| !p.starts_with(&captured))
    .collect();
    let typed = task
        .native_argv("windows")
        .first()
        .ok_or_else(|| bad("empty Windows task command"))?;
    let arg = Path::new(typed);
    let program = if arg.is_absolute() {
        arg.to_path_buf()
    } else if typed.contains(['/', '\\']) {
        let text = typed.replace('\\', "/");
        let text = text.strip_prefix("./").unwrap_or(&text);
        let relative: crate::path::RepoPath = text.parse().map_err(io::Error::other)?;
        let (parent, leaf) = relative
            .as_str()
            .rsplit_once('/')
            .unwrap_or(("", relative.as_str()));
        let dir = if parent.is_empty() {
            cap
        } else {
            crate::restore::open_parent(cap, parent)?
        };
        if !dir.symlink_metadata(leaf)?.is_file() {
            return Err(bad("Windows task command is not an ordinary executable"));
        }
        join_workspace_path(&directory, relative.as_str())
    } else {
        let exe = if arg.extension().is_none() {
            format!("{typed}.exe")
        } else {
            typed.clone()
        };
        let name: crate::path::RepoPath = exe.parse().map_err(io::Error::other)?;
        safe_path
            .iter()
            .map(|path| path.join(name.as_str()))
            .find(|path| path.is_file())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "Windows task executable not found on the approved PATH",
                )
            })?
    };
    if !is_executable(&program) || !program.is_file() {
        return Err(bad("Windows trusted tasks require a native .exe program"));
    }
    Ok((
        fs::canonicalize(program)?,
        directory,
        env::join_paths(&safe_path).map_err(io::Error::other)?,
    ))
}

// Keep canonical handles and exact spelling for all Ravel filesystem
// work. A short DOS-drive path is more interoperable as the *child's*
// current directory: Win32 verbatim paths have different slash and
// normalization rules. Use the ordinary form only if it resolves back to
// the very same canonical directory, never for UNC, volume or device paths.
fn process_directory(canonical: PathBuf) -> PathBuf {
    const MAX_PATH_WITH_NUL: usize = 260;
    let mut components = canonical.components();
    let Some(Component::Prefix(prefix)) = components.next() else {
        return canonical;
    };
    let Prefix::VerbatimDisk(drive) = prefix.kind() else {
        return canonical;
    };
    if components.next() != Some(Component::RootDir) {
        return canonical;
    }
    let mut ordinary = PathBuf::from(format!("{}:\\", char::from(drive)));
    for part in components {
        let Component::Normal(name) = part else {
            return canonical;
        };
        ordinary.push(name);
    }
    if ordinary.as_os_str().encode_wide().count() < MAX_PATH_WITH_NUL
        && fs::canonicalize(&ordinary).is_ok_and(|resolved| resolved == canonical)
    {
        ordinary
    } else {
        canonical
    }
}

fn run_task(
    task: &Task,
    source: &Dir,
    work: Work<'_>,
    cancel: impl Fn() -> io::Result<bool>,
) -> io::Result<(ExitStatus, Stop)> {
    let Work {
        source: captured,
        logs,
        scratch,
        system_root,
        index,
    } = work;
    let (program, directory, path) = task_path(task, source, captured, system_root)?;
    let mut keys = BTreeSet::new();
    for key in task.environment.keys() {
        let folded = key.to_ascii_uppercase();
        if matches!(
            folded.as_str(),
            "PATH" | "SYSTEMROOT" | "WINDIR" | "TEMP" | "TMP"
        ) || !keys.insert(folded)
        {
            return Err(bad(
                "Windows task environment overrides a reserved or aliased key",
            ));
        }
    }
    let out = File::create_new(logs.join(format!("{index}.stdout")))?;
    let err = File::create_new(logs.join(format!("{index}.stderr")))?;
    let mut limits = ExtendedLimitInfo::new();
    limits.limit_kill_on_job_close();
    let job = Job::create_with_limit_info(&limits).map_err(io::Error::other)?;
    let deadline = Instant::now() + Duration::from_secs(u64::from(task.timeout_seconds));
    let mut child = Command::new(env::current_exe()?)
        .arg(WORKER)
        .arg(program)
        .args(&task.native_argv("windows")[1..])
        .current_dir(process_directory(directory))
        .env_clear()
        .env("SystemRoot", system_root)
        .env("WINDIR", system_root)
        .env("PATH", path)
        .env("TEMP", scratch)
        .env("TMP", scratch)
        .envs(&task.environment)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut gate = child
        .stdin
        .take()
        .ok_or_else(|| bad("missing owned Windows startup pipe"))?;
    if let Err(error) = job.assign_process(child.as_raw_handle() as isize) {
        drop(gate);
        let _ = child.wait();
        return Err(io::Error::other(error));
    }
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| bad("missing Windows task stdout"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| bad("missing Windows task stderr"))?;

    thread::scope(|scope| {
        let log_out = scope.spawn(|| bounded_log(stdout, out));
        let log_err = scope.spawn(|| bounded_log(stderr, err));
        let waited = (|| {
            if cancel()? {
                return Ok((None, Stop::Cancelled));
            }
            if Instant::now() >= deadline {
                return Ok((None, Stop::Deadline));
            }
            gate.write_all(b"G")?;
            drop(gate);
            let mut status = None;
            let mut next_check = Instant::now();
            let end = loop {
                status = status.or(child.try_wait()?);
                if status.is_some()
                    && job
                        .query_basic_and_io_accounting_info()
                        .map_err(io::Error::other)?
                        .active_processes
                        == 0
                {
                    break Stop::Completed;
                }
                if Instant::now() >= deadline {
                    break Stop::Deadline;
                }
                if Instant::now() >= next_check {
                    if cancel()? {
                        break Stop::Cancelled;
                    }
                    next_check = Instant::now() + Duration::from_millis(50);
                }
                thread::sleep(Duration::from_millis(10));
            };
            Ok::<_, io::Error>((status, end))
        })();
        // Assignment is proven locally. Normal completion requires an
        // empty Job; all other outcomes close it before waiting for pipes.
        drop(job);
        let status = child.wait();
        let out = log_out
            .join()
            .map_err(|_| io::Error::other("Windows stdout logger stopped"))?;
        let err = log_err
            .join()
            .map_err(|_| io::Error::other("Windows stderr logger stopped"))?;
        out?;
        err?;
        let (observed, stopped) = waited?;
        Ok((observed.map_or(status, Ok)?, stopped))
    })
}

fn bounded_log(mut stream: impl Read, mut log: File) -> io::Result<()> {
    let mut written = 0;
    let mut buffer = [0; 32 << 10];
    loop {
        let n = stream.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        let keep = n.min(LOG_CAP - written);
        log.write_all(&buffer[..keep])?;
        written += keep;
    }
    log.sync_all()
}

#[cfg(test)]
mod process_directory_tests {
    use super::*;

    #[test]
    fn native_child_uses_an_ordinary_spelling_only_for_the_same_local_directory() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("child working directory");
        fs::create_dir(&folder).unwrap();
        let canonical = fs::canonicalize(folder).unwrap();
        let ordinary = process_directory(canonical.clone());
        assert_eq!(fs::canonicalize(&ordinary).unwrap(), canonical);
        if matches!(canonical.components().next(), Some(Component::Prefix(prefix))
            if matches!(prefix.kind(), Prefix::VerbatimDisk(_)))
            && canonical.as_os_str().encode_wide().count() < 260
        {
            assert!(
                matches!(ordinary.components().next(), Some(Component::Prefix(prefix))
                if matches!(prefix.kind(), Prefix::Disk(_)))
            );
        }
        for unchanged in [
            PathBuf::from(r"\\?\UNC\outside.invalid\external\workspace"),
            PathBuf::from(r"\\.\DeviceNotAWorkingDirectory"),
            canonical.join("not an existing directory"),
            canonical.join("a".repeat(260)),
        ] {
            assert_eq!(process_directory(unchanged.clone()), unchanged);
        }
    }
}
