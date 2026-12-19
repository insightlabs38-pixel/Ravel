//! Coherent loopback static deployments from exact, verified Project release plans.
use crate::{
    object::ObjectId,
    preview::StaticSite,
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
    io::{self, Write},
    net::{Ipv4Addr, SocketAddr},
    thread,
    time::Duration,
};
use uuid::Uuid;

#[derive(Debug, Serialize)]
pub struct ProjectRolloutStatus {
    pub name: String,
    pub port: u16,
    pub desired: Option<Uuid>,
    pub serving: Option<Uuid>,
    pub problem: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ProjectGeneration {
    pub id: Uuid,
    pub release: String,
    pub previous: Option<Uuid>,
}

impl Project {
    fn rollout_store(&self, create: bool) -> io::Result<RunStore> {
        RunStore::open(&self.info().root.join(METADATA), create)
    }

    pub fn rollout_init(&self, name: &str, port: u16) -> io::Result<ProjectRolloutStatus> {
        if !valid_name(name) || port == 0 {
            return invalid("Project rollout requires a valid name and fixed loopback port");
        }
        let c = self.rollout_store(true)?.connection()?;
        c.execute_batch(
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
        if c.execute(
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
        status(&c, name)
    }

    pub fn rollout_status(&self, name: &str) -> io::Result<ProjectRolloutStatus> {
        status(&self.rollout_store(false)?.connection()?, name)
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
        tx.commit().map_err(sql_error)?;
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
        let plan = self.release_plan(selector, run, spec)?;
        self.rollout_activate(name, expected, &plan.id, &plan.evidence)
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
        self.rollout_activate(name, expected, &plan.id, &plan.evidence)
    }

    pub fn rollout_rollback(
        &self,
        name: &str,
        expected: Uuid,
        target: Uuid,
    ) -> io::Result<ProjectGeneration> {
        let c = self.rollout_store(false)?.connection()?;
        let (release, evidence) = generation(&c, name, target)?;
        self.rollout_activate(name, Some(expected), &release, &evidence)
    }

    fn rollout_activate(
        &self,
        name: &str,
        expected: Option<Uuid>,
        release: &str,
        evidence: &ReleaseEvidence,
    ) -> io::Result<ProjectGeneration> {
        let store = self.rollout_store(false)?;
        load(&store, self.info().id, release, evidence)?;
        let encoded = serde_json::to_string(evidence).map_err(io::Error::other)?;
        if encoded.len() > 64 << 10 {
            return invalid("Project rollout evidence exceeds 64 KiB");
        }
        let mut db = store.connection()?;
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
        tx.commit().map_err(sql_error)?;
        Ok(ProjectGeneration {
            id,
            release: release.into(),
            previous: expected,
        })
    }

    pub fn rollout_serve(&self, name: &str, limit: Option<usize>) -> io::Result<()> {
        let store = self.rollout_store(false)?;
        let c = store.connection()?;
        let initial = status(&c, name)?;
        let socket = StaticSite::listen(SocketAddr::from((Ipv4Addr::LOCALHOST, initial.port)))?;
        socket.set_nonblocking(true)?;
        let mut live = initial.serving.and_then(|id| {
            let (release, evidence) = generation(&c, name, id).ok()?;
            load(&store, self.info().id, &release, &evidence)
                .ok()
                .map(|site| (id, site))
        });
        let mut tried: Option<(Option<Uuid>, bool)> = None;
        let mut served = 0usize;
        let mut checked = std::time::Instant::now() - Duration::from_secs(1);
        while limit.is_none_or(|n| served < n) {
            if checked.elapsed() >= Duration::from_millis(100) {
                let current = status(&c, name)?;
                let desired = current.desired;
                if tried.is_none_or(|(generation, failed)| {
                    generation != desired || (failed && current.problem.is_none())
                }) {
                    let next = desired
                        .map(|id| {
                            let (release, evidence) = generation(&c, name, id)?;
                            load(&store, self.info().id, &release, &evidence).map(|site| (id, site))
                        })
                        .transpose();
                    let (serving, problem) = match &next {
                        Ok(next) => (next.as_ref().map(|(id, _)| id.to_string()), None),
                        Err(error) => (
                            live.as_ref().map(|(id, _)| id.to_string()),
                            Some(error.to_string()),
                        ),
                    };
                    // If a newer writer won during preflight, discard this candidate;
                    // never expose only some mounts or mark a stale one as observed.
                    let changed = c.execute(
                        "UPDATE project_rollouts SET serving=?1,problem=?2 WHERE name=?3 AND desired IS ?4",
                        params![serving,problem,name,desired.map(|id|id.to_string())],
                    ).map_err(sql_error)?;
                    if changed == 1 {
                        let failed = next.is_err();
                        if let Ok(next) = next {
                            live = next;
                        }
                        tried = Some((desired, failed));
                    }
                }
                checked = std::time::Instant::now();
            }
            match socket.accept() {
                Ok((mut client, _)) => {
                    client.set_nonblocking(false)?;
                    if let Some((_, site)) = &live {
                        let _ = site.respond(&mut client);
                    } else {
                        let _ = client.set_write_timeout(Some(Duration::from_secs(1)));
                        let _ = client.write_all(b"HTTP/1.1 503 Service Unavailable\r\nConnection: close\r\nContent-Length: 0\r\n\r\n");
                    }
                    served += 1;
                }
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(20))
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => (),
                Err(err) => return Err(err),
            }
        }
        Ok(())
    }
}

fn load(
    store: &RunStore,
    project: Uuid,
    id: &str,
    evidence: &ReleaseEvidence,
) -> io::Result<StaticSite> {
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
    let artifacts = evidence
        .services
        .iter()
        .map(|row| {
            Ok((
                row.name.clone(),
                row.artifact.parse().map_err(io::Error::other)?,
            ))
        })
        .collect::<io::Result<Vec<_>>>()?;
    StaticSite::compose(
        store,
        id.parse::<ObjectId>().map_err(io::Error::other)?,
        artifacts,
    )
}

fn generation(c: &Connection, name: &str, id: Uuid) -> io::Result<(String, ReleaseEvidence)> {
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

fn status(c: &Connection, name: &str) -> io::Result<ProjectRolloutStatus> {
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
