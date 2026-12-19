//! Coherent Project routing for a small set of digest-pinned local HTTP backends.
use crate::{
    backend_config::BackendGeneration,
    backend_runtime::{RuntimeHost, Slot, healthy, respond_at},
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
        thread::scope(|scope| {
            let proxy = scope.spawn(|| {
                let result = serve(&host, initial.port, &route, &done, limit);
                done.store(true, Ordering::Release);
                result
            });
            let result = supervisor.watch(&route, &done);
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
    fn watch(&self, route: &RwLock<Option<Live<'a>>>, done: &AtomicBool) -> io::Result<()> {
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
                    None,
                )? {
                    live = Some(candidate);
                    serving = Some(previous);
                }
            }
        }
        let mut tried: Option<(Option<Uuid>, bool)> = None;
        let mut checked = Instant::now();
        let mut followed = checked - Duration::from_secs(1);
        let mut follow_error = None;
        let mut repaired = None;
        while !done.load(Ordering::Acquire) {
            if followed.elapsed() >= Duration::from_secs(1) {
                self.project.background_refresh_project_follow(
                    self.store,
                    self.name,
                    &mut follow_error,
                );
                followed = Instant::now();
            }
            let state = self.project.rollout_status(self.name)?;
            let wanted = state.desired;
            if tried.is_none_or(|(generation, failed)| {
                generation != wanted || (failed && state.problem.is_none())
            }) {
                let next = wanted
                    .map(|generation| self.prepare(generation, live.as_deref(), done))
                    .transpose();
                match next {
                    Ok(candidate) => {
                        if self.observe(route, wanted, wanted, candidate.clone(), None)? {
                            live = candidate;
                            serving = wanted;
                            tried = Some((wanted, false));
                            repaired = None;
                            checked = Instant::now();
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
                        )? {
                            tried = Some((wanted, true));
                        }
                    }
                }
            } else if checked.elapsed() >= Duration::from_secs(2) {
                checked = Instant::now();
                if let (Some(id), Some(active)) = (serving, live.as_deref()) {
                    if !self.all_ready(active) {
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
                                    state.problem.as_deref(),
                                )? {
                                    live = Some(candidate);
                                }
                            }
                            Err(_) if done.load(Ordering::Acquire) => break,
                            Err(error) => {
                                let problem =
                                    format!("observed Project backends lost readiness: {error}");
                                if self.observe(route, wanted, Some(id), None, Some(&problem))? {
                                    live = None;
                                    tried = Some((wanted, true));
                                }
                            }
                        }
                    }
                }
            }
            thread::sleep(Duration::from_millis(80));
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
    ) -> io::Result<bool> {
        let mut active = route
            .write()
            .map_err(|_| io::Error::other("Project backend routes unavailable"))?;
        if !self
            .project
            .observe_runtime_rollout(self.store, self.name, desired, serving, problem)?
        {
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
