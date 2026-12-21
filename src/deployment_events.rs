//! Transactional deployment wake epochs; datagrams are latency hints only.
use crate::{deployment_follow, repository::sql_error, run_store::RunStore};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::{
    io,
    net::{Ipv4Addr, UdpSocket},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

mod presence;
pub use presence::SupervisorPresence;

pub(crate) fn deployment_presence(store: &RunStore, name: &str) -> SupervisorPresence {
    presence::observe(store.root(), Kind::Standalone.scope(), name)
}

pub(crate) fn project_presence(store: &RunStore, name: &str) -> SupervisorPresence {
    presence::observe(store.root(), Kind::Project.scope(), name)
}

const RECONCILE: Duration = Duration::from_secs(10);
const LEASE_SECONDS: u64 = 120;

pub(crate) struct Wake<'a> {
    kind: Kind,
    store: &'a RunStore,
    name: &'a str,
    token: Uuid,
    socket: UdpSocket,
    renewed: Instant,
    presence: presence::Registration,
}

#[derive(Clone, Copy)]
enum Kind {
    Standalone,
    Project,
    #[cfg(feature = "backend")]
    StandaloneBackend,
}

impl Kind {
    fn scope(self) -> &'static str {
        match self {
            Self::Standalone => "deployment",
            Self::Project => "project",
            #[cfg(feature = "backend")]
            Self::StandaloneBackend => "backend",
        }
    }

    fn names(self) -> (&'static str, &'static str) {
        match self {
            Self::Standalone => ("deployment_listeners", "deployment_epochs"),
            Self::Project => ("project_rollout_listeners", "project_rollout_epochs"),
            #[cfg(feature = "backend")]
            Self::StandaloneBackend => ("backend_service_listeners", "backend_service_epochs"),
        }
    }
}

impl<'a> Wake<'a> {
    pub(crate) fn register(store: &'a RunStore, name: &'a str) -> io::Result<Self> {
        Self::register_kind(store, name, Kind::Standalone)
    }

    pub(crate) fn register_project(store: &'a RunStore, name: &'a str) -> io::Result<Self> {
        Self::register_kind(store, name, Kind::Project)
    }

    #[cfg(all(feature = "backend", unix))]
    pub(crate) fn register_backend(store: &'a RunStore, name: &'a str) -> io::Result<Self> {
        Self::register_kind(store, name, Kind::StandaloneBackend)
    }

