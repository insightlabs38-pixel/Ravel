//! Exact evidence and versioned runtime configuration for one local backend.
use crate::{
    object::ObjectId, path::RepoPath, pipeline::valid_image, project_manifest::valid_name,
    repository::sql_error, run_store::RunStore,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io};
use uuid::Uuid;

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BackendSpec {
    pub schema: u8,
    pub image: String,
    pub argv: Vec<String>,
    pub container_port: u16,
    pub health: String,
    #[serde(default)]
    pub environment: BTreeMap<String, String>,
}
impl BackendSpec {
    pub fn parse(data: &str) -> io::Result<Self> {
        if data.len() > 64 << 10 {
            return Err(invalid("backend definition exceeds its byte limit"));
        }
        let spec: Self = toml::from_str(data).map_err(io::Error::other)?;
        spec.check()?;
        Ok(spec)
    }
    pub(crate) fn check(&self) -> io::Result<()> {
        if self.schema != 1
            || !valid_image(&self.image)
            || self.container_port < 1024
            || self.argv.is_empty()
            || self.argv[0].trim().is_empty()
            || self.argv.len() > 64
            || self.argv.iter().any(|a| a.len() > 8192 || a.contains('\0'))
            || self.environment.len() > 64
        {
            return Err(invalid(
                "backend needs a digest-pinned image, unprivileged port and direct argv",
            ));
        }
        if self.health != "/" {
            let path = self
                .health
                .strip_prefix('/')
                .ok_or_else(|| invalid("backend health must be an origin path"))?;
            if !path.is_ascii() || path.contains(['%', '#', '?', ' ']) {
                return Err(invalid("backend health must be an ordinary ASCII path"));
            }
            let _: RepoPath = path.parse().map_err(io::Error::other)?;
        }
        for (key, value) in &self.environment {
            if key.is_empty()
                || key.len() > 128
                || key.as_bytes()[0].is_ascii_digit()
                || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                || key == "RAVEL_HTTP_PORT"
                || value.len() > 8192
                || value.contains('\0')
            {
                return Err(invalid("invalid or reserved backend environment key"));
            }
        }
        Ok(())
    }
    fn canonical(&self) -> io::Result<String> {
        self.check()?;
        let text = serde_json::to_string(self).map_err(io::Error::other)?;
        if text.len() > 64 << 10 {
            return Err(invalid(
                "normalized backend definition exceeds its byte limit",
            ));
        }
        Ok(text)
    }
    pub(crate) fn fingerprint(&self, artifact: ObjectId) -> io::Result<ObjectId> {
        let mut h = blake3::Hasher::new();
        h.update(b"RAVEL\0LOCAL-BACKEND\0v1\0");
        h.update(&artifact.0);
        h.update(self.canonical()?.as_bytes());
        Ok(ObjectId(*h.finalize().as_bytes()))
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct BackendState {
    pub id: Uuid,
    pub name: String,
    pub public_port: u16,
    pub desired: Option<Uuid>,
    pub serving: Option<Uuid>,
    pub last_healthy: Option<Uuid>,
    pub problem: Option<String>,
}
#[derive(Debug, Clone, Serialize)]
pub struct BackendGeneration {
    pub id: Uuid,
    pub backend: Uuid,
    pub artifact: String,
    pub runtime: String,
    pub source: String,
    pub run: Uuid,
    pub task: String,
    pub spec: BackendSpec,
}

impl RunStore {
    pub fn create_backend(&self, name: &str, public_port: u16) -> io::Result<BackendState> {
        if !valid_name(name) || public_port < 1024 {
            return Err(invalid(
                "backend needs a valid name and unprivileged fixed loopback port",
            ));
        }
        let c = self.connection()?;
        ensure(&c)?;
        let id = Uuid::new_v4();
        if c.execute("INSERT INTO backend_services(id,name,public_port) VALUES(?1,?2,?3) ON CONFLICT DO NOTHING",
             params![id.to_string(),name,public_port]).map_err(sql_error)?!=1{
            return Err(io::Error::new(io::ErrorKind::AlreadyExists,"backend name or listener port already registered"));
        }
        state(&c, name)
    }
    pub fn backend(&self, name: &str) -> io::Result<BackendState> {
        state(&self.connection()?, name)
    }
    pub fn backend_generation(&self, id: Uuid, owner: Uuid) -> io::Result<BackendGeneration> {
        generation(&self.connection()?, id, owner)
    }
    pub fn select_backend(
        &self,
        name: &str,
        expected: Option<Uuid>,
        target: Option<Uuid>,
    ) -> io::Result<BackendState> {
        self.select_backend_with_retry(name, expected, target, false)
    }

    pub fn retry_backend(&self, name: &str, expected: Uuid) -> io::Result<BackendState> {
        self.select_backend_with_retry(name, Some(expected), Some(expected), true)
    }

    fn select_backend_with_retry(
        &self,
        name: &str,
        expected: Option<Uuid>,
        target: Option<Uuid>,
        retry: bool,
    ) -> io::Result<BackendState> {
        let mut c = self.connection()?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let now = state(&tx, name)?;
        if now.desired != expected {
            return Err(stale("backend desired generation changed"));
        }
        if retry && now.problem.is_none() {
            return Err(stale(
                "backend retry requires a recorded failure on the exact desired generation",
            ));
        }
        if let Some(target) = target {
            generation(&tx, target, now.id)?;
        }
        tx.execute(
            "UPDATE backend_services SET desired=?1,problem=NULL WHERE id=?2",
            params![target.map(|id| id.to_string()), now.id.to_string()],
        )
        .map_err(sql_error)?;
        let pending = state(&tx, name)?;
        tx.commit().map_err(sql_error)?;
        crate::deployment_events::backend_committed(&c, name);
        Ok(pending)
    }
    pub fn publish_backend(
        &self,
        name: &str,
        expected: Option<Uuid>,
        run: Uuid,
        task: &str,
        spec: &BackendSpec,
    ) -> io::Result<BackendGeneration> {
        let evidence = self.receipt(run)?;
        if !evidence.full_coverage || evidence.state != "succeeded" {
            return Err(invalid("backend promotion requires a successful full Run"));
        }
        let artifact = self
            .run_artifacts(run)?
            .into_iter()
            .find(|(id, _)| id == task)
            .map(|(_, artifact)| artifact)
            .ok_or_else(|| missing("backend task has no verified artifact"))?;
        let art_id: ObjectId = artifact.id.parse().map_err(io::Error::other)?;
        let runtime = spec.fingerprint(art_id)?.to_string();
        let config = spec.canonical()?;
        let mut c = self.connection()?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let now = state(&tx, name)?;
        if now.desired != expected {
            return Err(stale("backend desired generation changed"));
        }
        let id = Uuid::new_v4();
        tx.execute(
            "INSERT INTO backend_generations(id,backend,artifact,runtime,source,run,task,config)
            VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
            params![
                id.to_string(),
                now.id.to_string(),
                artifact.id,
                runtime,
                evidence.history,
                run.to_string(),
                task,
                config
            ],
        )
        .map_err(sql_error)?;
        tx.execute(
            "UPDATE backend_services SET desired=?1,problem=NULL WHERE id=?2",
            params![id.to_string(), now.id.to_string()],
        )
        .map_err(sql_error)?;
        let result = generation(&tx, id, now.id)?;
        tx.commit().map_err(sql_error)?;
        crate::deployment_events::backend_committed(&c, name);
        Ok(result)
    }
    #[cfg(unix)]
    pub(crate) fn mark_backend(
        &self,
        owner: Uuid,
        expected: Option<Uuid>,
        serving: Option<Uuid>,
        error: Option<&str>,
        previous_error: Option<&str>,
    ) -> io::Result<bool> {
        let c = self.connection()?;
        let moved = c
            .execute(
                "UPDATE backend_services SET serving=?1,problem=?2,last_healthy=COALESCE(?1,last_healthy) WHERE id=?3 AND desired IS ?4 AND problem IS ?5",
                params![
                    serving.map(|id| id.to_string()),
                    error,
                    owner.to_string(),
                    expected.map(|id| id.to_string()),
                    previous_error
                ],
            )
            .map_err(sql_error)?;
        Ok(moved == 1)
    }
}

fn ensure(c: &Connection) -> io::Result<()> {
    c.execute_batch("CREATE TABLE IF NOT EXISTS backend_services(
        id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE, public_port INTEGER NOT NULL UNIQUE CHECK(public_port BETWEEN 1024 AND 65535),
        desired TEXT, serving TEXT, last_healthy TEXT, problem TEXT
    ) WITHOUT ROWID, STRICT;
    CREATE TABLE IF NOT EXISTS backend_generations(
        id TEXT PRIMARY KEY, backend TEXT NOT NULL REFERENCES backend_services(id),
        artifact TEXT NOT NULL, runtime TEXT NOT NULL, source TEXT NOT NULL,
        run TEXT NOT NULL REFERENCES runs(id), task TEXT NOT NULL, config TEXT NOT NULL
    ) WITHOUT ROWID, STRICT;").map_err(sql_error)
}
fn state(c: &Connection, name: &str) -> io::Result<BackendState> {
    let (id, port, desired, serving, last_healthy, problem) = c
        .query_row(
            "SELECT id,public_port,desired,serving,last_healthy,problem FROM backend_services WHERE name=?1",
            [name],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_,Option<String>>(4)?,
                    r.get(5)?,
                ))
            },
        )
        .optional()
        .map_err(sql_error)?
        .ok_or_else(|| missing("backend service does not exist"))?;
    Ok(BackendState {
        id: uuid(&id)?,
        name: name.into(),
        public_port: port,
        desired: desired.as_deref().map(uuid).transpose()?,
        serving: serving.as_deref().map(uuid).transpose()?,
        last_healthy: last_healthy.as_deref().map(uuid).transpose()?,
        problem,
    })
}
fn generation(c: &Connection, id: Uuid, owner: Uuid) -> io::Result<BackendGeneration> {
    let (artifact,runtime,source,run,task,text)=c.query_row(
        "SELECT artifact,runtime,source,run,task,config FROM backend_generations WHERE id=?1 AND backend=?2",
        params![id.to_string(),owner.to_string()],
        |r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?,r.get(4)?,r.get::<_,String>(5)?)))
        .optional().map_err(sql_error)?.ok_or_else(||missing("unknown generation for this backend"))?;
    let spec: BackendSpec = serde_json::from_str(&text).map_err(io::Error::other)?;
    if spec
        .fingerprint(artifact.parse().map_err(io::Error::other)?)?
        .to_string()
        != runtime
        || spec.canonical()? != text
        || source.parse::<ObjectId>().is_err()
    {
        return Err(invalid(
            "backend generation runtime or provenance identity differs",
        ));
    }
    Ok(BackendGeneration {
        id,
        backend: owner,
        artifact,
        runtime,
        source,
        run: uuid(&run)?,
        task,
        spec,
    })
}
fn uuid(id: &str) -> io::Result<Uuid> {
    Uuid::parse_str(id).map_err(io::Error::other)
}
fn invalid(s: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, s)
}
fn stale(s: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::WouldBlock, s)
}
fn missing(s: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, s)
}
