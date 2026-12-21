//! Coherent loopback static deployments from exact, verified Project release plans.
use crate::{
    object::ObjectId,
    preview::{SpooledStaticSite, StaticSite},
    project::{METADATA, Project},
    project_manifest::valid_name,
    project_release::{Migration, ReleaseEvidence, ReleaseSpec},
    repository::sql_error,
    run_store::RunStore,
    snapshots::SnapshotSelector,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use std::{
    io,
    net::{Ipv4Addr, SocketAddr},
    sync::Arc,
};
use uuid::Uuid;

#[derive(Debug, Serialize)]
pub struct ProjectRolloutStatus {
    pub name: String,
    pub port: u16,
    pub desired: Option<Uuid>,
    pub serving: Option<Uuid>,
    pub problem: Option<String>,
    pub backend: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spool_budget: Option<u64>,
}

#[derive(Debug, Serialize)]
pub struct ProjectGeneration {
    pub id: Uuid,
    pub release: String,
    pub previous: Option<Uuid>,
}

#[derive(Clone, Copy)]
pub(crate) enum Promotion<'a> {
    Manual,
    Latest,
    Follow(crate::project_follow::Witness<'a>),
}

impl Project {
    pub(crate) fn rollout_store(&self, create: bool) -> io::Result<RunStore> {
        RunStore::open(&self.info().root.join(METADATA), create)
    }

    pub fn rollout_init(&self, name: &str, port: u16) -> io::Result<ProjectRolloutStatus> {
        self.rollout_initialize(name, port, false, None)
    }

    /// Register a static rollout with an owner-configured per-generation
    /// logical disk budget. The release spec cannot increase this budget.
    pub fn rollout_init_spooled(
        &self,
        name: &str,
        port: u16,
        byte_budget: u64,
    ) -> io::Result<ProjectRolloutStatus> {
        let bytes = i64::try_from(byte_budget)
            .ok()
            .filter(|&value| value > 0)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "spool budget must be a positive SQLite byte count",
                )
            })?;
        self.rollout_initialize(name, port, false, Some(bytes))
    }

    #[cfg(all(feature = "backend", unix))]
    pub fn rollout_init_backend(&self, name: &str, port: u16) -> io::Result<ProjectRolloutStatus> {
        self.rollout_initialize(name, port, true, None)
    }

    fn rollout_initialize(
        &self,
        name: &str,
        port: u16,
        backend: bool,
        spool_budget: Option<i64>,
    ) -> io::Result<ProjectRolloutStatus> {
        if !valid_name(name) || port == 0 || (backend && port < 1024) {
            return invalid("Project rollout requires a valid name and fixed loopback port");
        }
        let mut c = self.rollout_store(true)?.connection()?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS project_rollouts(
                name TEXT PRIMARY KEY COLLATE NOCASE, port INTEGER NOT NULL UNIQUE,
                desired TEXT REFERENCES project_generations(id),
                serving TEXT REFERENCES project_generations(id), problem TEXT
            ) WITHOUT ROWID, STRICT;
            CREATE TABLE IF NOT EXISTS project_generations(
                id TEXT PRIMARY KEY, rollout TEXT NOT NULL REFERENCES project_rollouts(name),
                release TEXT NOT NULL, evidence TEXT NOT NULL,
                previous TEXT REFERENCES project_generations(id)
            ) WITHOUT ROWID, STRICT;",
        )
        .map_err(sql_error)?;
        if backend {
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS project_runtime_rollouts(
                    name TEXT PRIMARY KEY COLLATE NOCASE REFERENCES project_rollouts(name),
                    owner TEXT NOT NULL UNIQUE
                ) WITHOUT ROWID, STRICT;",
            )
            .map_err(sql_error)?;
        }
        if tx
            .execute(
                "INSERT INTO project_rollouts(name,port) VALUES(?1,?2) ON CONFLICT DO NOTHING",
                params![name, port],
            )
            .map_err(sql_error)?
            != 1
        {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Project rollout name or port is taken",
            ));
        }
        if backend {
            tx.execute(
                "INSERT INTO project_runtime_rollouts VALUES(?1,?2)",
                params![name, Uuid::new_v4().to_string()],
            )
            .map_err(sql_error)?;
        }
        if let Some(bytes) = spool_budget {
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS project_spooled_rollouts(
                    name TEXT PRIMARY KEY COLLATE NOCASE REFERENCES project_rollouts(name),
                    byte_budget INTEGER NOT NULL CHECK(byte_budget>0)
                ) WITHOUT ROWID, STRICT;",
            )
            .map_err(sql_error)?;
            tx.execute(
                "INSERT INTO project_spooled_rollouts VALUES(?1,?2)",
                params![name, bytes],
            )
            .map_err(sql_error)?;
        }
        let status = status(&tx, name)?;
        tx.commit().map_err(sql_error)?;
        Ok(status)
    }

    #[cfg(feature = "signing")]
    pub(crate) fn rollout_generation_evidence(
        &self,
        name: &str,
        id: Uuid,
    ) -> io::Result<(ProjectRolloutStatus, ProjectGeneration, ReleaseEvidence)> {
        let mut db = self.rollout_store(false)?.connection()?;
        let tx = db.transaction().map_err(sql_error)?;
        let rollout = status(&tx, name)?;
        let (release, evidence) = generation(&tx, &rollout.name, id)?;
        let previous: Option<String> = tx
            .query_row(
                "SELECT previous FROM project_generations WHERE id=?1 AND rollout=?2",
                params![id.to_string(), rollout.name],
                |row| row.get(0),
            )
            .map_err(sql_error)?;
        let previous = previous
            .map(|value| value.parse().map_err(io::Error::other))
            .transpose()?;
        if let Some(previous) = previous {
            generation(&tx, &rollout.name, previous)?;
        }
        tx.commit().map_err(sql_error)?;
        Ok((
            rollout,
            ProjectGeneration {
                id,
                release,
                previous,
            },
            evidence,
        ))
    }

    pub fn rollout_status(&self, name: &str) -> io::Result<ProjectRolloutStatus> {
        status(&self.rollout_store(false)?.connection()?, name)
    }

    /// Read recorded rollout state and compatible local presence without
    /// opening or upgrading the runtime store for write.
    pub fn observe_rollout(
        &self,
        name: &str,
    ) -> io::Result<(ProjectRolloutStatus, crate::deployment::SupervisorPresence)> {
        let runtime = RunStore::open_read_only(&self.info().root.join(METADATA))?;
        let view = status(&runtime.connection()?, name)?;
        let presence = crate::deployment_events::project_presence(&runtime, &view.name);
        Ok((view, presence))
    }

    /// Ask the supervisor to recheck this exact failed generation, not a new release.
    pub fn rollout_retry(&self, name: &str, expected: Uuid) -> io::Result<ProjectRolloutStatus> {
        let mut c = self.rollout_store(false)?.connection()?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let current = status(&tx, name)?;
        if current.desired != Some(expected) || current.problem.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Project rollout retry requires the exact desired generation with a recorded problem",
            ));
        }
        tx.execute(
            "UPDATE project_rollouts SET problem=NULL WHERE name=?1",
            [name],
        )
        .map_err(sql_error)?;
        let pending = status(&tx, name)?;
        crate::deployment_events::project_epoch(&tx, &pending.name)?;
        tx.commit().map_err(sql_error)?;
        crate::deployment_events::project_committed(&c, &pending.name);
        Ok(pending)
    }

    pub fn rollout_promote(
        &self,
        name: &str,
        expected: Option<Uuid>,
        selector: &SnapshotSelector,
        run: Uuid,
        spec: &ReleaseSpec,
    ) -> io::Result<ProjectGeneration> {
        let plan = self.plan_recorded_release(selector, run, spec)?;
        self.rollout_activate(name, expected, &plan.id, &plan.evidence, Promotion::Manual)
    }

    /// Select the newest full success for one pinned Snapshot and pipeline.
    pub fn rollout_promote_latest(
        &self,
        name: &str,
        expected: Option<Uuid>,
        selector: &SnapshotSelector,
        pipeline: ObjectId,
        spec: &ReleaseSpec,
    ) -> io::Result<(ProjectGeneration, Uuid)> {
        let snapshot = self.resolve_snapshot(selector)?;
        let store = self.rollout_store(false)?;
        let run = store
            .latest_full_success(snapshot.id, snapshot.content, pipeline)?
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "no successful full Run for this exact Snapshot and pipeline",
                )
            })?;
        let plan = self.plan_recorded_release(&SnapshotSelector::Id(snapshot.id), run, spec)?;
        let generation =
            self.rollout_activate(name, expected, &plan.id, &plan.evidence, Promotion::Latest)?;
        Ok((generation, run))
    }

    /// Activate only the exact local plan that has passed detached signature verification.
    #[cfg(feature = "signing")]
    pub fn rollout_promote_verified(
        &self,
        name: &str,
        expected: Option<Uuid>,
        verified: crate::signing::VerifiedRelease,
    ) -> io::Result<ProjectGeneration> {
        let plan = verified.0;
        if plan.evidence.project != self.info().id {
            return invalid("signed release belongs to a different Project");
        }
        self.rollout_activate(name, expected, &plan.id, &plan.evidence, Promotion::Manual)
    }

    pub fn rollout_rollback(
        &self,
        name: &str,
        expected: Uuid,
        target: Uuid,
    ) -> io::Result<ProjectGeneration> {
        let c = self.rollout_store(false)?.connection()?;
        let (release, evidence) = generation(&c, name, target)?;
        self.rollout_activate(name, Some(expected), &release, &evidence, Promotion::Manual)
    }

    pub(crate) fn rollout_activate(
        &self,
        name: &str,
        expected: Option<Uuid>,
        release: &str,
        evidence: &ReleaseEvidence,
        promotion: Promotion<'_>,
    ) -> io::Result<ProjectGeneration> {
        let store = self.rollout_store(false)?;
        let mut db = store.connection()?;
        if runtime_owner(&db, name)?.is_some() {
            #[cfg(feature = "backend")]
            validate_backends(&store, self.info().id, release, evidence)?;
            #[cfg(not(feature = "backend"))]
            return invalid("this build does not support Project backend rollouts");
        } else {
            let routes = static_routes(self.info().id, release, evidence)?;
            if let Some(bytes) = spool_budget(&db, name)? {
                SpooledStaticSite::preflight_rollout(&store, routes, bytes)?;
            } else {
                StaticSite::compose(&store, release.parse().map_err(io::Error::other)?, routes)?;
            }
        }
        let encoded = serde_json::to_string(evidence).map_err(io::Error::other)?;
        if encoded.len() > 64 << 10 {
            return invalid("Project rollout evidence exceeds 64 KiB");
        }
        // Hold only the short final CAS under the Project authority lock.
        // Source verification above stays outside both writer transactions.
        // This serializes a ref advance with publication in the runtime DB.
        let mut authority = if matches!(promotion, Promotion::Follow(_)) {
            Some(self.connection()?)
        } else {
            None
        };
        let source_fence = if let (Some(db), Promotion::Follow(witness)) =
            (&mut authority, promotion)
        {
            let fence = db
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(sql_error)?;
            if crate::snapshots::read_ref(&fence, witness.reference)? != Some(witness.snapshot) {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "followed Project ref advanced before rollout",
                ));
            }
            Some(fence)
        } else {
            None
        };
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let current = status(&tx, name)?;
        if current.desired != expected {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Project rollout desired generation changed",
            ));
        }
        if let Promotion::Follow(witness) = promotion {
            crate::project_follow::check_witness(&tx, &current.name, expected, witness)?;
        }
        if let Some(existing) = current
            .desired
            .filter(|_| !matches!(promotion, Promotion::Manual))
        {
            let matched: Option<Option<String>> = tx.query_row(
                "SELECT previous FROM project_generations WHERE id=?1 AND rollout=?2 AND release=?3",
                params![existing.to_string(), current.name, release], |row| row.get(0),
            ).optional().map_err(sql_error)?;
            if let Some(previous) = matched {
                let previous = previous
                    .map(|id| id.parse().map_err(io::Error::other))
                    .transpose()?;
                if let Promotion::Follow(witness) = promotion {
                    crate::project_follow::mark_seen(&tx, &current.name, existing, witness)?;
                }
                tx.commit().map_err(sql_error)?;
                drop(source_fence);
                return Ok(ProjectGeneration {
                    id: existing,
                    release: release.into(),
                    previous,
                });
            }
        }
        let id = Uuid::new_v4();
        tx.execute(
            "INSERT INTO project_generations VALUES(?1,?2,?3,?4,?5)",
            params![
                id.to_string(),
                current.name,
                release,
                encoded,
                expected.map(|id| id.to_string())
            ],
        )
        .map_err(sql_error)?;
        tx.execute(
            "UPDATE project_rollouts SET desired=?1,problem=NULL WHERE name=?2",
            params![id.to_string(), current.name],
        )
        .map_err(sql_error)?;
        if let Promotion::Follow(witness) = promotion {
            crate::project_follow::mark_seen(&tx, &current.name, id, witness)?;
        }
        tx.commit().map_err(sql_error)?;
        drop(source_fence);
        crate::deployment_events::project_committed(&db, &current.name);
        Ok(ProjectGeneration {
            id,
            release: release.into(),
            previous: expected,
        })
    }

    pub fn rollout_serve(&self, name: &str, limit: Option<usize>) -> io::Result<()> {
        let socket = self.bind_static_rollout(name)?;
        self.serve_bound_static_rollout(name, limit, socket, |_| Ok(true))
    }

    pub(crate) fn bind_static_rollout(&self, name: &str) -> io::Result<std::net::TcpListener> {
        let store = self.rollout_store(false)?;
        let initial = status(&store.connection()?, name)?;
        if initial.backend {
            return invalid(
                "backend Project rollout requires its explicit trusted Docker supervisor",
            );
        }
        StaticSite::listen(SocketAddr::from((Ipv4Addr::LOCALHOST, initial.port)))
    }

    pub(crate) fn serve_bound_static_rollout(
        &self,
        name: &str,
        limit: Option<usize>,
        socket: std::net::TcpListener,
        ready: impl Fn(&std::net::TcpListener) -> io::Result<bool>,
    ) -> io::Result<()> {
        let store = self.rollout_store(false)?;
        let c = store.connection()?;
        let initial = status(&c, name)?;
        if initial.backend
            || socket.local_addr()? != SocketAddr::from((Ipv4Addr::LOCALHOST, initial.port))
        {
            return invalid("static Project rollout identity changed before serving");
        }
        if limit == Some(0) {
            return Ok(());
        }
        let wake = crate::deployment_events::Wake::register_project(&store, &initial.name)?;
        let live = initial.serving.and_then(|id| {
            let (release, evidence) = generation(&c, &initial.name, id).ok()?;
            load(
                &store,
                self.info().id,
                &release,
                &evidence,
                initial.spool_budget,
            )
            .ok()
            .map(|site| (id, Arc::new(site)))
        });
        let mut tried: Option<(Option<Uuid>, bool)> = None;
        let mut follow_error = None;
        crate::deployment::serve_supervised(wake, c, socket, limit, live, ready, |db, live| {
            self.background_refresh_project_follow(&store, &initial.name, &mut follow_error);
            let current = status(db, &initial.name)?;
            let desired = current.desired;
            if tried.is_some_and(|(generation, failed)| {
                generation == desired && (!failed || current.problem.is_some())
            }) {
                return Ok(());
            }
            let next = desired
                .map(|id| {
                    let (release, evidence) = generation(db, &initial.name, id)?;
                    load(
                        &store,
                        self.info().id,
                        &release,
                        &evidence,
                        initial.spool_budget,
                    )
                    .map(|site| (id, Arc::new(site)))
                })
                .transpose();
            let mut serving = live
                .write()
                .map_err(|_| io::Error::other("serving state poisoned"))?;
            let (observed, problem) = match &next {
                Ok(next) => (next.as_ref().map(|(id, _)| id.to_string()), None),
                Err(error) => (
                    serving.as_ref().map(|(id, _)| id.to_string()),
                    Some(error.to_string()),
                ),
            };
            let changed = db
                .execute(
                    "UPDATE project_rollouts SET serving=?1,problem=?2
                 WHERE name=?3 AND desired IS ?4 AND problem IS ?5",
                    params![
                        observed,
                        problem,
                        initial.name,
                        desired.map(|id| id.to_string()),
                        current.problem
                    ],
                )
                .map_err(sql_error)?;
            if changed == 1 {
                let failed = next.is_err();
                if let Ok(next) = next {
                    *serving = next;
                }
                tried = Some((desired, failed));
            }
            Ok(())
        })
    }

    #[cfg(all(feature = "backend", unix))]
    pub(crate) fn runtime_rollout(
        &self,
        name: &str,
    ) -> io::Result<(RunStore, ProjectRolloutStatus, Uuid)> {
        let store = self.rollout_store(false)?;
        let c = store.connection()?;
        let status = status(&c, name)?;
        let owner = runtime_owner(&c, name)?.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "Project rollout is not in backend mode",
            )
        })?;
        Ok((store, status, owner))
    }

    #[cfg(all(feature = "backend", unix))]
    pub(crate) fn runtime_rollout_evidence(
        &self,
        store: &RunStore,
        name: &str,
        candidate: Uuid,
    ) -> io::Result<ReleaseEvidence> {
        let (release, evidence) = generation(&store.connection()?, name, candidate)?;
        validate_backend_shape(self.info().id, &release, &evidence)?;
        backend_artifact_inventory(store, &evidence)?;
        Ok(evidence)
    }

    #[cfg(all(feature = "backend", unix))]
    pub(crate) fn observe_runtime_rollout(
        &self,
        store: &RunStore,
        name: &str,
        desired: Option<Uuid>,
        serving: Option<Uuid>,
        problem: Option<&str>,
        previous_problem: Option<&str>,
    ) -> io::Result<bool> {
        Ok(store
            .connection()?
            .execute(
                "UPDATE project_rollouts SET serving=?1,problem=?2 WHERE name=?3 AND desired IS ?4 AND problem IS ?5",
                params![
                    serving.map(|id| id.to_string()),
                    problem,
                    name,
                    desired.map(|id| id.to_string()),
                    previous_problem
                ],
            )
            .map_err(sql_error)?
            == 1)
    }
}

