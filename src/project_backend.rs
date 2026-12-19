//! Coherent Project routing for a small set of digest-pinned local HTTP backends.
use crate::{
    backend_config::BackendGeneration,
    backend_runtime::{RuntimeHost, Slot, healthy, respond_at},
    deployment_events::Wake,
    project::Project,
    run_store::RunStore,
};
use std::{
    collections::BTreeMap,
    io,
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

type Routes<'a> = BTreeMap<String, Arc<Slot<'a>>>;
type Live<'a> = Arc<Routes<'a>>;

impl Project {
    pub fn serve_backend_rollout(&self, name: &str, limit: Option<usize>) -> io::Result<()> {
        let (store, initial, owner) = self.runtime_rollout(name)?;
        let host = RuntimeHost::open(&store.root().join("backend-runtime"), owner, initial.port)?;
        let supervisor = Supervisor {
            project: self,
            store: &store,
            host: &host,
            name: &initial.name,
            owner,
        };
        let route = RwLock::new(None);
        let done = AtomicBool::new(false);
        let mut wake = Wake::register_project(&store, &initial.name)?;
        let stop = wake.stop_notifier()?;
        thread::scope(|scope| {
            let proxy = scope.spawn(|| {
                let result = serve(&host, initial.port, &route, &done, limit);
                done.store(true, Ordering::Release);
                stop();
                result
            });
            let result = supervisor.watch(&route, &done, &mut wake);
            done.store(true, Ordering::Release);
            let served = proxy
                .join()
                .map_err(|_| io::Error::other("Project backend proxy stopped"))?;
            result.and(served)
        })
    }
}

struct Supervisor<'a> {
    project: &'a Project,
    store: &'a RunStore,
    host: &'a RuntimeHost,
    name: &'a str,
    owner: Uuid,
}
impl<'a> Supervisor<'a> {
    fn watch(
        &self,
        route: &RwLock<Option<Live<'a>>>,
        done: &AtomicBool,
        wake: &mut Wake<'_>,
    ) -> io::Result<()> {
        const HEALTH: Duration = Duration::from_secs(2);
        const FALLBACK: Duration = Duration::from_secs(10);
        let mut live = None;
        let mut serving = None;
        let initial = self.project.rollout_status(self.name)?;
        if let Some(previous) = initial.serving.filter(|id| Some(*id) != initial.desired) {
            if let Ok(candidate) = self.prepare(previous, None, done) {
                if self.observe(
                    route,
                    initial.desired,
                    Some(previous),
                    Some(candidate.clone()),
                    initial.problem.as_deref(),
                    initial.problem.as_deref(),
                )? {
                    live = Some(candidate);
                    serving = Some(previous);
                }
            }
        }
        let db = self.store.connection()?;
        let mut state = initial;
        let mut tried: Option<(Option<Uuid>, bool)> = None;
        let mut follow_error = None;
        let mut repaired = None;
        let mut reconcile_due = Instant::now();
        let mut health_due = Instant::now() + HEALTH;
        let mut relevant = true;
        let mut seen = None;
        let mut wake_problem = None;
        while !done.load(Ordering::Acquire) {
            let now = Instant::now();
            if relevant || now >= reconcile_due {
                // A change committed during potentially slow Docker work
                // must be newer than the epoch this iteration consumed.
                seen = Some(wake.epoch(&db)?);
                self.project.background_refresh_project_follow(
                    self.store,
                    self.name,
                    &mut follow_error,
                );
                state = self.project.rollout_status(self.name)?;
                reconcile_due = Instant::now() + FALLBACK;
                let wanted = state.desired;
                if tried.is_none_or(|(generation, failed)| {
                    generation != wanted || (failed && state.problem.is_none())
                }) {
                    let next = wanted
                        .map(|generation| self.prepare(generation, live.as_deref(), done))
                        .transpose();
                    match next {
                        Ok(candidate) => {
                            if self.observe(
                                route,
                                wanted,
                                wanted,
                                candidate.clone(),
                                None,
                                state.problem.as_deref(),
                            )? {
                                live = candidate;
                                serving = wanted;
                                tried = Some((wanted, false));
                                repaired = None;
                                health_due = Instant::now() + HEALTH;
                            }
                        }
                        Err(_) if done.load(Ordering::Acquire) => break,
                        Err(error) => {
                            if self.project.observe_runtime_rollout(
                                self.store,
                                self.name,
                                wanted,
                                serving,
                                Some(&error.to_string()),
                                state.problem.as_deref(),
                            )? {
                                tried = Some((wanted, true));
                            }
                        }
                    }
                }
            }
            if Instant::now() >= health_due {
                health_due = Instant::now() + HEALTH;
                if let (Some(id), Some(active)) = (serving, live.as_deref()) {
                    if !self.all_ready(active) {
                        // Reread only when an unhealthy route might change
                        // status. Keep a concurrent retry or newer request.
                        let current = self.project.rollout_status(self.name)?;
                        if current.desired != state.desired {
                            relevant = true;
                            continue;
                        }
                        let wanted = current.desired;
                        let previous_problem = current.problem.as_deref();
                        let rebuilt = if repaired == Some(id) {
                            Err(io::Error::other("automatic replacement already attempted"))
                        } else {
                            repaired = Some(id);
                            self.prepare(id, Some(active), done)
                        };
                        match rebuilt {
                            Ok(candidate) => {
                                if self.observe(
                                    route,
                                    wanted,
                                    Some(id),
                                    Some(candidate.clone()),
                                    previous_problem,
                                    previous_problem,
                                )? {
                                    live = Some(candidate);
                                }
                            }
                            Err(_) if done.load(Ordering::Acquire) => break,
                            Err(error) => {
                                let problem =
                                    format!("observed Project backends lost readiness: {error}");
                                if self.observe(
                                    route,
                                    wanted,
                                    Some(id),
                                    None,
                                    Some(&problem),
                                    previous_problem,
                                )? {
                                    live = None;
                                    tried = Some((wanted, true));
                                }
                            }
                        }
                    }
                }
            }
            let sleep_until = if live.is_some() {
                health_due.min(reconcile_due)
            } else {
                reconcile_due
            };
            relevant = match wake.wait_until(
                &db,
                seen,
                sleep_until.saturating_duration_since(Instant::now()),
            ) {
                Ok(signal) => {
                    wake_problem = None;
                    signal
                }
                Err(error) => {
                    let problem = error.to_string();
                    if wake_problem.as_ref() != Some(&problem) {
                        eprintln!(
                            "Project backend notification failed; reconciling: {}",
                            problem.escape_debug()
                        );
                        wake_problem = Some(problem);
                    }
                    // A notification socket/lease fault is not a reason to
                    // stop serving the last healthy generation.
                    thread::sleep(Duration::from_millis(150));
                    true
                }
            };
        }
        Ok(())
    }