    fn register_kind(store: &'a RunStore, name: &'a str, kind: Kind) -> io::Result<Self> {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
        let participant = Self {
            kind,
            store,
            name,
            token: Uuid::new_v4(),
            socket,
            renewed: Instant::now(),
            presence: presence::Registration::new(store.root(), kind.scope(), name),
        };
        let mut db = store.connection()?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let (listeners, _) = kind.names();
        if !has_table(&tx, listeners)? {
            match kind {
                Kind::Standalone => ensure_standalone(&tx)?,
                Kind::Project => ensure_project(&tx)?,
                #[cfg(feature = "backend")]
                Kind::StandaloneBackend => ensure_backend(&tx)?,
            }
        }
        tx.execute(
            &format!("INSERT INTO {listeners}(name,token,port,expires) VALUES(?1,?2,?3,?4)
             ON CONFLICT(name) DO UPDATE SET token=excluded.token,port=excluded.port,expires=excluded.expires"),
            params![name, participant.token.as_bytes().as_slice(), participant.socket.local_addr()?.port(), now()? + LEASE_SECONDS],
        ).map_err(sql_error)?;
        tx.commit().map_err(sql_error)?;
        Ok(participant)
    }

    pub(crate) fn epoch(&self, db: &Connection) -> io::Result<i64> {
        let (_, epochs) = self.kind.names();
        Ok(db
            .query_row(
                &format!("SELECT epoch FROM {epochs} WHERE name=?1"),
                [self.name],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql_error)?
            .unwrap_or(0))
    }

    pub(crate) fn wait(&mut self, db: &Connection, seen: Option<i64>) -> io::Result<()> {
        self.wait_until(db, seen, RECONCILE).map(|_| ())
    }

    /// A false result is a deadline; a true result merely requests a new
    /// authority read. Project backend health may need an earlier deadline.
    pub(crate) fn wait_until(
        &mut self,
        db: &Connection,
        seen: Option<i64>,
        timeout: Duration,
    ) -> io::Result<bool> {
        self.presence
            .reconcile(self.store.root(), self.kind.scope(), self.name);
        if self.renewed.elapsed().as_secs() >= LEASE_SECONDS / 3 {
            let (listeners, _) = self.kind.names();
            db.execute(
                &format!("UPDATE {listeners} SET expires=?3 WHERE name=?1 AND token=?2"),
                params![
                    self.name,
                    self.token.as_bytes().as_slice(),
                    now()? + LEASE_SECONDS
                ],
            )
            .map_err(sql_error)?;
            self.renewed = Instant::now();
        }
        if let Some(seen) = seen {
            // Observe races between reconciliation and sleeping without waiting
            // for fall-back when SQLite already contains a different epoch.
            if self.epoch(db)? != seen {
                return Ok(true);
            }
        }
        self.receive(timeout)
    }

    pub(crate) fn receive(&self, timeout: Duration) -> io::Result<bool> {
        let deadline = Instant::now() + timeout;
        let mut payload = [0; 64];
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(false);
            }
            self.socket.set_read_timeout(Some(left))?;
            match self.socket.recv_from(&mut payload) {
                Ok((length, sender))
                    if sender.ip().is_loopback() && &payload[..length] == self.token.as_bytes() =>
                {
                    return Ok(true);
                }
                Ok(_) => (),
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    return Ok(false);
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => (),
                Err(error) => return Err(error),
            }
        }
    }

    // Clone only the socket and token; the serving thread may stop while
    // the reconciler owns the original registration and its lease.
    pub(crate) fn stop_notifier(&self) -> io::Result<impl FnOnce() + use<>> {
        let socket = self.socket.try_clone()?;
        let token = self.token;
        Ok(move || {
            if let Ok(address) = socket.local_addr() {
                let _ = socket.send_to(token.as_bytes(), address);
            }
        })
    }
}

impl Drop for Wake<'_> {
    fn drop(&mut self) {
        if let Ok(db) = self.store.connection() {
            let (listeners, _) = self.kind.names();
            let _ = db.execute(
                &format!("DELETE FROM {listeners} WHERE name=?1 AND token=?2"),
                params![self.name, self.token.as_bytes().as_slice()],
            );
        }
    }
}

fn ensure_standalone(tx: &Connection) -> io::Result<()> {
    deployment_follow::ensure_follow(tx)?;
    tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS deployment_epochs(
                    name TEXT PRIMARY KEY REFERENCES deployments(name),
                    epoch INTEGER NOT NULL CHECK(epoch>0)
                ) WITHOUT ROWID, STRICT;
                CREATE TABLE IF NOT EXISTS deployment_listeners(
                    name TEXT PRIMARY KEY REFERENCES deployments(name),
                    token BLOB NOT NULL CHECK(length(token)=16),
                    port INTEGER NOT NULL CHECK(port BETWEEN 1 AND 65535),
                    expires INTEGER NOT NULL
                ) WITHOUT ROWID, STRICT;
                CREATE INDEX IF NOT EXISTS deployment_follows_by_pipeline ON deployment_follows(pipeline);
                CREATE TRIGGER IF NOT EXISTS deployment_desired_event
                  AFTER UPDATE OF desired ON deployments WHEN OLD.desired IS NOT NEW.desired BEGIN
                    INSERT INTO deployment_epochs(name,epoch) VALUES(NEW.name,1)
                    ON CONFLICT(name) DO UPDATE SET epoch=epoch+1;
                END;
                CREATE TRIGGER IF NOT EXISTS deployment_success_event
                  AFTER UPDATE OF state ON runs WHEN NEW.state='succeeded' AND OLD.state!='succeeded' BEGIN
                    INSERT INTO deployment_epochs(name,epoch)
                    SELECT name,1 FROM deployment_follows WHERE pipeline=NEW.pipeline
                    ON CONFLICT(name) DO UPDATE SET epoch=epoch+1;
                END;",
            ).map_err(sql_error)?;
    Ok(())
}