#[cfg(feature = "backend")]
fn validate_backend_shape(project: Uuid, id: &str, evidence: &ReleaseEvidence) -> io::Result<()> {
    if evidence.schema != 1 || evidence.project != project || evidence.identity()? != id {
        return invalid("Project rollout evidence identity mismatch");
    }
    if evidence.migration != Migration::None || !(1..=4).contains(&evidence.services.len()) {
        return invalid("backend Project rollout requires 1–4 services and no migration");
    }
    if evidence
        .services
        .iter()
        .all(|service| service.backend.is_none())
    {
        return invalid("backend Project rollout requires at least one backend service");
    }
    let mut ready = std::collections::BTreeSet::new();
    for service in &evidence.services {
        if !valid_name(&service.name)
            || service.requires.iter().any(|name| !ready.contains(name))
            || !ready.insert(service.name.clone())
        {
            return invalid("backend Project rollout service order is invalid");
        }
        if let Some(spec) = &service.backend {
            spec.check()?;
        }
        service
            .artifact
            .parse::<ObjectId>()
            .map_err(io::Error::other)?;
    }
    Ok(())
}

#[cfg(feature = "backend")]
fn validate_backends(
    store: &RunStore,
    project: Uuid,
    id: &str,
    evidence: &ReleaseEvidence,
) -> io::Result<()> {
    validate_backend_shape(project, id, evidence)?;
    for artifact in backend_artifact_inventory(store, evidence)?.into_keys() {
        store.verify_artifact(artifact)?;
    }
    Ok(())
}

