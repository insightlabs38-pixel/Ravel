//! Persistent desired static generations and a same-binary loopback supervisor.
pub use crate::deployment_events::SupervisorPresence;
use crate::{
    object::ObjectId,
    preview::{SpooledStaticSite, StaticSite},
    repository::sql_error,
    run_store::{RunStore, SPOOLED_RUNTIME_SCHEMA},
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use std::{
    io::{self, Write},
    net::SocketAddr,
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize)]
pub struct Deployment {
    pub name: String,
    pub port: u16,
    pub desired: Option<Uuid>,
    pub serving: Option<Uuid>,
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spool_budget: Option<u64>,
}
#[derive(Clone, Debug, Serialize)]
pub struct Generation {
    pub id: Uuid,
    pub artifact: String,
    pub previous: Option<Uuid>,
    pub run: Uuid,
    pub task: String,
}
impl RunStore {
    pub fn create_deployment(&self, name: &str, port: u16) -> io::Result<Deployment> {
        self.create_deployment_with_budget(name, port, None)
    }

    /// Reserve a verified temporary spool budget per static generation.
    /// Ordinary deployments keep the existing in-memory profile.
    pub fn create_deployment_spooled(
        &self,
        name: &str,
        port: u16,
        byte_budget: u64,
    ) -> io::Result<Deployment> {
        let byte_budget = i64::try_from(byte_budget)
            .ok()
            .filter(|&n| n > 0)
            .ok_or_else(|| {
                invalid("deployment spool budget must be a positive SQLite byte count")
            })?;
        self.create_deployment_with_budget(name, port, Some(byte_budget))
    }