fn ensure_project(tx: &Connection) -> io::Result<()> {
    crate::project_follow::ensure_follow_table(tx)?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS project_rollout_epochs(
            name TEXT PRIMARY KEY REFERENCES project_rollouts(name),
            epoch INTEGER NOT NULL CHECK(epoch>0)
        ) WITHOUT ROWID, STRICT;
        CREATE TABLE IF NOT EXISTS project_rollout_listeners(
            name TEXT PRIMARY KEY REFERENCES project_rollouts(name),
            token BLOB NOT NULL CHECK(length(token)=16),
            port INTEGER NOT NULL CHECK(port BETWEEN 1 AND 65535),
            expires INTEGER NOT NULL
        ) WITHOUT ROWID, STRICT;
        CREATE INDEX IF NOT EXISTS rollout_follows_pipeline ON project_rollout_follows(pipeline);
        CREATE INDEX IF NOT EXISTS rollout_follows_ref ON project_rollout_follows(reference);
        CREATE TRIGGER IF NOT EXISTS rollout_desired_event
          AFTER UPDATE OF desired ON project_rollouts WHEN OLD.desired IS NOT NEW.desired BEGIN
            INSERT INTO project_rollout_epochs(name,epoch) VALUES(NEW.name,1)
            ON CONFLICT(name) DO UPDATE SET epoch=epoch+1;
        END;
        CREATE TRIGGER IF NOT EXISTS rollout_success_event
          AFTER UPDATE OF state ON runs WHEN NEW.state='succeeded' AND OLD.state!='succeeded' BEGIN
            INSERT INTO project_rollout_epochs(name,epoch)
            SELECT name,1 FROM project_rollout_follows WHERE pipeline=NEW.pipeline
            ON CONFLICT(name) DO UPDATE SET epoch=epoch+1;
        END;",
    )
    .map_err(sql_error)
}

#[cfg(feature = "backend")]
fn ensure_backend(tx: &Connection) -> io::Result<()> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS backend_service_epochs(
            name TEXT PRIMARY KEY REFERENCES backend_services(name),
            epoch INTEGER NOT NULL CHECK(epoch>0)
        ) WITHOUT ROWID, STRICT;
        CREATE TABLE IF NOT EXISTS backend_service_listeners(
            name TEXT PRIMARY KEY REFERENCES backend_services(name),
            token BLOB NOT NULL CHECK(length(token)=16),
            port INTEGER NOT NULL CHECK(port BETWEEN 1 AND 65535),
            expires INTEGER NOT NULL
        ) WITHOUT ROWID, STRICT;
        CREATE TRIGGER IF NOT EXISTS backend_service_desired_event
          AFTER UPDATE OF desired ON backend_services
          WHEN OLD.desired IS NOT NEW.desired OR (OLD.problem IS NOT NULL AND NEW.problem IS NULL) BEGIN
            INSERT INTO backend_service_epochs(name,epoch) VALUES(NEW.name,1)
            ON CONFLICT(name) DO UPDATE SET epoch=epoch+1;
        END;",
    ).map_err(sql_error)
}

#[cfg(feature = "backend")]
pub(crate) fn backend_committed(db: &Connection, name: &str) {
    let _ = notify(
        db,
        Kind::StandaloneBackend,
        "SELECT token,port FROM backend_service_listeners WHERE name=?1 AND expires>?2",
        name,
    );
}

pub(crate) fn project_epoch(c: &Connection, name: &str) -> io::Result<()> {
    if has_table(c, "project_rollout_epochs")? {
        c.execute(
            "INSERT INTO project_rollout_epochs(name,epoch) VALUES(?1,1)
                   ON CONFLICT(name) DO UPDATE SET epoch=epoch+1",
            [name],
        )
        .map_err(sql_error)?;
    }
    Ok(())
}

pub(crate) fn project_committed(db: &Connection, name: &str) {
    let _ = notify(
        db,
        Kind::Project,
        "SELECT token,port FROM project_rollout_listeners WHERE name=?1 AND expires>?2",
        name,
    );
}