    fn all_ready(&self, active: &Routes<'a>) -> bool {
        active
            .values()
            .all(|slot| healthy(&self.host.client, slot.route, &slot.health))
    }

    fn observe(
        &self,
        route: &RwLock<Option<Live<'a>>>,
        desired: Option<Uuid>,
        serving: Option<Uuid>,
        candidate: Option<Live<'a>>,
        problem: Option<&str>,
        previous_problem: Option<&str>,
    ) -> io::Result<bool> {
        let mut active = route
            .write()
            .map_err(|_| io::Error::other("Project backend routes unavailable"))?;
        if !self.project.observe_runtime_rollout(
            self.store,
            self.name,
            desired,
            serving,
            problem,
            previous_problem,
        )? {
            return Ok(false);
        }
        let old = std::mem::replace(&mut *active, candidate);
        drop(active);
        drop(old);
        Ok(true)
    }

    fn prepare(
        &self,
        generation: Uuid,
        prior: Option<&Routes<'a>>,
        done: &AtomicBool,
    ) -> io::Result<Live<'a>> {
        let evidence = self
            .project
            .runtime_rollout_evidence(self.store, self.name, generation)?;
        let mut routes = BTreeMap::new();
        // Release evidence has already been validated in deterministic dependency order.
        for service in evidence.services {
            if done.load(Ordering::Acquire) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let spec = service
                .backend
                .ok_or_else(|| io::Error::other("missing backend definition"))?;
            let artifact = service.artifact.parse().map_err(io::Error::other)?;
            let runtime = spec.fingerprint(artifact)?.to_string();
            let reused = prior
                .and_then(|active| active.get(&service.name))
                .filter(|slot| {
                    slot.fingerprint == runtime
                        && healthy(&self.host.client, slot.route, &slot.health)
                });
            let slot = if let Some(slot) = reused {
                self.store.verify_artifact(artifact)?;
                slot.clone()
            } else {
                let node = BackendGeneration {
                    id: Uuid::new_v4(),
                    backend: self.owner,
                    artifact: service.artifact,
                    runtime,
                    source: evidence.snapshot.clone(),
                    run: evidence.run,
                    task: service.task,
                    spec,
                };
                Arc::new(
                    self.store
                        .start_backend(
                            &self.host.docker,
                            &self.host.home,
                            &self.host.client,
                            &node,
                            done,
                        )
                        .map_err(|err| {
                            io::Error::new(err.kind(), format!("service {}: {err}", service.name))
                        })?,
                )
            };
            routes.insert(service.name, slot);
        }
        for (name, slot) in &routes {
            if !healthy(&self.host.client, slot.route, &slot.health) {
                return Err(io::Error::other(format!(
                    "service {name} lost readiness before activation"
                )));
            }
        }
        if done.load(Ordering::Acquire) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        Ok(Arc::new(routes))
    }
}