    fn create_deployment_with_budget(
        &self,
        name: &str,
        port: u16,
        spool_budget: Option<i64>,
    ) -> io::Result<Deployment> {
        if !crate::project_manifest::valid_name(name) || port == 0 {
            return Err(invalid(
                "deployment needs a valid name and fixed loopback port",
            ));
        }
        let mut c = self.connection()?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        ensure(&tx)?;
        if tx
            .execute(
                "INSERT INTO deployments(name,port) VALUES(?1,?2) ON CONFLICT DO NOTHING",
                params![name, port],
            )
            .map_err(sql_error)?
            != 1
        {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "deployment name or port already exists",
            ));
        }
        if let Some(bytes) = spool_budget {
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS static_spooled_deployments(
                    name TEXT PRIMARY KEY COLLATE NOCASE REFERENCES deployments(name),
                    byte_budget INTEGER NOT NULL CHECK(byte_budget>0)
                 ) WITHOUT ROWID, STRICT;
                 CREATE TABLE IF NOT EXISTS static_spool_admissions(
                    generation TEXT PRIMARY KEY REFERENCES static_generations(id) DEFERRABLE INITIALLY DEFERRED,
                    deployment TEXT NOT NULL COLLATE NOCASE REFERENCES static_spooled_deployments(name),
                    artifact BLOB NOT NULL CHECK(length(artifact)=32),
                    byte_budget INTEGER NOT NULL CHECK(byte_budget>0)
                 ) WITHOUT ROWID, STRICT;
                 CREATE TRIGGER IF NOT EXISTS require_static_spool_admission
                    BEFORE INSERT ON static_generations
                    WHEN EXISTS(SELECT 1 FROM static_spooled_deployments d WHERE d.name=NEW.deployment)
                    AND NOT EXISTS(
                        SELECT 1 FROM static_spool_admissions a
                        JOIN static_spooled_deployments d ON d.name=a.deployment
                        WHERE a.generation=NEW.id AND a.deployment=NEW.deployment
                        AND a.artifact=NEW.artifact AND a.byte_budget=d.byte_budget
                    )
                    BEGIN
                        SELECT RAISE(ABORT,'spooled deployment requires generation admission');
                    END;",
            )
            .map_err(sql_error)?;
            tx.execute(
                "INSERT INTO static_spooled_deployments VALUES(?1,?2)",
                params![name, bytes],
            )
            .map_err(sql_error)?;
            // An old reader must not silently fall back to its memory profile
            // or promote using the wrong admission policy.
            tx.pragma_update(None, "user_version", SPOOLED_RUNTIME_SCHEMA)
                .map_err(sql_error)?;
        }
        tx.commit().map_err(sql_error)?;
        read(&c, name)
    }
    pub fn deployment(&self, name: &str) -> io::Result<Deployment> {
        read(&self.connection()?, name)
    }
    pub fn deployment_supervisor(&self, name: &str) -> SupervisorPresence {
        crate::deployment_events::deployment_presence(self, name)
    }

    pub fn promote(
        &self,
        name: &str,
        expected: Option<Uuid>,
        run: Uuid,
        task: &str,
    ) -> io::Result<Generation> {
        let evidence = self.receipt(run)?;
        if evidence.state != "succeeded" || !evidence.full_coverage {
            return Err(invalid(
                "only a successful full Run can provide deployment provenance",
            ));
        }
        let artifact = self
            .run_artifacts(run)?
            .into_iter()
            .find_map(|(which, value)| (which == task).then_some(value))
            .ok_or_else(|| missing("Run task has no verified artifact"))?;
        self.activate(
            name,
            expected,
            artifact.id.parse().map_err(io::Error::other)?,
            run,
            task,
            false,
        )
    }
    pub fn rollback(&self, name: &str, expected: Uuid, target: Uuid) -> io::Result<Generation> {
        let store = self.connection()?;
        let old = generation(&store, name, target)?;
        self.activate(
            name,
            Some(expected),
            old.artifact.parse().map_err(io::Error::other)?,
            old.run,
            &old.task,
            true,
        )
    }
    fn activate(
        &self,
        name: &str,
        expected: Option<Uuid>,
        artifact: ObjectId,
        run: Uuid,
        task: &str,
        disarm_follow: bool,
    ) -> io::Result<Generation> {
        let mut c = self.connection()?;
        let admitted = read(&c, name)?;
        if admitted.desired != expected {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "deployment desired generation changed",
            ));
        }
        if let Some(bytes) = admitted.spool_budget {
            SpooledStaticSite::preflight_deployment(self, artifact, bytes)?;
        } else {
            DeploymentSite::load(self, artifact, None)?;
        }
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let current = read(&tx, name)?;
        if current.desired != expected || current.spool_budget != admitted.spool_budget {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "deployment desired generation changed",
            ));
        }
        if disarm_follow {
            // A manual rollback and removal of its automatic rule must
            // become visible together, including to older supervisors.
            crate::deployment_follow::remove_follow(&tx, &current.name)?;
        }
        let id = Uuid::new_v4();
        stage_spool_admission(&tx, &current, id, artifact)?;
        tx.execute(
            "INSERT INTO static_generations VALUES(?1,?2,?3,?4,?5,?6)",
            params![
                id.to_string(),
                current.name,
                &artifact.0[..],
                expected.map(|v| v.to_string()),
                run.to_string(),
                task
            ],
        )
        .map_err(sql_error)?;
        tx.execute(
            "UPDATE deployments SET desired=?1 WHERE name=?2",
            params![id.to_string(), name],
        )
        .map_err(sql_error)?;
        tx.commit().map_err(sql_error)?;
        crate::deployment_events::desired_committed(&c, &current.name);
        Ok(Generation {
            id,
            artifact: artifact.to_string(),
            previous: expected,
            run,
            task: task.into(),
        })
    }
    pub fn supervise(
        &self,
        name: &str,
        listener: std::net::TcpListener,
        requests: Option<usize>,
    ) -> io::Result<()> {
        let c = self.connection()?;
        let startup = read(&c, name)?;
        let address = listener.local_addr()?;
        if !address.ip().is_loopback() || address.port() != startup.port {
            return Err(invalid(
                "deployment listener does not match configured loopback port",
            ));
        }
        if requests == Some(0) {
            return Ok(());
        }
        listener.set_nonblocking(false)?;
        let wake = crate::deployment_events::Wake::register(self, &startup.name)?;
        let initial = startup.serving.and_then(|id| {
            load_generation(self, &c, &startup, id)
                .ok()
                .map(|site| (id, Arc::new(site)))
        });
        let mut observed = None;
        serve_supervised(
            wake,
            c,
            listener,
            requests,
            initial,
            |_| Ok(true),
            |db, live| self.reconcile_site(db, &startup.name, live, &mut observed),
        )
    }

    fn reconcile_site(
        &self,
        c: &mut Connection,
        name: &str,
        live: &Serving<DeploymentSite>,
        observed: &mut Option<Option<Uuid>>,
    ) -> io::Result<()> {
        let (state, preloaded) = self
            .refresh_deployment_with_site(c, name, true)
            .or_else(|_| read(c, name).map(|desired| (desired, None)))?;
        if *observed == Some(state.desired) {
            return Ok(());
        }
        let next = match (state.desired, preloaded) {
            (Some(id), Some(site)) => Ok(Some((id, Arc::new(site)))),
            (Some(id), None) => {
                load_generation(self, c, &state, id).map(|site| Some((id, Arc::new(site))))
            }
            (None, _) => Ok(None),
        };
        let mut serving = live
            .write()
            .map_err(|_| io::Error::other("serving state poisoned"))?;
        let (id, problem) = match &next {
            Ok(next) => (next.as_ref().map(|pair| pair.0), None),
            Err(error) => (serving.as_ref().map(|pair| pair.0), Some(error.to_string())),
        };
        // A concurrent promotion/rollback cannot be overwritten by an
        // older verification. Requests cannot observe between this CAS and
        // the in-memory switch. Already accepted streams keep their Arc.
        if c.execute(
            "UPDATE deployments SET serving=?1,error=?2 WHERE name=?3 AND desired IS ?4",
            params![
                id.map(|v| v.to_string()),
                problem,
                name,
                state.desired.map(|v| v.to_string())
            ],
        )
        .map_err(sql_error)?
            == 1
        {
            if let Ok(next) = next {
                *serving = next;
            }
            *observed = Some(state.desired);
        }
        Ok(())
    }

    pub fn bind_deployment(&self, name: &str) -> io::Result<std::net::TcpListener> {
        StaticSite::listen(SocketAddr::from((
            [127, 0, 0, 1],
            self.deployment(name)?.port,
        )))
    }
}
pub(crate) trait StaticResponse: Send + Sync {
    fn serve_request(&self, stream: &mut std::net::TcpStream) -> io::Result<()>;
}