#[cfg(all(feature = "backend", unix))]
pub(crate) fn check_mixed_preflight_inventory(
    store: &RunStore,
    evidence: &ReleaseEvidence,
) -> io::Result<()> {
    backend_artifact_inventory(store, evidence).map(|_| ())
}

#[cfg(feature = "backend")]
fn backend_artifact_inventory(
    store: &RunStore,
    evidence: &ReleaseEvidence,
) -> io::Result<std::collections::BTreeMap<ObjectId, u64>> {
    const MAX_TOTAL: u64 = 256 << 20;
    const MAX_STATIC_FILE: u64 = 4 << 20;
    use std::collections::{BTreeMap, btree_map::Entry};
    let mut unique = BTreeMap::new();
    let mut remaining = MAX_TOTAL;
    let mut static_remaining = crate::preview::MAX_SITE;
    for service in &evidence.services {
        let artifact = service
            .artifact
            .parse::<ObjectId>()
            .map_err(io::Error::other)?;
        let (bytes, index, largest) = match unique.entry(artifact) {
            Entry::Occupied(existing) => *existing.get(),
            Entry::Vacant(new) => {
                let manifest = store.artifact(artifact)?;
                *new.insert((
                    manifest.entries.iter().map(|row| row.bytes).sum(),
                    manifest.entries.iter().any(|row| row.path == "index.html"),
                    manifest
                        .entries
                        .iter()
                        .map(|row| row.bytes)
                        .max()
                        .unwrap_or(0),
                ))
            }
        };
        if service.backend.is_none() {
            if !index {
                return invalid("static rollout service has no index.html");
            }
            if largest > MAX_STATIC_FILE {
                return invalid("a static route file exceeds the 4 MiB proxy response budget");
            }
            static_remaining = static_remaining.checked_sub(bytes).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "combined static rollout exceeds the memory budget",
                )
            })?;
        }
        remaining = remaining.checked_sub(bytes).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "backend Project rollout exceeds its combined artifact budget",
            )
        })?;
    }
    Ok(unique
        .into_iter()
        .map(|(id, (bytes, _, _))| (id, bytes))
        .collect())
}

