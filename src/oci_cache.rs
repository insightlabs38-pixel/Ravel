//! Opt-in verified replay for a disposable, single-task deterministic Docker
//! pipeline. A replay is never represented as a fully executed Run.
use crate::{
    dev_env::capture,
    object::ObjectId,
    oci::Docker,
    pipeline::PipelinePlan,
    repository::sql_error,
    run_store::{RunReceipt, RunStore},
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::{fs, io, path::Path, time::Duration};
use uuid::Uuid;

impl RunStore {
    pub fn run_cached_docker(
        &self,
        plan: &PipelinePlan,
        materialize: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<RunReceipt> {
        if plan.definition.tasks.len() != 1 || plan.order.len() != 1 {
            return Err(invalid("Docker cache requires exactly one task"));
        }
        let task = &plan.definition.tasks[0];
        if !task.deterministic_cache
            || task.outputs.is_empty()
            || task.image.is_none()
            || plan.order[0] != task.name
            || plan.definition.identity()? != plan.pipeline
        {
            return Err(invalid(
                "this pinned pipeline did not declare an eligible deterministic Docker task",
            ));
        }
        let probe = tempfile::tempdir_in(self.root())?;
        let docker = Docker::local(probe.path())?;
        let key = action_key(plan, &docker)?;
        let c = self.connection()?;
        ensure(&c)?;
        if let Some((producer, artifact)) = lookup(&c, key, &task.name)? {
            if self.verify_artifact(artifact).is_ok() {
                return self.replay_verified(plan, key, producer, artifact);
            }
        }
        let receipt = self.run_local_docker(plan, materialize)?;
        if receipt.state == "succeeded" && receipt.full_coverage {
            let artifact = self
                .run_artifacts(receipt.id)?
                .into_iter()
                .find(|(name, _)| name == &task.name)
                .ok_or_else(|| {
                    invalid("successful deterministic Docker task did not capture its artifact")
                })?
                .1;
            let artifact: ObjectId = artifact.id.parse().map_err(io::Error::other)?;
            self.verify_artifact(artifact)?;
            c.execute(
                "INSERT INTO oci_action_cache(key,producer,task,artifact) VALUES(?1,?2,?3,?4)
                 ON CONFLICT(key) DO UPDATE SET producer=excluded.producer,task=excluded.task,artifact=excluded.artifact",
                params![&key.0[..],receipt.id.to_string(),task.name,&artifact.0[..]],
            ).map_err(sql_error)?;
        }
        Ok(receipt)
    }

    fn replay_verified(
        &self,
        plan: &PipelinePlan,
        key: ObjectId,
        producer: Uuid,
        artifact: ObjectId,
    ) -> io::Result<RunReceipt> {
        let run = Uuid::new_v4();
        let mut db = self.connection()?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let name = &plan.definition.tasks[0].name;
        if lookup(&tx, key, name)? != Some((producer, artifact)) {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "deterministic cache entry changed before replay",
            ));
        }
        let coverage =
            serde_json::json!({"cache_of":producer,"action_key":key.to_string()}).to_string();
        Self::insert_execution(&tx, run, plan, None, None)?;
        if tx.execute("UPDATE attempts SET state='succeeded',reason='verified Docker cache replay' WHERE run=?1 AND task=?2 AND attempt=1 AND state='queued'",
            params![run.to_string(),name]).map_err(sql_error)? != 1 {
            return Err(invalid("planned cache replay changed before publication"));
        }
        tx.execute(
            "INSERT INTO artifact_provenance VALUES(?1,?2,1,?3)",
            params![run.to_string(), name, &artifact.0[..]],
        )
        .map_err(sql_error)?;
        if tx
            .execute(
                "UPDATE runs SET state='succeeded',impact=?2 WHERE id=?1 AND state='planned'",
                params![run.to_string(), coverage],
            )
            .map_err(sql_error)?
            != 1
        {
            return Err(invalid(
                "planned cache replay receipt changed before publication",
            ));
        }
        tx.commit().map_err(sql_error)?;
        self.receipt(run)
    }
}

