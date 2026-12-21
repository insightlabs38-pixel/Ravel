//! Coherent Project routing for a small set of digest-pinned local HTTP backends.
use crate::{
    backend_config::BackendGeneration,
    backend_runtime::{RuntimeHost, Slot, healthy, respond_at, respond_static_at},
    deployment_events::Wake,
    preview::StaticSite,
    project::{METADATA, Project},
    project_release::{ReleaseEvidence, ReleaseSpec},
    project_rollout::ProjectRolloutStatus,
    run_store::RunStore,
    snapshots::SnapshotSelector,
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

enum ServiceRoute<'a> {
    Backend(Arc<Slot<'a>>),
    Static(StaticSite),
}

impl<'a> ServiceRoute<'a> {
    fn backend(&self) -> Option<&Arc<Slot<'a>>> {
        match self {
            Self::Backend(slot) => Some(slot),
            Self::Static(_) => None,
        }
    }
}

type Routes<'a> = BTreeMap<String, ServiceRoute<'a>>;
type Live<'a> = Arc<Routes<'a>>;

#[derive(Debug, serde::Serialize)]
pub struct BackendPreflight {
    pub plan: String,
    pub snapshot: String,
    pub run: Uuid,
    pub ready: Vec<String>,
}

/// Permit the current desired generation to fall back to one named
/// historical generation of the same rollout, without changing desired state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HealthFallback {
    failed: Uuid,
    recovery: Uuid,
}

impl std::str::FromStr for HealthFallback {
    type Err = io::Error;

    fn from_str(value: &str) -> io::Result<Self> {
        let parse = || -> Option<Self> {
            let (failed, recovery) = value.split_once(':')?;
            let from = Uuid::parse_str(failed).ok()?;
            let to = Uuid::parse_str(recovery).ok()?;
            if from.is_nil()
                || to.is_nil()
                || from == to
                || from.to_string() != failed
                || to.to_string() != recovery
            {
                return None;
            }
            Some(Self {
                failed: from,
                recovery: to,
            })
        };
        parse().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "health fallback needs distinct canonical generation IDs: DESIRED:RECOVERY",
            )
        })
    }
}

impl HealthFallback {
    fn after_failed_repair(self, desired: Option<Uuid>, serving: Uuid) -> Option<Uuid> {
        (desired == Some(self.failed) && serving == self.failed).then_some(self.recovery)
    }

    fn holds_recorded(self, state: &ProjectRolloutStatus, verified: Option<Uuid>) -> bool {
        state.problem.is_some()
            && state.desired == Some(self.failed)
            && state.serving == Some(self.recovery)
            && verified == Some(self.recovery)
    }
}

fn preflight_owner(project: Uuid) -> Uuid {
    // Real rollout owners are v4 UUIDs. Reserve a v8-shaped domain for
    // deterministic preflight recovery, so cleanup cannot hit live owners.
    let mut names = blake3::Hasher::new();
    names.update(b"RAVEL\0LOCAL-BACKEND-PREFLIGHT-OWNER\0v1");
    names.update(project.as_bytes());
    let digest = names.finalize();
    let mut id = [0_u8; 16];
    id.copy_from_slice(&digest.as_bytes()[..16]);
    id[6] = (id[6] & 0x0f) | 0x80;
    id[8] = (id[8] & 0x3f) | 0x80;
    Uuid::from_bytes(id)
}

