//! Bounded task scheduling with a private mutable checkout per task.
//! The trusted-host profile is a workspace contract, not a host sandbox.
use crate::{
    artifacts::Artifact,
    host_run::{Execution, attempt, execute},
    impact::Impact,
    isolated_tasks::{self, DependencyOutput},
    object::ObjectId,
    oci::{self, Docker},
    pipeline::{Pipeline, PipelinePlan, Task, capacity::DispatchCapacity},
    run_store::{IMPACT_SKIP_REASON, IsolatedCacheMiss as Miss, RunStore},
    task_cache::{self, CacheHit, Lookup},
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
    time::Instant,
};
use tempfile::TempDir;
use uuid::Uuid;

enum TaskState {
    Skipped,
    Queued,
    Running,
    Failed,
    Done(Option<Artifact>),
}

pub(crate) struct Options<'a> {
    pub(crate) jobs: u8,
    pub(crate) cache_scope: Option<&'a str>,
    pub(crate) docker: Option<&'a Docker>,
    pub(crate) focus: Option<&'a Impact>,
}

type MissTrace = (Miss, Option<Box<task_cache::Basis>>);

enum WorkerReceipt {
    Executed(Execution, TempDir, Option<ObjectId>, Option<MissTrace>),
    Reusable {
        key: ObjectId,
        hit: CacheHit,
        artifact: Artifact,
        checkout: Option<TempDir>,
    },
}