impl StaticResponse for StaticSite {
    fn serve_request(&self, stream: &mut std::net::TcpStream) -> io::Result<()> {
        self.respond(stream)
    }
}

pub(crate) type Serving<S = StaticSite> = RwLock<Option<(Uuid, Arc<S>)>>;

/// Run the same blocking loopback listener and independent reconciler for
/// both standalone static deployments and coherent Project rollouts.
pub(crate) fn serve_supervised<S: StaticResponse>(
    mut wake: crate::deployment_events::Wake<'_>,
    mut c: Connection,
    listener: std::net::TcpListener,
    requests: Option<usize>,
    initial: Option<(Uuid, Arc<S>)>,
    ready: impl Fn(&std::net::TcpListener) -> io::Result<bool>,
    mut reconcile: impl FnMut(&mut Connection, &Serving<S>) -> io::Result<()> + Send,
) -> io::Result<()> {
    let stop = wake.stop_notifier()?;
    let stopped = AtomicBool::new(false);
    let live = RwLock::new(initial);
    // Establish initial serving before accepting requests. Capture the epoch
    // before reloading so concurrent publications always get a later pass.
    let first_epoch = wake.epoch(&c)?;
    reconcile(&mut c, &live)?;
    thread::scope(|scope| {
        let worker = scope.spawn(|| {
            let mut seen = Some(first_epoch);
            while !stopped.load(Ordering::Acquire) {
                if wake.wait(&c, seen).is_err() {
                    thread::sleep(Duration::from_millis(100));
                }
                if stopped.load(Ordering::Acquire) {
                    break;
                }
                seen = wake.epoch(&c).ok();
                if reconcile(&mut c, &live).is_err() {
                    // Preserve the last healthy site on a transient database
                    // failure; a wake or the external-change fallback retries.
                    seen = None;
                }
            }
        });
        let result = serve(listener, requests, &live, ready);
        stopped.store(true, Ordering::Release);
        stop();
        worker
            .join()
            .map_err(|_| io::Error::other("deployment reconciler panicked"))?;
        result
    })
}