impl Project {
    /// Start only the exact published release's trusted local backend candidates.
    /// No rollout is registered, activated, or changed by this advisory check.
    pub fn preflight_backend_release(
        &self,
        snapshot: &SnapshotSelector,
        run: Uuid,
        spec: &ReleaseSpec,
    ) -> io::Result<BackendPreflight> {
        spec.validate_automatic()?;
        let plan = self.release_plan(snapshot, run, spec)?;
        if !(1..=8).contains(&plan.evidence.services.len())
            || plan
                .evidence
                .services
                .iter()
                .all(|service| service.backend.is_none())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "backend preflight requires 1–8 services with at least one pinned backend",
            ));
        }
        let store = RunStore::open(&self.info().root.join(METADATA), false)?;
        if plan
            .evidence
            .services
            .iter()
            .any(|service| service.backend.is_none())
        {
            crate::project_rollout::check_mixed_preflight_inventory(&store, &plan.evidence)?;
        }
        let owner = preflight_owner(self.info().id);
        let host = RuntimeHost::open_probe(&store.root().join("backend-preflight"), owner)?;
        let exact_snapshot = plan.evidence.snapshot.clone();
        let stop = AtomicBool::new(false);
        let verdict = prepare_services(&store, &host, owner, plan.evidence, None, &stop)
            .map(|routes| routes.keys().cloned().collect());
        // All route guards have dropped. Double-check cleanup and never
        // describe this as a finished success while a candidate can remain.
        host.confirm_cleanup().map_err(|error| {
            io::Error::other(format!("preflight cleanup could not be verified: {error}; use project release-preflight-recover"))
        })?;
        Ok(BackendPreflight {
            plan: plan.id,
            snapshot: exact_snapshot,
            run,
            ready: verdict?,
        })
    }

    pub fn recover_backend_preflight(&self) -> io::Result<()> {
        let store = RunStore::open(&self.info().root.join(METADATA), false)?;
        let owner = preflight_owner(self.info().id);
        let host = RuntimeHost::open_probe(&store.root().join("backend-preflight"), owner)?;
        host.confirm_cleanup()
    }

    pub fn serve_backend_rollout(&self, name: &str, limit: Option<usize>) -> io::Result<()> {
        self.serve_bound_backend_rollout(self.bind_backend_rollout(name)?, limit, None)
    }

    /// Serve with an exact migration-free post-activation fallback.
    /// The argument is session authority, not a new persistent desired ref.
    pub fn serve_backend_rollout_with_fallback(
        &self,
        name: &str,
        limit: Option<usize>,
        pair: HealthFallback,
    ) -> io::Result<()> {
        self.serve_bound_backend_rollout(
            self.bind_backend_rollout_with_fallback(name, Some(pair), false)?,
            limit,
            None,
        )
    }

    /// Prepare a standby for one exact opt-in pair while keeping the
    /// verified desired generation active. Standby capacity is explicit.
    pub fn serve_backend_rollout_with_warm_fallback(
        &self,
        name: &str,
        limit: Option<usize>,
        pair: HealthFallback,
    ) -> io::Result<()> {
        self.serve_bound_backend_rollout(
            self.bind_backend_rollout_with_fallback(name, Some(pair), true)?,
            limit,
            None,
        )
    }

    /// Acquire the actual listener and exclusive local provider owner before
    /// a combined session can admit any new CI work.
    pub(crate) fn bind_backend_rollout(&self, name: &str) -> io::Result<BoundBackendRollout> {
        self.bind_backend_rollout_with_fallback(name, None, false)
    }

    fn bind_backend_rollout_with_fallback(
        &self,
        name: &str,
        fallback: Option<HealthFallback>,
        prewarm: bool,
    ) -> io::Result<BoundBackendRollout> {
        let (store, initial, owner) = self.runtime_rollout(name)?;
        if let Some(pair) = fallback {
            if initial.desired != Some(pair.failed) {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "health fallback must name the exact current desired generation",
                ));
            }
            for generation in [pair.failed, pair.recovery] {
                // The ordinary backend admission checks identity, ownership,
                // migration-free config, and the exact artifact inventory.
                self.runtime_rollout_evidence(&store, name, generation)?;
            }
        }
        let host = RuntimeHost::open(&store.root().join("backend-runtime"), owner, initial.port)?;
        Ok(BoundBackendRollout {
            store,
            initial,
            owner,
            host,
            fallback,
            prewarm,
        })
    }

    pub(crate) fn serve_bound_backend_rollout(
        &self,
        bound: BoundBackendRollout,
        limit: Option<usize>,
        drain: Option<&AtomicBool>,
    ) -> io::Result<()> {
        let BoundBackendRollout {
            store,
            initial,
            owner,
            host,
            fallback,
            prewarm,
        } = bound;
        let supervisor = Supervisor {
            project: self,
            store: &store,
            host: &host,
            name: &initial.name,
            owner,
            fallback,
            prewarm,
        };
        let route = RwLock::new(None);
        let done = AtomicBool::new(false);
        let mut wake = Wake::register_project(&store, &initial.name)?;
        let stop = wake.stop_notifier()?;
        let outcome = thread::scope(|scope| {
            let proxy = scope.spawn(|| {
                let result = serve(&host, initial.port, &route, &done, limit, drain);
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
        });
        drop(route); // Release the last route guards while the owner is still locked.
        let cleaned = host.confirm_cleanup();
        outcome.and(cleaned)
    }
}

pub(crate) struct BoundBackendRollout {
    store: RunStore,
    initial: ProjectRolloutStatus,
    owner: Uuid,
    host: RuntimeHost,
    fallback: Option<HealthFallback>,
    prewarm: bool,
}

struct Supervisor<'a> {
    project: &'a Project,
    store: &'a RunStore,
    host: &'a RuntimeHost,
    name: &'a str,
    owner: Uuid,
    fallback: Option<HealthFallback>,
    prewarm: bool,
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
        // A restarted supervisor must reconstitute and check the recorded
        // recovery before treating the failed desired generation as held.
        // If it cannot load the recovery we keep ordinary startup behavior.
        let mut tried = self
            .fallback
            .filter(|pair| pair.holds_recorded(&state, serving))
            .map(|_| (state.desired, true));
        let mut follow_error = None;
        let mut repaired = None;
        let mut standby: Option<Live<'a>> = None;
        let mut prepared_for = None;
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
                if prepared_for != wanted {
                    prepared_for = None;
                    standby = None;
                }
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
                                let previous = std::mem::replace(&mut live, candidate);
                                serving = wanted;
                                tried = Some((wanted, false));
                                repaired = None;
                                if let Some(pair) = self.fallback.filter(|pair| {
                                    self.prewarm
                                        && wanted == Some(pair.failed)
                                        && prepared_for != wanted
                                }) {
                                    prepared_for = wanted;
                                    match self.prepare(
                                        pair.recovery,
                                        previous.as_deref().or(live.as_deref()),
                                        done,
                                    ) {
                                        Ok(candidate) => standby = Some(candidate),
                                        Err(_) if done.load(Ordering::Acquire) => break,
                                        Err(error) => eprintln!(
                                            "Recovery generation {} did not prewarm; on-demand recovery remains enabled: {}",
                                            pair.recovery,
                                            error.to_string().escape_debug()
                                        ),
                                    }
                                    // Slow standby preparation may have crossed a
                                    // committed desired update. Reconcile before
                                    // either health or later standby use.
                                    relevant = true;
                                    continue;
                                }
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
                    if let Some(service) = first_unready(self.host, active) {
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
                                let mut problem = format!(
                                    "Project backend service {service} lost readiness: {error}"
                                );
                                let mut next_serving = Some(id);
                                let mut next_route = None;
                                if let Some(recovery) = self
                                    .fallback
                                    .and_then(|pair| pair.after_failed_repair(wanted, id))
                                {
                                    let warmed = standby.take();
                                    prepared_for = None;
                                    let prepared = match warmed {
                                        Some(candidate)
                                            if first_unready(self.host, &candidate).is_none() =>
                                        {
                                            Ok(candidate)
                                        }
                                        Some(candidate) => {
                                            self.prepare(recovery, Some(&candidate), done)
                                        }
                                        None => self.prepare(recovery, Some(active), done),
                                    };
                                    match prepared {
                                        Ok(candidate) => {
                                            next_serving = Some(recovery);
                                            next_route = Some(candidate);
                                            problem.push_str(&format!("; serving exact recovery generation {recovery}"));
                                        }
                                        Err(_) if done.load(Ordering::Acquire) => break,
                                        Err(error) => problem.push_str(&format!("; recovery generation {recovery} was not ready: {error}")),
                                    }
                                }
                                if self.observe(
                                    route,
                                    wanted,
                                    next_serving,
                                    next_route.clone(),
                                    Some(&problem),
                                    previous_problem,
                                )? {
                                    live = next_route;
                                    serving = next_serving;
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
        prepare_services(self.store, self.host, self.owner, evidence, prior, done)
    }
}

fn prepare_services<'a>(
    store: &RunStore,
    host: &'a RuntimeHost,
    owner: Uuid,
    evidence: ReleaseEvidence,
    prior: Option<&Routes<'a>>,
    done: &AtomicBool,
) -> io::Result<Live<'a>> {
    let mut routes = BTreeMap::new();
    // Release evidence has already been validated in deterministic dependency order.
    for service in evidence.services {
        if done.load(Ordering::Acquire) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let artifact = service.artifact.parse().map_err(io::Error::other)?;
        let Some(spec) = service.backend else {
            let site = StaticSite::load(store, artifact)
                .map_err(|error| service_error(&service.name, error))?;
            if !site.has_index() {
                return Err(io::Error::other(format!(
                    "service {} has no index.html",
                    service.name
                )));
            }
            routes.insert(service.name, ServiceRoute::Static(site));
            continue;
        };
        let runtime = spec.fingerprint(artifact)?.to_string();
        let reused = prior
            .and_then(|active| active.get(&service.name))
            .and_then(ServiceRoute::backend)
            .filter(|slot| {
                slot.fingerprint == runtime && healthy(&host.client, slot.route, &slot.health)
            });
        let slot = if let Some(slot) = reused {
            store
                .verify_artifact(artifact)
                .map_err(|error| service_error(&service.name, error))?;
            slot.clone()
        } else {
            let node = BackendGeneration {
                id: Uuid::new_v4(),
                backend: owner,
                artifact: service.artifact,
                runtime,
                source: evidence.snapshot.clone(),
                run: evidence.run,
                task: service.task,
                spec,
            };
            Arc::new(
                store
                    .start_backend(&host.docker, &host.home, &host.client, &node, done)
                    .map_err(|error| service_error(&service.name, error))?,
            )
        };
        routes.insert(service.name, ServiceRoute::Backend(slot));
    }
    if let Some(service) = first_unready(host, &routes) {
        return Err(io::Error::other(format!(
            "service {service} lost readiness before activation"
        )));
    }
    if done.load(Ordering::Acquire) {
        return Err(io::ErrorKind::Interrupted.into());
    }
    Ok(Arc::new(routes))
}