fn runtime_owner(c: &Connection, name: &str) -> io::Result<Option<Uuid>> {
    let present: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='project_runtime_rollouts' AND type='table')", [],
        |r| r.get(0),
    ).map_err(sql_error)?;
    if !present {
        return Ok(None);
    }
    c.query_row(
        "SELECT owner FROM project_runtime_rollouts WHERE name=?1",
        [name],
        |r| r.get::<_, String>(0),
    )
    .optional()
    .map_err(sql_error)?
    .map(|id| id.parse().map_err(io::Error::other))
    .transpose()
}

fn spool_budget(c: &Connection, name: &str) -> io::Result<Option<u64>> {
    let present: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='project_spooled_rollouts' AND type='table')",
        [],
        |r| r.get(0)
    ).map_err(sql_error)?;
    if !present {
        return Ok(None);
    }
    let budget = c
        .query_row(
            "SELECT byte_budget FROM project_spooled_rollouts WHERE name=?1",
            [name],
            |r| r.get::<_, i64>(0),
        )
        .optional()
        .map_err(sql_error)?;
    budget
        .map(|bytes| {
            u64::try_from(bytes)
                .ok()
                .filter(|&value| value > 0)
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "invalid persisted static spool budget",
                    )
                })
        })
        .transpose()
}