pub(crate) fn project_ref_committed(
    project: &crate::project::Project,
    name: &crate::refs::BranchName,
) {
    let Ok(db) = project
        .rollout_store(false)
        .and_then(|store| store.connection())
    else {
        return;
    };
    let _ = notify(
        &db,
        Kind::Project,
        "SELECT project_rollout_listeners.token,port FROM project_rollout_listeners
         JOIN project_rollout_follows USING(name) WHERE reference=?1 AND expires>?2",
        name.as_str(),
    );
}

pub(crate) fn desired_committed(db: &Connection, name: &str) {
    let _ = notify(
        db,
        Kind::Standalone,
        "SELECT token,port FROM deployment_listeners WHERE name=?1 AND expires>?2",
        name,
    );
}

#[cfg(any(unix, all(windows, feature = "windows-host")))]
pub(crate) fn run_committed(db: &Connection, run: Uuid) {
    let run = run.to_string();
    let _ = notify(
        db,
        Kind::Standalone,
        "SELECT token,port FROM deployment_listeners JOIN deployment_follows USING(name)
         WHERE pipeline=(SELECT pipeline FROM runs WHERE id=?1 AND impact IS NULL) AND expires>?2",
        &run,
    );
    let _ = notify(
        db,
        Kind::Project,
        "SELECT project_rollout_listeners.token,port FROM project_rollout_listeners
         JOIN project_rollout_follows USING(name)
         WHERE pipeline=(SELECT pipeline FROM runs WHERE id=?1 AND impact IS NULL) AND expires>?2",
        &run,
    );
}

fn notify(db: &Connection, kind: Kind, sql: &str, key: &str) -> io::Result<()> {
    if !has_table(db, kind.names().0)? {
        return Ok(());
    }
    let mut statement = db.prepare(sql).map_err(sql_error)?;
    let mut rows = statement.query(params![key, now()?]).map_err(sql_error)?;
    let Some(first) = rows.next().map_err(sql_error)? else {
        return Ok(());
    };
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    socket.set_nonblocking(true)?;
    let send = |row: &rusqlite::Row<'_>| -> io::Result<()> {
        let token: Vec<u8> = row.get(0).map_err(sql_error)?;
        let port: u16 = row.get(1).map_err(sql_error)?;
        if token.len() == 16 && port != 0 {
            let _ = socket.send_to(&token, (Ipv4Addr::LOCALHOST, port));
        }
        Ok(())
    };
    send(first)?;
    while let Some(row) = rows.next().map_err(sql_error)? {
        send(row)?;
    }
    Ok(())
}

fn has_table(db: &Connection, name: &str) -> io::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1)",
        [name],
        |row| row.get(0),
    )
    .map_err(sql_error)
}

