//! Bounded trusted-host scheduling with a private mutable checkout per task.
//! This is a workspace contract, not a host sandbox.
use crate::{
    artifacts::Artifact,
    host_run::{Execution, attempt, execute},
    isolated_tasks::{self, DependencyOutput},
    pipeline::{Pipeline, PipelinePlan, Task},
    run_store::RunStore,
};
use cap_std::{ambient_authority, fs::Dir};
use std::{
    collections::BTreeMap,
    io,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};
use tempfile::TempDir;
use uuid::Uuid;

enum TaskState {
    Queued,
    Running,
    Failed,
    Done(Option<Artifact>),
}

pub(crate) enum Outcome {
    Succeeded,
    Failed,
    Cancelled,
}

struct StopWorkers<'a>(&'a AtomicBool);
impl Drop for StopWorkers<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

pub(crate) fn schedule(
    store: &RunStore,
    definition: &Pipeline,
    plan: &PipelinePlan,
    captured: &Path,
    run: &Path,
    id: Uuid,
    jobs: u8,
) -> io::Result<Outcome> {
    let db = store.connection()?;
    let tasks: Vec<&Task> = plan
        .order
        .iter()
        .map(|name| {
            definition
                .tasks
                .iter()
                .find(|task| &task.name == name)
                .ok_or_else(|| io::Error::other("task absent from frozen pipeline"))
        })
        .collect::<io::Result<_>>()?;
    let by_name: BTreeMap<_, _> = tasks
        .iter()
        .enumerate()
        .map(|(i, t)| (t.name.as_str(), i))
        .collect();
    let dependencies = tasks
        .iter()
        .map(|task| {
            task.needs
                .iter()
                .map(|name| {
                    by_name
                        .get(name.as_str())
                        .copied()
                        .ok_or_else(|| io::Error::other("dependency absent from frozen pipeline"))
                })
                .collect::<io::Result<Vec<_>>>()
        })
        .collect::<io::Result<Vec<_>>>()?;
    let mut states: Vec<_> = (0..tasks.len()).map(|_| TaskState::Queued).collect();
    let abort = AtomicBool::new(false);
    thread::scope(|scope| {
        let _stop = StopWorkers(&abort);
        let (tx, rx) = mpsc::channel();
        let mut running = 0usize;
        let mut failed = false;
        let mut cancelled = false;
        loop {
            let requested = store.cancellation_requested(id)?;
            cancelled |= requested;
            let mut progress = false;
            for (i, task) in tasks.iter().copied().enumerate() {
                if !matches!(states[i], TaskState::Queued) {
                    continue;
                }
                if cancelled {
                    attempt(
                        &db,
                        id,
                        &task.name,
                        "queued",
                        "cancelled",
                        None,
                        Some("cancelled by request"),
                    )?;
                    states[i] = TaskState::Failed;
                    progress = true;
                    continue;
                }
                if dependencies[i]
                    .iter()
                    .any(|&dep| matches!(states[dep], TaskState::Failed))
                {
                    attempt(
                        &db,
                        id,
                        &task.name,
                        "queued",
                        "blocked",
                        None,
                        Some("dependency did not succeed"),
                    )?;
                    states[i] = TaskState::Failed;
                    failed = true;
                    progress = true;
                    continue;
                }
                if running >= usize::from(jobs)
                    || !dependencies[i]
                        .iter()
                        .all(|&dep| matches!(states[dep], TaskState::Done(_)))
                {
                    continue;
                }
                let outputs: Vec<_> = dependencies[i]
                    .iter()
                    .filter_map(|&dep| match &states[dep] {
                        TaskState::Done(Some(artifact)) => Some(DependencyOutput {
                            directory: tasks[dep].directory.clone(),
                            artifact: artifact.clone(),
                        }),
                        _ => None,
                    })
                    .collect();
                attempt(&db, id, &task.name, "queued", "running", None, None)?;
                let reply = tx.clone();
                let abort = &abort;
                let worker = thread::Builder::new()
                    .name(format!("ravel-task-{i}"))
                    .spawn_scoped(scope, move || {
                        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            let worker = WorkerContext {
                                store,
                                source: captured,
                                run,
                                id,
                                abort,
                            };
                            worker.run(task, i, &outputs)
                        }))
                        .unwrap_or_else(|_| Err(io::Error::other("isolated task worker panicked")));
                        let _ = reply.send((i, result));
                    });
                match worker {
                    Ok(_) => {
                        states[i] = TaskState::Running;
                        running += 1;
                    }
                    Err(error) => {
                        attempt(
                            &db,
                            id,
                            &task.name,
                            "running",
                            "failed",
                            None,
                            Some(&error.to_string()),
                        )?;
                        states[i] = TaskState::Failed;
                        failed = true;
                    }
                }
                progress = true;
            }
            if running == 0 {
                if states.iter().any(|s| matches!(s, TaskState::Queued)) {
                    if progress {
                        continue;
                    }
                    return Err(io::Error::other(
                        "isolated task graph did not make progress",
                    ));
                }
                return Ok(if cancelled {
                    Outcome::Cancelled
                } else if failed {
                    Outcome::Failed
                } else {
                    Outcome::Succeeded
                });
            }
            let (i, result) = rx.recv().map_err(io::Error::other)?;
            if !matches!(states.get(i), Some(TaskState::Running)) {
                return Err(io::Error::other("unexpected isolated worker receipt"));
            }
            running -= 1;
            let task = tasks[i];
            match result {
                Ok(((true, code, None), path)) => {
                    match store.capture_outputs(id, task, path.path()) {
                        Ok(outputs) => {
                            if outputs.is_none() {
                                attempt(&db, id, &task.name, "running", "succeeded", code, None)?;
                            }
                            states[i] = TaskState::Done(outputs);
                        }
                        Err(error) => {
                            attempt(
                                &db,
                                id,
                                &task.name,
                                "running",
                                "failed",
                                code,
                                Some(&error.to_string()),
                            )?;
                            states[i] = TaskState::Failed;
                            failed = true;
                        }
                    }
                }
                Ok(((false, code, Some(reason)), _)) if reason == "cancelled by request" => {
                    attempt(
                        &db,
                        id,
                        &task.name,
                        "running",
                        "cancelled",
                        code,
                        Some(&reason),
                    )?;
                    states[i] = TaskState::Failed;
                    cancelled = true;
                }
                Ok(((_, code, why), _)) => {
                    attempt(
                        &db,
                        id,
                        &task.name,
                        "running",
                        "failed",
                        code,
                        why.as_deref(),
                    )?;
                    states[i] = TaskState::Failed;
                    failed = true;
                }
                Err(error)
                    if error.kind() == io::ErrorKind::Interrupted
                        && store.cancellation_requested(id)? =>
                {
                    attempt(
                        &db,
                        id,
                        &task.name,
                        "running",
                        "cancelled",
                        None,
                        Some("cancelled by request"),
                    )?;
                    states[i] = TaskState::Failed;
                    cancelled = true;
                }
                Err(error) => {
                    attempt(
                        &db,
                        id,
                        &task.name,
                        "running",
                        "failed",
                        None,
                        Some(&error.to_string()),
                    )?;
                    states[i] = TaskState::Failed;
                    failed = true;
                }
            }
        }
    })
}

struct WorkerContext<'a> {
    store: &'a RunStore,
    source: &'a Path,
    run: &'a Path,
    id: Uuid,
    abort: &'a AtomicBool,
}
impl WorkerContext<'_> {
    fn run(
        &self,
        task: &Task,
        index: usize,
        outputs: &[DependencyOutput],
    ) -> io::Result<(Execution, TempDir)> {
        let cancelled = || {
            Ok(self.abort.load(Ordering::Relaxed) || self.store.cancellation_requested(self.id)?)
        };
        let checkout =
            isolated_tasks::prepare(self.store, self.source, self.run, outputs, &cancelled)?;
        if cancelled()? {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "cancelled by request",
            ));
        }
        let root = Dir::open_ambient_dir(checkout.path(), ambient_authority())?;
        let result = execute(
            task,
            &root,
            checkout.path(),
            self.run,
            index,
            None,
            cancelled,
        )?;
        Ok((result, checkout))
    }
}