enum RolloutSite {
    Inline(StaticSite),
    Spooled(std::sync::Mutex<SpooledStaticSite>),
}

impl crate::deployment::StaticResponse for RolloutSite {
    fn serve_request(&self, stream: &mut std::net::TcpStream) -> io::Result<()> {
        match self {
            Self::Inline(site) => site.respond(stream),
            Self::Spooled(site) => site
                .lock()
                .map_err(|_| io::Error::other("static spool poisoned"))?
                .respond(stream),
        }
    }
}

fn load(
    store: &RunStore,
    project: Uuid,
    id: &str,
    evidence: &ReleaseEvidence,
    byte_budget: Option<u64>,
) -> io::Result<RolloutSite> {
    let routes = static_routes(project, id, evidence)?;
    if let Some(bytes) = byte_budget {
        SpooledStaticSite::compose_rollout(store, routes, bytes)
            .map(std::sync::Mutex::new)
            .map(RolloutSite::Spooled)
    } else {
        StaticSite::compose(store, id.parse().map_err(io::Error::other)?, routes)
            .map(RolloutSite::Inline)
    }
}

fn static_routes(
    project: Uuid,
    id: &str,
    evidence: &ReleaseEvidence,
) -> io::Result<Vec<(String, ObjectId)>> {
    if evidence.schema != 1 || evidence.project != project || evidence.identity()? != id {
        return invalid("Project rollout evidence identity mismatch");
    }
    if evidence.migration != Migration::None {
        return invalid("automatic static rollout does not handle manual migrations");
    }
    if !(1..=64).contains(&evidence.services.len()) {
        return invalid("invalid Project rollout service count");
    }
    #[cfg(feature = "backend")]
    if evidence
        .services
        .iter()
        .any(|service| service.backend.is_some())
    {
        return invalid("a static Project rollout cannot activate a backend service");
    }
    evidence
        .services
        .iter()
        .map(|row| {
            Ok((
                row.name.clone(),
                row.artifact.parse().map_err(io::Error::other)?,
            ))
        })
        .collect()
}

