//! Local Run and Attempt records. A receipt identifies inputs; it grants no authority.
use crate::{
    object::ObjectId,
    pipeline::{Pipeline, PipelinePlan},
    repository::{database, sql_error},
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use std::{
    fs, io,
    path::{Path, PathBuf},
};
use uuid::Uuid;

pub struct RunStore {
    root: PathBuf,
}
#[derive(Debug, Serialize)]
pub struct RunReceipt {
    pub id: Uuid,
    pub history: String,
    pub content: String,
    pub pipeline: String,
    pub config: String,
    pub state: String,
    pub attempts: Vec<AttemptReceipt>,
}
#[derive(Debug, Serialize)]
pub struct AttemptReceipt {
    pub task: String,
    pub attempt: u32,
    pub state: String,
    pub exit_code: Option<i32>,
    pub reason: Option<String>,
}
impl RunStore {
    pub fn open(metadata: &Path, create: bool) -> io::Result<Self> {
        let root = metadata.join("runtime");
        if create {
            match fs::create_dir(&root) {
                Ok(()) => (),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
                Err(e) => return Err(e),
            }
        }
        if !fs::symlink_metadata(&root)?.is_dir() {
            return Err(invalid("runtime path is not an ordinary directory"));
        }
        let store = Self { root };
        if create {
            let mut c = database(&store.root, true)?;
            c.pragma_update(None, "journal_mode", "WAL")
                .map_err(sql_error)?;
            let tx = c
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(sql_error)?;
            if version(&tx)? == 0 {
                tx.execute_batch(
                    "CREATE TABLE runs(id TEXT PRIMARY KEY,history BLOB NOT NULL,content BLOB NOT NULL,
                       pipeline BLOB NOT NULL,config BLOB NOT NULL,definition TEXT NOT NULL,
                       state TEXT NOT NULL CHECK(state IN ('planned','running','succeeded','failed','interrupted','cancelled')),
                       CHECK(length(history)=32 AND length(content)=32 AND length(pipeline)=32 AND length(config)=32)) WITHOUT ROWID, STRICT;
                     CREATE TABLE attempts(run TEXT NOT NULL REFERENCES runs(id),task TEXT NOT NULL,ordinal INTEGER NOT NULL,
                        attempt INTEGER NOT NULL CHECK(attempt>0),
                        state TEXT NOT NULL CHECK(state IN ('queued','running','succeeded','failed','blocked','interrupted','cancelled')),
                        exit_code INTEGER,reason TEXT,PRIMARY KEY(run,task,attempt)) WITHOUT ROWID, STRICT;
                     PRAGMA user_version=1;"
                ).map_err(sql_error)?;
            }
            if version(&tx)? == 1 {
                tx.execute_batch("ALTER TABLE runs ADD COLUMN cancel_requested INTEGER NOT NULL DEFAULT 0 CHECK(cancel_requested IN (0,1));
                    ALTER TABLE runs ADD COLUMN created_seconds INTEGER NOT NULL DEFAULT 0;
                    PRAGMA user_version=2;").map_err(sql_error)?;
            }
            if version(&tx)? != 2 {
                return Err(invalid("unknown runtime schema"));
            }
            tx.commit().map_err(sql_error)?;
        }
        if !matches!(version(&database(&store.root, false)?)?, 1..=2) {
            return Err(invalid("unknown runtime schema"));
        }
        Ok(store)
    }
    pub fn record(&self, plan: &PipelinePlan) -> io::Result<Uuid> {
        if plan.definition.identity()? != plan.pipeline || plan.definition.order()? != plan.order {
            return Err(invalid("Run plan does not match its pipeline identity"));
        }
        let id = Uuid::new_v4();
        let mut c = self.connection()?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        tx.execute(
            "INSERT INTO runs(id,history,content,pipeline,config,definition,state,created_seconds) VALUES(?1,?2,?3,?4,?5,?6,'planned',unixepoch())",
            params![
                id.to_string(),
                &plan.history.0[..],
                &plan.content.0[..],
                &plan.pipeline.0[..],
                &plan.config.0[..],
                plan.definition.canonical()?
            ],
        )
        .map_err(sql_error)?;
        crate::deployment_follow::ensure_run_sequence(&tx)?;
        tx.execute("INSERT INTO ordered_runs(run) VALUES(?1)", [id.to_string()])
            .map_err(sql_error)?;
        for (i, name) in plan.order.iter().enumerate() {
            tx.execute(
                "INSERT INTO attempts VALUES(?1,?2,?3,1,'queued',NULL,NULL)",
                params![id.to_string(), name, i],
            )
            .map_err(sql_error)?;
        }
        tx.commit().map_err(sql_error)?;
        Ok(id)
    }
    pub fn receipt(&self, id: Uuid) -> io::Result<RunReceipt> {
        let mut c = self.connection()?;
        let tx = c.transaction().map_err(sql_error)?;
        let (history, content, pipeline, config, state) = tx
            .query_row(
                "SELECT history,content,pipeline,config,state FROM runs WHERE id=?1",
                [id.to_string()],
                |r| {
                    Ok((
                        r.get::<_, Vec<u8>>(0)?,
                        r.get::<_, Vec<u8>>(1)?,
                        r.get::<_, Vec<u8>>(2)?,
                        r.get::<_, Vec<u8>>(3)?,
                        r.get::<_, String>(4)?,
                    ))
                },
            )
            .optional()
            .map_err(sql_error)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Run not found"))?;
        let mut q=tx.prepare("SELECT task,attempt,state,exit_code,reason FROM attempts WHERE run=?1 ORDER BY ordinal,attempt").map_err(sql_error)?;
        let attempts = q
            .query_map([id.to_string()], |r| {
                Ok(AttemptReceipt {
                    task: r.get(0)?,
                    attempt: r.get(1)?,
                    state: r.get(2)?,
                    exit_code: r.get(3)?,
                    reason: r.get(4)?,
                })
            })
            .map_err(sql_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sql_error)?;
        Ok(RunReceipt {
            id,
            history: hex(history)?,
            content: hex(content)?,
            pipeline: hex(pipeline)?,
            config: hex(config)?,
            state,
            attempts,
        })
    }
    pub fn recent(&self, limit: usize) -> io::Result<Vec<RunReceipt>> {
        if limit > 100 {
            return Err(invalid("Run listing limit cannot exceed 100"));
        }
        let c = self.connection()?;
        let sql = if version(&c)? >= 2 {
            "SELECT id FROM runs ORDER BY created_seconds DESC,id LIMIT ?1"
        } else {
            "SELECT id FROM runs ORDER BY id LIMIT ?1"
        };
        let mut q = c.prepare(sql).map_err(sql_error)?;
        let ids = q
            .query_map([limit], |r| r.get::<_, String>(0))
            .map_err(sql_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sql_error)?;
        ids.iter()
            .map(|id| self.receipt(id.parse().map_err(io::Error::other)?))
            .collect()
    }

    pub fn request_cancel(&self, id: Uuid) -> io::Result<bool> {
        let c = self.connection()?;
        if version(&c)? < 2 {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "older run store has no cancellation support",
            ));
        }
        Ok(c.execute(
            "UPDATE runs SET cancel_requested=1 WHERE id=?1 AND state='running'",
            [id.to_string()],
        )
        .map_err(sql_error)?
            == 1)
    }

    #[cfg(unix)]
    pub(crate) fn cancellation_requested(&self, id: Uuid) -> io::Result<bool> {
        let c = self.connection()?;
        c.query_row(
            "SELECT cancel_requested FROM runs WHERE id=?1",
            [id.to_string()],
            |r| r.get(0),
        )
        .map_err(sql_error)
    }

    pub fn log(&self, id: Uuid, name: &str, stderr: bool) -> io::Result<Vec<u8>> {
        let c = self.connection()?;
        let ordinal: u32 = c
            .query_row(
                "SELECT ordinal FROM attempts WHERE run=?1 AND task=?2 AND attempt=1",
                params![id.to_string(), name],
                |r| r.get(0),
            )
            .map_err(sql_error)?;
        let file = self.root.join(id.to_string()).join(format!(
            "{ordinal}.{}",
            if stderr { "stderr" } else { "stdout" }
        ));
        if !fs::symlink_metadata(&file)?.is_file() {
            return Err(invalid("Run log is not an ordinary file"));
        }
        crate::io::read_bounded(fs::File::open(file)?, (1 << 20) + 128)
    }

    pub fn definition(&self, id: Uuid) -> io::Result<Pipeline> {
        let c = self.connection()?;
        let (bytes, expected): (String, Vec<u8>) = c
            .query_row(
                "SELECT definition,pipeline FROM runs WHERE id=?1",
                [id.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(sql_error)?;
        let pipeline = Pipeline::parse(&bytes)?;
        if pipeline.identity()?.to_string() != hex(expected)? {
            return Err(invalid("stored pipeline doesn't match Run identity"));
        }
        Ok(pipeline)
    }
    pub(crate) fn connection(&self) -> io::Result<Connection> {
        database(&self.root, false)
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
}
fn hex(bytes: Vec<u8>) -> io::Result<String> {
    Ok(ObjectId(
        bytes
            .try_into()
            .map_err(|_| invalid("invalid Run identity"))?,
    )
    .to_string())
}
fn version(c: &Connection) -> io::Result<u32> {
    c.query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(sql_error)
}
fn invalid(s: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, s)
}
