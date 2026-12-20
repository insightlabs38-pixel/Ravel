//! Foreground, same-process coordination of an exact trusted Project watch
//! and an existing static rollout. Neither a daemon nor a deployment authority.
use crate::{
    path::RepoPath,
    project::Project,
    project_watch::{ProjectWatch, WatchEvent, WatchSpec},
};
use serde::Serialize;
use std::{
    io,
    sync::atomic::{AtomicBool, Ordering},
    thread,
};

#[derive(Debug, Serialize)]
#[serde(tag = "worker", rename_all = "snake_case")]
pub enum SessionEvent {
    Watch { event: Box<WatchEvent> },
    WatchStopped { reason: String },
}

pub struct StaticProjectSession<'a> {
    pub rollout: &'a str,
    pub pipeline_path: RepoPath,
    pub component: String,
    pub docker: bool,
    pub requests: Option<usize>,
}

impl Project {
    /// Run one already-configured static rollout and its matching CI watch
    /// under one foreground owner. A failed watcher does not discard an
    /// already serving healthy generation.
    pub fn supervise_static_project(
        &self,
        spec: StaticProjectSession<'_>,
        mut emit: impl FnMut(SessionEvent) -> io::Result<()> + Send,
    ) -> io::Result<()> {
        let follow = self.rollout_follow_status(spec.rollout)?.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "register an exact Project rollout follow rule first",
            )
        })?;
        if follow.paused {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Project rollout follow is paused; inspect its exact generation first",
            ));
        }
        // Reserve the port before admitting a single CI Run. Existing
        // independent supervisors retain their usual ownership boundaries.
        let listener = self.bind_static_rollout(spec.rollout)?;
        if spec.requests == Some(0) {
            return Ok(());
        }
        let status = self.rollout_follow_status(spec.rollout)?.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::WouldBlock,
                "Project rollout follow disappeared",
            )
        })?;
        if status.paused
            || status.reference != follow.reference
            || status.pipeline != follow.pipeline
        {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Project rollout follow changed before session startup",
            ));
        }
        let mut watch = ProjectWatch::open(
            self,
            WatchSpec {
                reference: follow.reference.parse().map_err(io::Error::other)?,
                pipeline: follow.pipeline.parse().map_err(io::Error::other)?,
                path: spec.pipeline_path,
                component: spec.component,
                docker: spec.docker,
            },
        )?;
        let wake = watch.listen_for_ref_updates()?;
        let notify_stop = wake.stop_notifier()?;
        let stopped = AtomicBool::new(false);
        thread::scope(|scope| {
            let stop = &stopped;
            let ci = scope.spawn(move || {
                let follow = (|| {
                    while !stop.load(Ordering::Acquire) {
                        let epoch = wake.epoch()?;
                        if stop.load(Ordering::Acquire) {
                            break;
                        }
                        if let Some(event) = watch.step()? {
                            emit(SessionEvent::Watch {
                                event: Box::new(event),
                            })?;
                        }
                        if !stop.load(Ordering::Acquire) {
                            wake.wait_after(epoch)?;
                        }
                    }
                    Ok::<_, io::Error>(())
                })();
                if let Err(error) = &follow {
                    let _ = emit(SessionEvent::WatchStopped {
                        reason: error.to_string(),
                    });
                }
                follow
            });
            let serving = self.serve_bound_static_rollout(spec.rollout, spec.requests, listener);
            stopped.store(true, Ordering::Release);
            notify_stop();
            let ci = ci
                .join()
                .map_err(|_| io::Error::other("Project session CI watch panicked"))?;
            serving.and(ci)
        })
    }
}