fn now() -> io::Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preview::StaticSite;
    use std::process::Command;

    #[cfg(all(feature = "backend", unix))]
    #[test]
    fn backend_retry_advances_epoch_without_replacing_generation_or_serving() {
        use crate::{backend_config::BackendSpec, object::ObjectId};

        let root = tempfile::tempdir().unwrap();
        let store = RunStore::open(root.path(), true).unwrap();
        let backend = store.create_backend("web", 8990).unwrap();
        let db = store.connection().unwrap();
        let wake = Wake::register_backend(&store, "web").unwrap();
        let run = Uuid::new_v4();
        let desired = Uuid::new_v4();
        let prior = Uuid::new_v4();
        let id = ObjectId([7; 32]);
        db.execute(
            "INSERT INTO runs(id,history,content,pipeline,config,definition,state)
             VALUES(?1,?2,?2,?2,?2,'{}','succeeded')",
            params![run.to_string(), &id.0[..]],
        )
        .unwrap();
        let spec = BackendSpec::parse(r#"
            schema = 1
            image = 'busybox@sha256:aa0fa572d0630601cc88d8f42cd617c4703cef2448bef4a1dbfdcd7c64c39e8a'
            argv = ['/bin/httpd']
            container_port = 8080
            health = '/'
        "#).unwrap();
        db.execute(
            "INSERT INTO backend_generations(id,backend,artifact,runtime,source,run,task,config)
             VALUES(?1,?2,?3,?4,?3,?5,'web',?6)",
            params![
                desired.to_string(),
                backend.id.to_string(),
                id.to_string(),
                spec.fingerprint(id).unwrap().to_string(),
                run.to_string(),
                serde_json::to_string(&spec).unwrap()
            ],
        )
        .unwrap();
        db.execute(
            "UPDATE backend_services SET desired=?1,serving=?2,last_healthy=?2,problem='failed' WHERE name='web'",
            params![desired.to_string(), prior.to_string()],
        ).unwrap();
        assert_eq!(wake.epoch(&db).unwrap(), 1);
        assert!(store.retry_backend("web", prior).is_err());
        assert_eq!(wake.epoch(&db).unwrap(), 1);

        let state = store.retry_backend("web", desired).unwrap();
        assert_eq!(state.desired, Some(desired));
        assert_eq!(state.serving, Some(prior));
        assert_eq!(state.last_healthy, Some(prior));
        assert_eq!(state.problem, None);
        assert_eq!(wake.epoch(&db).unwrap(), 2);
        assert!(wake.receive(Duration::from_secs(1)).unwrap());
        assert!(store.retry_backend("web", desired).is_err());
        assert!(
            !store
                .mark_backend(
                    backend.id,
                    Some(desired),
                    None,
                    Some("late failure"),
                    Some("failed")
                )
                .unwrap()
        );
        assert_eq!(store.backend("web").unwrap().serving, Some(prior));
        assert_eq!(wake.epoch(&db).unwrap(), 2);
    }

    #[test]
    fn epoch_is_durable_at_success_without_a_notification_and_rolls_back_uncommitted() {
        for committed in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let store = RunStore::open(root.path(), true).unwrap();
            let listener = StaticSite::listen((Ipv4Addr::LOCALHOST, 0).into()).unwrap();
            store
                .create_deployment("demo", listener.local_addr().unwrap().port())
                .unwrap();
            store
                .follow_deployment("demo", crate::object::ObjectId([7; 32]), "page")
                .unwrap();
            let mut wake = Wake::register(&store, "demo").unwrap();
            let db = store.connection().unwrap();
            let zero = [0_u8; 32];
            db.execute("INSERT INTO runs(id,history,content,pipeline,config,definition,state) VALUES('manual',?1,?1,?2,?1,'{}','running')",
                params![&zero[..], &[7_u8;32][..]]).unwrap();
            assert_eq!(wake.epoch(&db).unwrap(), 0);
            let cut = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "deployment_events::tests::event_cut_child"])
                .env("RAVEL_RUNTIME_EVENT_CHILD", root.path())
                .env(
                    "RAVEL_RUNTIME_EVENT_COMMIT",
                    if committed { "yes" } else { "no" },
                )
                .status()
                .unwrap();
            assert_eq!(cut.code(), Some(76));
            assert_eq!(wake.epoch(&db).unwrap(), i64::from(committed));
            if committed {
                let started = Instant::now();
                wake.wait(&db, Some(0)).unwrap();
                assert!(started.elapsed() < Duration::from_secs(2));
                assert!(
                    !wake
                        .wait_until(&db, Some(1), Duration::from_millis(10))
                        .unwrap()
                );
                wake.stop_notifier().unwrap()();
                assert!(
                    wake.wait_until(&db, Some(1), Duration::from_millis(250))
                        .unwrap()
                );
            }

            assert_eq!(
                db.query_row("SELECT state FROM runs WHERE id='manual'", [], |row| row
                    .get::<_, String>(
                    0
                ))
                .unwrap(),
                if committed { "succeeded" } else { "running" }
            );
        }
    }

    #[test]
    fn event_cut_child() {
        let Some(root) = std::env::var_os("RAVEL_RUNTIME_EVENT_CHILD") else {
            return;
        };
        let store = RunStore::open(std::path::Path::new(&root), false).unwrap();
        let mut db = store.connection().unwrap();
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        tx.execute("UPDATE runs SET state='succeeded' WHERE id='manual'", [])
            .unwrap();
        if std::env::var("RAVEL_RUNTIME_EVENT_COMMIT").unwrap() == "yes" {
            tx.commit().unwrap();
        }
        std::process::exit(76);
    }
}
