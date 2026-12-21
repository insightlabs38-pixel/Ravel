//! Windows trusted DAG execution: each worker gets its own checked source
//! bytes, dependency outputs and owned Job. This is not a host sandbox.
use super::*;
use crate::{
    artifacts::Artifact,
    isolated_tasks::{self, DependencyOutput},
    pipeline::{Pipeline, capacity::DispatchCapacity},
};
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};
use tempfile::TempDir;

enum State {
    Queued,
    Running,
    Unavailable,
    Skipped,
    Succeeded(Option<Artifact>),
}

struct AbortOnDrop<'a>(&'a AtomicBool);

impl Drop for AbortOnDrop<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

struct Worker {
    stage: TempDir,
    outcome: io::Result<(ExitStatus, Stop)>,
}

pub(super) struct ScheduleInput<'a> {
    pub captured: &'a Path,
    pub run: &'a Path,
    pub system_root: &'a Path,
    pub id: Uuid,
    pub jobs: u8,
    pub focus: Option<&'a crate::impact::Impact>,
    pub skip_reason: &'static str,
}

pub(super) fn schedule(
    store: &RunStore,
    plan: &PipelinePlan,
    frozen: &Pipeline,
    input: ScheduleInput<'_>,
) -> io::Result<RunReceipt> {
    let ScheduleInput {
        captured,
        run,
        system_root,
        id,
        jobs,
        focus,
        skip_reason,
    } = input;
    let tasks = plan
        .order
        .iter()
        .map(|name| {
            frozen
                .tasks
                .iter()
                .find(|task| &task.name == name)
                .ok_or_else(|| bad("Windows scheduler task is absent from the frozen pipeline"))
        })
        .collect::<io::Result<Vec<_>>>()?;
    let index: BTreeMap<_, _> = tasks
        .iter()
        .enumerate()
        .map(|(i, task)| (task.name.as_str(), i))
        .collect();
    let dependencies = tasks
        .iter()
        .map(|task| {
            task.needs
                .iter()
                .map(|dependency| {
                    index.get(dependency.as_str()).copied().ok_or_else(|| {
                        bad("Windows scheduler dependency is absent from the frozen pipeline")
                    })
                })
                .collect::<io::Result<Vec<_>>>()
        })
        .collect::<io::Result<Vec<_>>>()?;
    let db = store.connection()?;
    let learn = focus.is_none() && dependencies.iter().any(|row| !row.is_empty());
    let priority = if learn {
        crate::host_task_timing::order(&db, plan, &dependencies)
            .ok()
            .flatten()
    } else {
        None
    };
    let mut measured = learn.then(|| vec![0; tasks.len()]);
    let abort = AtomicBool::new(false);
    let mut state: Vec<_> = tasks.iter().map(|_| State::Queued).collect();
    if let Some(focus) = focus {
        if focus
            .tasks
            .iter()
            .map(|task| &task.name)
            .ne(plan.order.iter())
            || focus.target != plan.history.to_string()
            || focus.pipeline != plan.pipeline.to_string()
            || focus.tasks.iter().enumerate().any(|(i, task)| {
                task.selected
                    && dependencies[i]
                        .iter()
                        .any(|&dep| !focus.tasks[dep].selected)
            })
        {
            return Err(bad(
                "selected Windows tasks do not match the exact pinned dependency graph",
            ));
        }
        for (row, status) in focus.tasks.iter().zip(&mut state) {
            if !row.selected {
                attempt(
                    &db,
                    id,
                    &row.name,
                    "queued",
                    "blocked",
                    None,
                    Some(skip_reason),
                )?;
                *status = State::Skipped;
            }
        }
    }
    thread::scope(|scope| {
        let _guard = AbortOnDrop(&abort);
        let (tx, rx) = mpsc::channel();
        let mut capacity = DispatchCapacity::new(jobs, frozen.resource_capacity);
        let mut cancelled = false;
        while !capacity.idle() || state.iter().any(|state| matches!(state, State::Queued)) {
            cancelled |= store.cancellation_requested(id)?;
            let mut advanced = false;
            for ordinal in 0..tasks.len() {
                let i = priority.as_ref().map_or(ordinal, |order| order[ordinal]);
                let task = tasks[i];
                if !matches!(state[i], State::Queued) {
                    continue;
                }
                if cancelled
                    || dependencies[i]
                        .iter()
                        .any(|&dep| matches!(state[dep], State::Unavailable))
                {
                    let (next, reason) = if cancelled {
                        ("cancelled", "cancelled by request")
                    } else {
                        ("blocked", "dependency did not succeed")
                    };
                    attempt(&db, id, &task.name, "queued", next, None, Some(reason))?;
                    state[i] = State::Unavailable;
                    advanced = true;
                    continue;
                }
                if !capacity.fits(task)
                    || !dependencies[i]
                        .iter()
                        .all(|&dep| matches!(state[dep], State::Succeeded(_)))
                {
                    continue;
                }
                let outputs: Vec<_> = dependencies[i]
                    .iter()
                    .filter_map(|&dep| {
                        let State::Succeeded(Some(artifact)) = &state[dep] else {
                            return None;
                        };
                        Some(DependencyOutput {
                            directory: tasks[dep].directory.clone(),
                            artifact: artifact.clone(),
                        })
                    })
                    .collect();
                attempt(&db, id, &task.name, "queued", "running", None, None)?;
                let tx = tx.clone();
                let abort = &abort;
                let worker = thread::Builder::new()
                    .name(format!("ravel-windows-task-{i}"))
                    .spawn_scoped(scope, move || {
                        let started = learn.then(Instant::now);
                        let task_cancelled = || {
                            if abort.load(Ordering::Relaxed) {
                                Ok(true)
                            } else {
                                store.cancellation_requested(id)
                            }
                        };
                        let outcome =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                let (stage, _) = isolated_tasks::prepare(
                                    store,
                                    captured,
                                    run,
                                    &outputs,
                                    task,
                                    plan.definition.isolated_checkout.unwrap_or_default(),
                                    &task_cancelled,
                                )?;
                                let source =
                                    Dir::open_ambient_dir(stage.path(), ambient_authority())?;
                                let scratch = run.join("temp").join(i.to_string());
                                fs::create_dir(&scratch)?;
                                let outcome = run_task(
                                    task,
                                    &source,
                                    Work {
                                        source: stage.path(),
                                        logs: run,
                                        scratch: &scratch,
                                        system_root,
                                        index: i,
                                    },
                                    task_cancelled,
                                );
                                Ok::<_, io::Error>(Worker { stage, outcome })
                            }))
                            .unwrap_or_else(|_| {
                                Err(io::Error::other("Windows isolated task worker panicked"))
                            });
                        let elapsed = started
                            .map(|start| start.elapsed().as_millis().clamp(1, 3_600_000) as u64);
                        let _ = tx.send((i, outcome, elapsed));
                    });
                match worker {
                    Ok(_) => {
                        state[i] = State::Running;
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
                        state[i] = State::Unavailable;
                    }
                }
                advanced = true;
            }
            if capacity.idle() {
                if advanced {
                    continue;
                }
                return Err(bad("Windows isolated pipeline made no scheduling progress"));
            }
            let (i, worker, elapsed) = rx.recv().map_err(io::Error::other)?;
            if !matches!(state.get(i), Some(State::Running)) {
                return Err(bad("unexpected Windows isolated worker receipt"));
            }
            let task = tasks[i];
            capacity.finished(task);
            let recorded = match worker {
                Ok(worker) => {
                    record_attempt(store, &db, id, task, worker.stage.path(), worker.outcome)?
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
                    Recorded::Cancelled
                }
                Err(error) => record_attempt(store, &db, id, task, captured, Err(error))?,
            };
            state[i] = match recorded {
                Recorded::Succeeded(artifact) => {
                    if let (Some(sample), Some(elapsed)) = (&mut measured, elapsed) {
                        sample[i] = elapsed;
                    }
                    State::Succeeded(artifact)
                }
                Recorded::Cancelled => {
                    cancelled = true;
                    State::Unavailable
                }
                Recorded::Failed => State::Unavailable,
            };
        }
        cancelled |= store.cancellation_requested(id)?;
        let succeeded = !cancelled
            && state
                .iter()
                .all(|state| matches!(state, State::Succeeded(_) | State::Skipped));
        finish(
            store,
            id,
            if cancelled {
                "cancelled"
            } else if succeeded {
                "succeeded"
            } else {
                "failed"
            },
            cancelled.then_some("cancelled by request"),
        )?;
        if let Some(sample) = measured.filter(|_| succeeded) {
            // Learned timing stays advisory after the authoritative Run is
            // finished. A missing or contended hint cannot change its result.
            let _ = crate::host_task_timing::remember(store, plan, sample);
        }
        store.receipt(id)
    })
}