fn serve<S: StaticResponse>(
    listener: std::net::TcpListener,
    requests: Option<usize>,
    live: &Serving<S>,
    ready: impl Fn(&std::net::TcpListener) -> io::Result<bool>,
) -> io::Result<()> {
    let mut count = 0;
    while requests.is_none_or(|limit| count < limit) && ready(&listener)? {
        match listener.accept() {
            Ok((mut connection, _)) => {
                let site = live
                    .read()
                    .map_err(|_| io::Error::other("serving state poisoned"))?
                    .as_ref()
                    .map(|(_, site)| Arc::clone(site));
                if let Some(site) = site {
                    let _ = site.serve_request(&mut connection);
                } else {
                    let _ = connection.set_write_timeout(Some(Duration::from_secs(1)));
                    let _ = connection.write_all(b"HTTP/1.1 503 Service Unavailable\r\nConnection: close\r\nContent-Length: 0\r\n\r\n");
                }
                count += 1;
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => (),
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

pub(crate) enum DeploymentSite {
    Memory(StaticSite),
    Spool(Mutex<SpooledStaticSite>),
}

impl DeploymentSite {
    pub(crate) fn load(
        store: &RunStore,
        artifact: ObjectId,
        budget: Option<u64>,
    ) -> io::Result<Self> {
        if let Some(bytes) = budget {
            let site = SpooledStaticSite::load(store, artifact, bytes)?;
            if !site.has_index() {
                return Err(invalid("deployment artifact must include index.html"));
            }
            Ok(Self::Spool(Mutex::new(site)))
        } else {
            let site = StaticSite::load(store, artifact)?;
            if !site.has_index() {
                return Err(invalid("deployment artifact must include index.html"));
            }
            Ok(Self::Memory(site))
        }
    }
}

impl StaticResponse for DeploymentSite {
    fn serve_request(&self, stream: &mut std::net::TcpStream) -> io::Result<()> {
        match self {
            Self::Memory(site) => site.respond(stream),
            Self::Spool(site) => site
                .lock()
                .map_err(|_| io::Error::other("deployment spool lock poisoned"))?
                .respond(stream),
        }
    }
}

pub(crate) fn stage_spool_admission(
    tx: &rusqlite::Transaction<'_>,
    deployment: &Deployment,
    generation: Uuid,
    artifact: ObjectId,
) -> io::Result<()> {
    if let Some(bytes) = deployment.spool_budget {
        tx.execute(
            "INSERT INTO static_spool_admissions VALUES(?1,?2,?3,?4)",
            params![
                generation.to_string(),
                deployment.name,
                &artifact.0[..],
                bytes
            ],
        )
        .map_err(sql_error)?;
    }
    Ok(())
}

fn load_generation(
    store: &RunStore,
    c: &Connection,
    deployment: &Deployment,
    id: Uuid,
) -> io::Result<DeploymentSite> {
    let g = generation(c, &deployment.name, id)?;
    let artifact: ObjectId = g.artifact.parse().map_err(io::Error::other)?;
    if let Some(bytes) = deployment.spool_budget {
        let admitted: bool = c
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM static_spool_admissions
              WHERE generation=?1 AND deployment=?2 AND artifact=?3 AND byte_budget=?4)",
                params![id.to_string(), deployment.name, &artifact.0[..], bytes],
                |row| row.get(0),
            )
            .map_err(sql_error)?;
        if !admitted {
            return Err(invalid(
                "deployment generation lacks its exact spool admission",
            ));
        }
    }
    DeploymentSite::load(store, artifact, deployment.spool_budget)
}

fn ensure(c: &Connection) -> io::Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS deployments(name TEXT PRIMARY KEY COLLATE NOCASE,port INTEGER NOT NULL UNIQUE,
         desired TEXT REFERENCES static_generations(id), serving TEXT REFERENCES static_generations(id), error TEXT) WITHOUT ROWID, STRICT;
         CREATE TABLE IF NOT EXISTS static_generations(id TEXT PRIMARY KEY, deployment TEXT NOT NULL REFERENCES deployments(name),
         artifact BLOB NOT NULL CHECK(length(artifact)=32), previous TEXT REFERENCES static_generations(id),
         run TEXT NOT NULL REFERENCES runs(id), task TEXT NOT NULL) WITHOUT ROWID, STRICT;"
    ).map_err(sql_error)
}
pub(crate) fn read(c: &Connection, name: &str) -> io::Result<Deployment> {
    let exists: bool = c
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='deployments')",
            [],
            |r| r.get(0),
        )
        .map_err(sql_error)?;
    if !exists {
        return Err(missing("deployment does not exist"));
    }
    let row = c
        .query_row(
            "SELECT name,port,desired,serving,error FROM deployments WHERE name=?1",
            [name],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get(4)?,
                ))
            },
        )
        .optional()
        .map_err(sql_error)?;
    let (name, port, desired, serving, error) =
        row.ok_or_else(|| missing("deployment does not exist"))?;
    let spooled: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='static_spooled_deployments' AND type='table')",
        [], |row| row.get(0),
    ).map_err(sql_error)?;
    let spool_budget = if spooled {
        c.query_row(
            "SELECT byte_budget FROM static_spooled_deployments WHERE name=?1",
            [&name],
            |row| row.get::<_, u64>(0),
        )
        .optional()
        .map_err(sql_error)?
    } else {
        None
    };
    if spool_budget.is_some() && crate::run_store::version(c)? < SPOOLED_RUNTIME_SCHEMA {
        return Err(invalid(
            "deployment spool policy lacks its compatible Runtime fence",
        ));
    }
    Ok(Deployment {
        name,
        port,
        desired: uuid(desired)?,
        serving: uuid(serving)?,
        error,
        spool_budget,
    })
}
pub(crate) fn generation(c: &Connection, name: &str, id: Uuid) -> io::Result<Generation> {
    let row=c.query_row("SELECT artifact,previous,run,task FROM static_generations WHERE deployment=?1 COLLATE NOCASE AND id=?2",
        params![name,id.to_string()],|r|Ok((r.get::<_,Vec<u8>>(0)?,r.get::<_,Option<String>>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?)))
        .optional().map_err(sql_error)?;
    let (artifact, previous, run, task) =
        row.ok_or_else(|| missing("generation does not belong to this deployment"))?;
    Ok(Generation {
        id,
        artifact: ObjectId(
            artifact
                .try_into()
                .map_err(|_| invalid("invalid deployed artifact id"))?,
        )
        .to_string(),
        previous: uuid(previous)?,
        run: run.parse().map_err(io::Error::other)?,
        task,
    })
}
fn uuid(raw: Option<String>) -> io::Result<Option<Uuid>> {
    raw.map(|v| v.parse().map_err(io::Error::other)).transpose()
}
fn missing(s: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, s)
}
fn invalid(s: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, s)
}