fn first_unready<'r>(host: &RuntimeHost, routes: &'r Routes<'_>) -> Option<&'r str> {
    routes.iter().find_map(|(name, route)| {
        route
            .backend()
            .filter(|slot| !healthy(&host.client, slot.route, &slot.health))
            .map(|_| name.as_str())
    })
}

fn service_error(service: &str, error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("service {service}: {error}"))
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
    drain: Option<&AtomicBool>,
) -> io::Result<()> {
    let mut count = 0;
    let stopping =
        || done.load(Ordering::Acquire) || drain.is_some_and(|flag| flag.load(Ordering::Acquire));
    while !stopping() && limit.is_none_or(|max| count < max) {
        if let Some(request) = host.server()?.recv_timeout(Duration::from_millis(100))? {
            if stopping() {
                break;
            }
            let active = route
                .read()
                .map_err(|_| io::Error::other("Project backend routes unavailable"))?
                .clone();
            let (slot, forward) = match (active.as_ref(), service_path(request.url())) {
                (Some(routes), Some((name, path))) => (routes.get(name), Some(path)),
                _ => (None, None),
            };
            if let (Some(ServiceRoute::Static(site)), Some(path)) = (slot, forward.as_deref()) {
                respond_static_at(request, port, path, site);
            } else {
                respond_at(
                    request,
                    &host.client,
                    port,
                    slot.and_then(ServiceRoute::backend).map(|slot| slot.route),
                    forward.as_deref(),
                    active.is_some() && slot.is_none(),
                );
            }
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

#[cfg(test)]
mod fallback_tests {
    use super::*;

    #[test]
    fn exact_fallback_is_inert_for_another_desired_or_failing_recovery() {
        let expected = Uuid::new_v4();
        let recovery = Uuid::new_v4();
        let unrelated = Uuid::new_v4();
        let pair: HealthFallback = format!("{expected}:{recovery}").parse().unwrap();
        assert_eq!(
            pair.after_failed_repair(Some(expected), expected),
            Some(recovery)
        );
        assert_eq!(pair.after_failed_repair(Some(unrelated), expected), None);
        assert_eq!(pair.after_failed_repair(Some(expected), recovery), None);
        assert_eq!(pair.after_failed_repair(None, expected), None);

        let mut saved = ProjectRolloutStatus {
            name: "fixture".into(),
            port: 8080,
            backend: true,
            desired: Some(expected),
            serving: Some(recovery),
            problem: Some("held".into()),
            spool_budget: None,
        };
        assert!(pair.holds_recorded(&saved, Some(recovery)));
        assert!(!pair.holds_recorded(&saved, None));
        saved.problem = None; // exact operator retry
        assert!(!pair.holds_recorded(&saved, Some(recovery)));
        for malformed in [
            format!("{expected}:{expected}"),
            format!("{expected}:{}", Uuid::nil()),
            format!("{expected}:{recovery}:extra"),
            format!("{expected}:{}", recovery.simple()),
            expected.to_string(),
        ] {
            assert!(malformed.parse::<HealthFallback>().is_err());
        }
    }
}
