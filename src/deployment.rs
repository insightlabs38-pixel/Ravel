//! Persistent desired static generations and a same-binary loopback supervisor.
use crate::{object::ObjectId, preview::StaticSite, repository::sql_error, run_store::RunStore};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use std::{
    io,
    net::SocketAddr,
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize)]
pub struct Deployment {
    pub name: String,
    pub port: u16,
    pub desired: Option<Uuid>,
    pub serving: Option<Uuid>,
    pub error: Option<String>,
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
        if !crate::project_manifest::valid_name(name) || port == 0 {
            return Err(invalid(
                "deployment needs a valid name and fixed loopback port",
            ));
        }
        let c = self.connection()?;
        ensure(&c)?;
        if c.execute(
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
        read(&c, name)
    }
    pub fn deployment(&self, name: &str) -> io::Result<Deployment> {
        read(&self.connection()?, name)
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
        let verified = StaticSite::load(self, artifact)?;
        if !verified.has_index() {
            return Err(invalid("deployment artifact must include index.html"));
        }
        let mut c = self.connection()?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let current = read(&tx, name)?;
        if current.desired != expected {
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
        listener.set_nonblocking(true)?;
        let mut observed = None;
        let mut live = match startup.serving {
            Some(id) => load_generation(self, &c, name, id)
                .ok()
                .map(|site| (id, site)),
            None => None,
        };
        let mut last = Instant::now() - Duration::from_secs(1);
        let mut count = 0;
        let mut follow_checked = Instant::now() - Duration::from_secs(1);
        while requests.is_none_or(|limit| count < limit) {
            if follow_checked.elapsed() >= Duration::from_millis(500) {
                // A failed intent never interrupts already verified serving.
                let _ = self.refresh_deployment(name);
                follow_checked = Instant::now();
            }
            if last.elapsed() >= Duration::from_millis(100) {
                let state = read(&c, name)?;
                if state.desired != observed {
                    let outcome = state
                        .desired
                        .map(|id| load_generation(self, &c, name, id).map(|site| (id, site)))
                        .transpose();
                    match outcome {
                        Ok(next) => {
                            live = next;
                            c.execute(
                                "UPDATE deployments SET serving=?1,error=NULL WHERE name=?2",
                                params![live.as_ref().map(|(id, _)| id.to_string()), name],
                            )
                            .map_err(sql_error)?;
                        }
                        Err(e) => {
                            c.execute(
                                "UPDATE deployments SET serving=?1,error=?2 WHERE name=?3",
                                params![
                                    live.as_ref().map(|(id, _)| id.to_string()),
                                    e.to_string(),
                                    name
                                ],
                            )
                            .map_err(sql_error)?;
                        }
                    }
                    observed = state.desired;
                }
                last = Instant::now();
            }
            match listener.accept() {
                Ok((mut connection, _)) => {
                    let _ = connection.set_nonblocking(false);
                    if let Some((_, site)) = &live {
                        let _ = site.respond(&mut connection);
                    } else {
                        use std::io::Write;
                        let _ = connection.set_write_timeout(Some(Duration::from_secs(1)));
                        let _=connection.write_all(b"HTTP/1.1 503 Service Unavailable\r\nConnection: close\r\nContent-Length: 0\r\n\r\n");
                    }
                    count += 1;
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(20))
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => (),
                Err(e) => return Err(e),
            }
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
fn load_generation(
    store: &RunStore,
    c: &Connection,
    name: &str,
    id: Uuid,
) -> io::Result<StaticSite> {
    let g = generation(c, name, id)?;
    let site = StaticSite::load(store, g.artifact.parse().map_err(io::Error::other)?)?;
    if !site.has_index() {
        return Err(invalid("deployment generation has no index.html"));
    }
    Ok(site)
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
    Ok(Deployment {
        name,
        port,
        desired: uuid(desired)?,
        serving: uuid(serving)?,
        error,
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