pub(crate) fn generation(
    c: &Connection,
    name: &str,
    id: Uuid,
) -> io::Result<(String, ReleaseEvidence)> {
    let (release, evidence): (String, String) = c.query_row(
        "SELECT release,evidence FROM project_generations WHERE rollout=?1 COLLATE NOCASE AND id=?2",
        params![name,id.to_string()],
        |r| Ok((r.get(0)?,r.get(1)?)),
    ).optional().map_err(sql_error)?.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "generation is not part of this Project rollout"))?;
    if evidence.len() > 64 << 10 {
        return invalid("Project rollout evidence exceeds 64 KiB");
    }
    Ok((
        release,
        serde_json::from_str(&evidence).map_err(io::Error::other)?,
    ))
}

pub(crate) fn status(c: &Connection, name: &str) -> io::Result<ProjectRolloutStatus> {
    let (name, port, desired, serving, problem): (
        String,
        u16,
        Option<String>,
        Option<String>,
        Option<String>,
    ) = c
        .query_row(
            "SELECT name,port,desired,serving,problem FROM project_rollouts WHERE name=?1",
            [name],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()
        .map_err(sql_error)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Project rollout does not exist"))?;
    let uuid = |value: Option<String>| {
        value
            .map(|s| s.parse::<Uuid>().map_err(io::Error::other))
            .transpose()
    };
    Ok(ProjectRolloutStatus {
        backend: runtime_owner(c, &name)?.is_some(),
        spool_budget: spool_budget(c, &name)?,
        name,
        port,
        desired: uuid(desired)?,
        serving: uuid(serving)?,
        problem,
    })
}

fn invalid<T>(message: &str) -> io::Result<T> {
    Err(io::Error::new(io::ErrorKind::InvalidInput, message))
}

#[cfg(all(test, feature = "backend", unix))]
mod backend_observation_tests {
    use super::*;

    #[test]
    fn mixed_runtime_requires_a_backend_and_preserves_exact_dependency_order() {
        let project = Uuid::new_v4();
        let id = "1".repeat(64);
        let image = format!("busybox@sha256:{}", "a".repeat(64));
        let backend = crate::backend_config::BackendSpec::parse(&format!(
            "schema=1\nimage='{image}'\ncontainer_port=8080\nhealth='/'\nargv=['true']\n"
        ))
        .unwrap();
        let service =
            |name: &str, requires: Vec<String>, backend| crate::project_release::ReleaseService {
                name: name.into(),
                task: name.into(),
                attempt: 1,
                artifact: id.clone(),
                requires,
                backend,
            };
        let mut plan = ReleaseEvidence {
            schema: 1,
            project,
            snapshot: id.clone(),
            content: id.clone(),
            run: Uuid::new_v4(),
            pipeline: id.clone(),
            config: id.clone(),
            native_programs: None,
            migration: Migration::None,
            services: vec![
                service("api", vec![], Some(backend)),
                service("web", vec!["api".into()], None),
            ],
        };
        validate_backend_shape(project, &plan.identity().unwrap(), &plan).unwrap();
        plan.services.swap(0, 1);
        assert!(validate_backend_shape(project, &plan.identity().unwrap(), &plan).is_err());
        plan.services.swap(0, 1);
        plan.services[0].backend = None;
        assert!(validate_backend_shape(project, &plan.identity().unwrap(), &plan).is_err());
    }

    #[test]
    fn stale_backend_observation_cannot_replace_a_newer_problem_for_the_same_desired() {
        let root = tempfile::tempdir().unwrap();
        let project = Project::initialize(root.path(), "observer").unwrap();
        project.rollout_init_backend("demo", 29003).unwrap();
        let store = project.rollout_store(false).unwrap();
        assert!(
            project
                .observe_runtime_rollout(&store, "demo", None, None, Some("earlier failure"), None)
                .unwrap()
        );
        assert!(
            project
                .observe_runtime_rollout(
                    &store,
                    "demo",
                    None,
                    None,
                    Some("later diagnostic"),
                    Some("earlier failure")
                )
                .unwrap()
        );
        assert!(
            !project
                .observe_runtime_rollout(&store, "demo", None, None, None, Some("earlier failure"))
                .unwrap()
        );
        assert_eq!(
            project.rollout_status("demo").unwrap().problem.as_deref(),
            Some("later diagnostic")
        );
    }
}