fn service_path(path: &str) -> Option<(&str, String)> {
    let rest = path.strip_prefix('/')?;
    let stop = rest.find(['/', '?']).unwrap_or(rest.len());
    let (name, tail) = rest.split_at(stop);
    if !crate::project_manifest::valid_name(name) {
        return None;
    }
    let next = if tail.starts_with('/') {
        tail.to_owned()
    } else {
        format!("/{tail}")
    };
    Some((name, next))
}

fn serve(
    host: &RuntimeHost,
    port: u16,
    route: &RwLock<Option<Live<'_>>>,
    done: &AtomicBool,
    limit: Option<usize>,
) -> io::Result<()> {
    let mut count = 0;
    while !done.load(Ordering::Acquire) && limit.is_none_or(|max| count < max) {
        if let Some(request) = host.server.recv_timeout(Duration::from_millis(100))? {
            let active = route
                .read()
                .map_err(|_| io::Error::other("Project backend routes unavailable"))?
                .clone();
            let (slot, forward) = match (active.as_ref(), service_path(request.url())) {
                (Some(routes), Some((name, path))) => (routes.get(name), Some(path)),
                _ => (None, None),
            };
            respond_at(
                request,
                &host.client,
                port,
                slot.map(|slot| slot.route),
                forward.as_deref(),
                active.is_some() && slot.is_none(),
            );
            count += 1;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::service_path;

    #[test]
    fn service_routes_preserve_exact_origin_path_and_query() {
        assert_eq!(
            service_path("/api/items?limit=2"),
            Some(("api", "/items?limit=2".into()))
        );
        assert_eq!(service_path("/api?ready"), Some(("api", "/?ready".into())));
        assert_eq!(service_path("/api"), Some(("api", "/".into())));
        assert!(service_path("//api").is_none());
        assert!(service_path("/%61pi").is_none());
        assert!(service_path("/").is_none());
    }
}
