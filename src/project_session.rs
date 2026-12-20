//! Foreground, same-process coordination of an exact trusted Project watch
//! and an existing rollout. Neither a daemon nor a deployment authority.
use crate::{
    path::RepoPath,
    project::Project,
    project_follow::ProjectRolloutFollow,
    project_watch::{ProjectWatch, WatchEvent, WatchSpec},
};
use serde::Serialize;
use std::{
    io,
    net::{Shutdown, TcpListener},
    os::{
        fd::{AsFd, BorrowedFd},
        unix::net::UnixStream,
    },
    sync::atomic::{AtomicBool, Ordering},
    thread,
};

#[derive(Debug, Serialize)]
#[serde(tag = "worker", rename_all = "snake_case")]
pub enum SessionEvent {
    Watch { event: Box<WatchEvent> },
    WatchStopped { reason: String },
}

pub struct ProjectSession<'a> {
    pub rollout: &'a str,
    pub pipeline_path: RepoPath,
    pub component: String,
    pub docker: bool,
    pub requests: Option<usize>,
}

/// Compatibility name for callers using the static-only entry point.
pub type StaticProjectSession<'a> = ProjectSession<'a>;

impl Project {
    /// Run one already-configured static rollout and its matching CI watch
    /// under one foreground owner. A failed watcher does not discard an
    /// already serving healthy generation.
    pub fn supervise_static_project(
        &self,
        spec: ProjectSession<'_>,
        emit: impl FnMut(SessionEvent) -> io::Result<()> + Send,
    ) -> io::Result<()> {
        self.supervise_static_project_with_input(spec, None, emit)
    }

    pub fn supervise_static_project_with_input(
        &self,
        spec: ProjectSession<'_>,
        input: Option<BorrowedFd<'_>>,
        emit: impl FnMut(SessionEvent) -> io::Result<()> + Send,
    ) -> io::Result<()> {
        let follow = self.active_session_rule(spec.rollout)?;
        let listener = self.bind_static_rollout(spec.rollout)?;
        let (name, requests) = (spec.rollout, spec.requests);
        self.supervise_bound(spec, follow, input, emit, |drain| {
            self.serve_bound_static_rollout(name, requests, listener, |socket| {
                drain.listener_ready(socket)
            })
        })
    }

    /// Run one already-configured local OCI rollout with its matching CI watch.
    /// The CLI separately requires trust for the backend and for the CI provider.
    #[cfg(feature = "backend")]
    pub fn supervise_backend_project(
        &self,
        spec: ProjectSession<'_>,
        emit: impl FnMut(SessionEvent) -> io::Result<()> + Send,
    ) -> io::Result<()> {
        self.supervise_backend_project_with_input(spec, None, emit)
    }

    #[cfg(feature = "backend")]
    pub fn supervise_backend_project_with_input(
        &self,
        spec: ProjectSession<'_>,
        input: Option<BorrowedFd<'_>>,
        emit: impl FnMut(SessionEvent) -> io::Result<()> + Send,
    ) -> io::Result<()> {
        let follow = self.active_session_rule(spec.rollout)?;
        let bound = self.bind_backend_rollout(spec.rollout)?;
        let requests = spec.requests;
        self.supervise_bound(spec, follow, input, emit, |drain| {
            self.serve_bound_backend_rollout(bound, requests, Some(&drain.stopped))
        })
    }

    fn active_session_rule(&self, name: &str) -> io::Result<ProjectRolloutFollow> {
        let follow = self.rollout_follow_status(name)?.ok_or_else(|| {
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
        Ok(follow)
    }

    fn supervise_bound(
        &self,
        spec: ProjectSession<'_>,
        follow: ProjectRolloutFollow,
        input: Option<BorrowedFd<'_>>,
        mut emit: impl FnMut(SessionEvent) -> io::Result<()> + Send,
        serve: impl FnOnce(&Drain) -> io::Result<()>,
    ) -> io::Result<()> {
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
        let notify_control = input.map(|_| wake.stop_notifier()).transpose()?;
        let drain = Drain::new(input.is_some())?;
        thread::scope(|scope| {
            let control = input.zip(notify_control).map(|(input, notify)| {
                let drain = &drain;
                scope.spawn(move || {
                    let result = drain.wait(&input).map(|_| ());
                    drain.request();
                    notify();
                    result
                })
            });
            let stop = &drain.stopped;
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
            let serving = serve(&drain);
            drain.request();
            notify_stop();
            let ci = ci
                .join()
                .map_err(|_| io::Error::other("Project session CI watch panicked"))?;
            let control = control
                .map(|thread| {
                    thread
                        .join()
                        .map_err(|_| io::Error::other("Project session input monitor panicked"))?
                })
                .unwrap_or(Ok(()));
            serving.and(ci).and(control)
        })
    }
}

/// Process-local drain: the launcher owns stdin and never signals another
/// process by PID. A readable input (including EOF) requests shutdown; we
/// deliberately consume no bytes. The latch interrupts idle accept without
/// polling, and also lets a bounded listener exit while stdin remains open.
struct Drain {
    stopped: AtomicBool,
    latch: Option<(UnixStream, UnixStream)>,
}

impl Drain {
    fn new(controlled: bool) -> io::Result<Self> {
        Ok(Self {
            stopped: AtomicBool::new(false),
            latch: controlled.then(UnixStream::pair).transpose()?,
        })
    }

    fn request(&self) {
        self.stopped.store(true, Ordering::Release);
        if let Some((_, writer)) = &self.latch {
            let _ = writer.shutdown(Shutdown::Write);
        }
    }

    fn listener_ready(&self, socket: &TcpListener) -> io::Result<bool> {
        self.wait(socket)
    }

    fn wait(&self, candidate: &impl AsFd) -> io::Result<bool> {
        use rustix::{
            event::{PollFd, PollFlags, poll},
            io::Errno,
        };
        if self.stopped.load(Ordering::Acquire) {
            return Ok(false);
        }
        let Some((reader, _)) = &self.latch else {
            return Ok(true);
        };
        let mut fds = [
            PollFd::new(reader, PollFlags::IN),
            PollFd::new(candidate, PollFlags::IN),
        ];
        loop {
            match poll(&mut fds, None) {
                Ok(_) => break,
                Err(Errno::INTR) => (),
                Err(error) => return Err(error.into()),
            }
        }
        Ok(fds[0].revents().is_empty() && !self.stopped.load(Ordering::Acquire))
    }
}