pub(crate) enum Outcome {
    Succeeded(Option<Vec<u64>>),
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
    options: Options<'_>,
) -> io::Result<Outcome> {
    if options.docker.is_some() != definition.uses_oci()
        || (options.cache_scope.is_some() && (options.docker.is_some() || options.focus.is_some()))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "isolated scheduler provider does not match the pinned tasks",
        ));
    }
    let mut db = store.connection()?;
    let probe_replay = if options.cache_scope.is_some() {
        task_cache::ensure(&db)?;
        task_cache::has_replay_candidate(store, &db)
    } else {
        false
    };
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
    let learn = options.docker.is_none()
        && options.cache_scope.is_none()
        && options.focus.is_none()
        && dependencies.iter().any(|row| !row.is_empty());
    let priority = if learn {
        crate::host_task_timing::order(&db, plan, &dependencies)
            .ok()
            .flatten()
    } else {
        None
    };
    let mut measured = learn.then(|| vec![0; tasks.len()]);
    let mut states: Vec<_> = (0..tasks.len()).map(|_| TaskState::Queued).collect();
    if let Some(focus) = options.focus {
        if focus.tasks.len() != tasks.len()
            || focus
                .tasks
                .iter()
                .zip(&tasks)
                .any(|(i, task)| i.name != task.name)
            || focus.tasks.iter().enumerate().any(|(i, task)| {
                task.selected
                    && dependencies[i]
                        .iter()
                        .any(|&dep| !focus.tasks[dep].selected)
            })
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "focused isolated task set is not closed",
            ));
        }
        for (i, task) in focus.tasks.iter().enumerate() {
            if !task.selected {
                attempt(
                    &db,
                    id,
                    &task.name,
                    "queued",
                    "blocked",
                    None,
                    Some(match task.reason {
                        "outside_selected_archive_services" => "outside selected archived services",
                        "outside_selected_preview_task" => crate::run_store::PREVIEW_SKIP_REASON,
                        _ => IMPACT_SKIP_REASON,
                    }),
                )?;
                states[i] = TaskState::Skipped;
            }
        }
    }
    let abort = AtomicBool::new(false);
    thread::scope(|scope| {
        let _stop = StopWorkers(&abort);
        let (tx, rx) = mpsc::channel();
        let mut capacity = DispatchCapacity::new(options.jobs, definition.resource_capacity);
        let mut failed = false;
        let mut cancelled = false;
        let mut misses = Vec::new();
        loop {
            let requested = store.cancellation_requested(id)?;
            cancelled |= requested;
            let mut progress = false;
            for ordinal in 0..tasks.len() {
                let i = priority.as_ref().map_or(ordinal, |order| order[ordinal]);
                let task = tasks[i];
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
                if !capacity.fits(task)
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
                        let started = learn.then(Instant::now);
                        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            let worker = WorkerContext {
                                store,
                                source: captured,
                                run,
                                id,
                                abort,
                                policy: plan.config,
                                admission: plan.definition.isolated_checkout.unwrap_or_default(),
                                cache: options.cache_scope,
                                probe_replay,
                                docker: options.docker,
                            };
                            worker.run(task, i, &outputs)
                        }))
                        .unwrap_or_else(|_| Err(io::Error::other("isolated task worker panicked")));
                        let elapsed = started
                            .map(|start| start.elapsed().as_millis().clamp(1, 3_600_000) as u64);
                        let _ = reply.send((i, result, elapsed));
                    });
                match worker {
                    Ok(_) => {
                        states[i] = TaskState::Running;
                        capacity.started(task);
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
            if capacity.idle() {
                if states.iter().any(|s| matches!(s, TaskState::Queued)) {
                    if progress {
                        continue;
                    }
                    return Err(io::Error::other(
                        "isolated task graph did not make progress",
                    ));
                }
                if let Err(error) = task_cache::record_misses(&mut db, id, &misses) {
                    // An optional diagnostic must not change Run authority,
                    // task receipts or the outcome of otherwise valid work.
                    eprintln!(
                        "Could not save isolated cache observations: {}",
                        error.to_string().escape_debug()
                    );
                }
                return Ok(if cancelled {
                    Outcome::Cancelled
                } else if failed {
                    Outcome::Failed
                } else {
                    Outcome::Succeeded(measured)
                });
            }
            let (i, result, elapsed) = rx.recv().map_err(io::Error::other)?;
            if !matches!(states.get(i), Some(TaskState::Running)) {
                return Err(io::Error::other("unexpected isolated worker receipt"));
            }
            let task = tasks[i];
            capacity.finished(task);
            let result = match result {
                Ok(WorkerReceipt::Reusable {
                    key,
                    hit,
                    artifact,
                    checkout,
                }) => {
                    if store.cancellation_requested(id)? {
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
                        continue;
                    }
                    match task_cache::replay(store, id, &task.name, key, hit) {
                        Ok(()) => {
                            states[i] = TaskState::Done(Some(artifact));
                            continue;
                        }
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                            let worker = WorkerContext {
                                store,
                                source: captured,
                                run,
                                id,
                                abort: &abort,
                                policy: plan.config,
                                admission: plan.definition.isolated_checkout.unwrap_or_default(),
                                cache: None,
                                probe_replay: false,
                                docker: options.docker,
                            };
                            let fallback = if let Some(checkout) = checkout {
                                Ok(checkout)
                            } else {
                                isolated_tasks::prepare(
                                    store,
                                    captured,
                                    run,
                                    &[],
                                    task,
                                    worker.admission,
                                    &|| worker.cancelled(),
                                )
                                .map(|(checkout, _)| checkout)
                            };
                            fallback
                                .and_then(|checkout| worker.execute_prepared(task, i, checkout))
                                .map(|(outcome, checkout)| {
                                    WorkerReceipt::Executed(
                                        outcome,
                                        checkout,
                                        None,
                                        Some((Miss::EvidenceChanged, None)),
                                    )
                                })
                        }
                        Err(error) => return Err(error),
                    }
                }
                result => result,
            };
            if store.observe_isolated_cache {
                if let Ok(WorkerReceipt::Executed(_, _, _, Some((reason, basis)))) = &result {
                    misses.push((task.name.as_str(), *reason, basis.clone()));
                }
            }
            match result {
                Ok(WorkerReceipt::Executed((true, code, None), path, key, _)) => {
                    match store.capture_outputs(id, task, path.path()) {
                        Ok(outputs) => {
                            if outputs.is_none() {
                                attempt(&db, id, &task.name, "running", "succeeded", code, None)?;
                            }
                            if let (Some(key), Some(artifact)) = (key, outputs.as_ref()) {
                                task_cache::remember(&db, id, &task.name, key, artifact)?;
                            }
                            if let (Some(sample), Some(elapsed)) = (&mut measured, elapsed) {
                                sample[i] = elapsed;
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
                Ok(WorkerReceipt::Executed((false, code, Some(reason)), _, _, _))
                    if reason == "cancelled by request" =>
                {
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
                Ok(WorkerReceipt::Executed((_, code, why), _, _, _)) => {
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
                Ok(WorkerReceipt::Reusable { .. }) => unreachable!("cache result was reconciled"),
                Err(error)
                    if options.docker.is_some() && error.kind() == io::ErrorKind::WouldBlock =>
                {
                    // Leave attempts running for exact named-container recovery.
                    // The scoped workers still receive the abort signal before ownership returns.
                    return Err(error);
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
    policy: ObjectId,
    admission: crate::pipeline::CheckoutBudget,
    cache: Option<&'a str>,
    probe_replay: bool,
    docker: Option<&'a Docker>,
}
impl WorkerContext<'_> {
    fn cancelled(&self) -> io::Result<bool> {
        Ok(self.abort.load(Ordering::Relaxed) || self.store.cancellation_requested(self.id)?)
    }

    fn run(
        &self,
        task: &Task,
        index: usize,
        outputs: &[DependencyOutput],
    ) -> io::Result<WorkerReceipt> {
        let cancelled = || self.cancelled();
        // An exact replay does not launch a command. Avoid writing its
        // private checkout when there are no dependent artifact overlays.
        let mut observed_miss = None;
        if let Some(scope) = self
            .cache
            .filter(|_| self.probe_replay && task.deterministic_host_cache && outputs.is_empty())
        {
            match isolated_tasks::replay_projection(self.source, task, self.admission, &cancelled) {
                Ok(projection) => {
                    let key_for = || {
                        task_cache::action_key(task, projection, outputs, self.policy, scope).ok()
                    };
                    if let Some(key) = key_for() {
                        match task_cache::lookup(self.store, key, &task.name)? {
                            Lookup::Reusable(hit, artifact) if key_for() == Some(key) => {
                                return Ok(WorkerReceipt::Reusable {
                                    key,
                                    hit,
                                    artifact,
                                    checkout: None,
                                });
                            }
                            Lookup::Reusable(_, _) => {}
                            Lookup::NotReused(reason) => observed_miss = Some((key, reason)),
                        }
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => return Err(error),
                Err(_) => {} // Keep the ordinary preparation error and fallback semantics.
            }
        }
        let (checkout, projection) = isolated_tasks::prepare(
            self.store,
            self.source,
            self.run,
            outputs,
            task,
            self.admission,
            &cancelled,
        )?;
        let evaluate = |observe| {
            self.cache.zip(projection).and_then(|(scope, input)| {
                task_cache::evaluate_action(task, input, outputs, self.policy, scope, observe).ok()
            })
        };
        let key_for = || evaluate(false).map(|(id, _)| id);
        let (key, basis) = evaluate(self.store.observe_isolated_cache)
            .map_or((None, None), |(key, basis)| (Some(key), basis));
        let mut miss = self.cache.map(|_| {
            if task.deterministic_host_cache {
                Miss::ActionUnavailable
            } else {
                Miss::TaskNotOptedIn
            }
        });
        if let Some((_, reason)) = observed_miss.filter(|(prior, _)| Some(*prior) == key) {
            miss = Some(reason);
        } else if let Some(key) = key {
            match task_cache::lookup(self.store, key, &task.name)? {
                Lookup::Reusable(hit, artifact) if key_for() == Some(key) => {
                    return Ok(WorkerReceipt::Reusable {
                        key,
                        hit,
                        artifact,
                        checkout: Some(checkout),
                    });
                }
                Lookup::Reusable(_, _) => miss = Some(Miss::ActionChanged),
                Lookup::NotReused(reason) => miss = Some(reason),
            }
        }
        let (execution, checkout) = self.execute_prepared(task, index, checkout)?;
        let stable = key.filter(|key| key_for() == Some(*key));
        let observed = miss.map(|reason| (reason, basis.filter(|_| stable.is_some())));
        Ok(WorkerReceipt::Executed(
            execution, checkout, stable, observed,
        ))
    }

    fn execute_prepared(
        &self,
        task: &Task,
        index: usize,
        checkout: TempDir,
    ) -> io::Result<(Execution, TempDir)> {
        let cancelled = || self.cancelled();
        if cancelled()? {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "cancelled by request",
            ));
        }
        let root = Dir::open_ambient_dir(checkout.path(), ambient_authority())?;
        let name = self.docker.map(|_| oci::name(self.id, index));
        let result = execute(
            task,
            &root,
            checkout.path(),
            self.run,
            index,
            self.docker.zip(name.as_deref()),
            cancelled,
        )?;
        Ok((result, checkout))
    }
}