fn action_key(plan: &PipelinePlan, docker: &Docker) -> io::Result<ObjectId> {
    let image = plan.definition.tasks[0]
        .image
        .as_deref()
        .ok_or_else(|| invalid("cache task image is missing"))?;
    let image_id = probe(docker, &["image", "inspect", "--format={{.Id}}", image])?;
    let engine = probe(
        docker,
        &[
            "version",
            "--format={{.Server.Os}}/{{.Server.Arch}}/{{.Server.Version}}",
        ],
    )?;
    let kernel = fs::read("/proc/sys/kernel/osrelease")?;
    if !image_id.starts_with("sha256:")
        || image_id.len() != 71
        || engine.len() > 256
        || kernel.len() > 256
    {
        return Err(invalid("Docker did not report a bounded cache environment"));
    }
    // When Docker execution policy or the input contract changes, this
    // domain version must change before reuse on the new policy.
    let mut h = blake3::Hasher::new();
    h.update(b"RAVEL\0VERIFIED-OCI-ACTION\0v1\0");
    h.update(&plan.pipeline.0);
    h.update(&plan.content.0);
    h.update(&plan.config.0);
    h.update(&rustix::process::geteuid().as_raw().to_le_bytes());
    h.update(&rustix::process::getegid().as_raw().to_le_bytes());
    for bytes in [image_id.as_bytes(), engine.as_bytes(), &kernel] {
        h.update(&(bytes.len() as u32).to_le_bytes());
        h.update(bytes);
    }
    Ok(ObjectId(*h.finalize().as_bytes()))
}
fn probe(docker: &Docker, args: &[&str]) -> io::Result<String> {
    let (status, out, _) = capture(docker.command().args(args), Duration::from_secs(5))?;
    if !status.success() {
        return Err(invalid(
            "Docker cache requires the exact pinned image to be locally available",
        ));
    }
    Ok(std::str::from_utf8(&out)
        .map_err(io::Error::other)?
        .trim()
        .to_owned())
}
fn ensure(c: &Connection) -> io::Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS oci_action_cache(
        key BLOB PRIMARY KEY CHECK(length(key)=32), producer TEXT NOT NULL REFERENCES runs(id),
        task TEXT NOT NULL, artifact BLOB NOT NULL CHECK(length(artifact)=32)
    ) WITHOUT ROWID, STRICT;",
    )
    .map_err(sql_error)
}
fn lookup(c: &Connection, key: ObjectId, task: &str) -> io::Result<Option<(Uuid, ObjectId)>> {
    let has_artifacts: bool = c
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='artifact_provenance')",
            [],
            |r| r.get(0),
        )
        .map_err(sql_error)?;
    if !has_artifacts {
        return Ok(None);
    }
    let b=c.query_row("SELECT oci_action_cache.producer,oci_action_cache.artifact FROM oci_action_cache
        JOIN runs ON runs.id=oci_action_cache.producer
        JOIN artifact_provenance p ON p.run=oci_action_cache.producer AND p.task=oci_action_cache.task
            AND p.attempt=1 AND p.artifact=oci_action_cache.artifact
        WHERE oci_action_cache.key=?1 AND oci_action_cache.task=?2 AND runs.state='succeeded' AND runs.impact IS NULL",
        params![&key.0[..],task],|r|Ok((r.get::<_,String>(0)?,r.get::<_,Vec<u8>>(1)?))).optional().map_err(sql_error)?;
    b.map(|(source, bytes)| {
        let id: Uuid = source.parse().map_err(io::Error::other)?;
        Ok((
            id,
            ObjectId(
                bytes
                    .try_into()
                    .map_err(|_| invalid("invalid cached artifact ID"))?,
            ),
        ))
    })
    .transpose()
}
fn invalid(s: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{pipeline::Pipeline, run_store::RunStore};

    #[test]
    fn replay_publishes_run_sequence_attempt_and_provenance_together() {
        // Exercise the receipt transaction with a local producer; real provider
        // qualification separately covers Docker identity and isolation.
        let root = tempfile::tempdir().unwrap();
        let store = RunStore::open(root.path(), true).unwrap();
        let definition = Pipeline::parse(
            "schema=1\nname='receipt'\n[[tasks]]\nname='build'\nargv=['sh','-c','printf exact > out']\noutputs=['out']",
        ).unwrap();
        let plan = PipelinePlan {
            history: ObjectId([1; 32]),
            content: ObjectId([2; 32]),
            config: ObjectId([3; 32]),
            pipeline: definition.identity().unwrap(),
            order: definition.order().unwrap(),
            definition,
        };
        let producer = store
            .run_trusted_host(&plan, |p| fs::create_dir_all(p))
            .unwrap();
        assert_eq!(producer.state, "succeeded");
        let produced = store.run_artifacts(producer.id).unwrap();
        let artifact = produced[0].1.id.parse::<ObjectId>().unwrap();
        let key = ObjectId([4; 32]);
        let c = store.connection().unwrap();
        ensure(&c).unwrap();
        let stale = store
            .replay_verified(&plan, key, producer.id, artifact)
            .unwrap_err();
        assert_eq!(stale.kind(), io::ErrorKind::WouldBlock);
        assert_eq!(store.recent(10).unwrap().len(), 1);
        c.execute(
            "INSERT INTO oci_action_cache VALUES(?1,?2,'build',?3)",
            params![&key.0[..], producer.id.to_string(), &artifact.0[..]],
        )
        .unwrap();
        c.execute_batch(
            "CREATE TRIGGER fixture_reject BEFORE INSERT ON artifact_provenance
            BEGIN SELECT RAISE(ABORT,'fixture cut'); END;",
        )
        .unwrap();
        assert!(
            store
                .replay_verified(&plan, key, producer.id, artifact)
                .unwrap_err()
                .to_string()
                .contains("fixture cut")
        );
        assert_eq!(store.recent(10).unwrap().len(), 1);
        for table in ["ordered_runs", "attempts", "artifact_provenance"] {
            let count: usize = c
                .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
                .unwrap();
            assert_eq!(count, 1, "{table}");
        }
        c.execute_batch("DROP TRIGGER fixture_reject;").unwrap();
        let replayed = store
            .replay_verified(&plan, key, producer.id, artifact)
            .unwrap();
        assert_eq!(replayed.state, "succeeded");
        assert_eq!(replayed.cache_of, Some(producer.id));
        assert!(!replayed.full_coverage);
        assert_eq!(store.run_artifacts(replayed.id).unwrap(), produced);
        assert!(!store.root().join(replayed.id.to_string()).exists());
    }
}
