//! Opt-in verified output replay for single-task Docker or trusted-host pipelines.
//! A replay is never represented as a fully executed Run.
use crate::{
    dev_env::capture,
    object::ObjectId,
    oci::Docker,
    pipeline::{PipelinePlan, Task},
    project::Project,
    repository::{Repository, sql_error},
    run_store::{RunReceipt, RunScope, RunStore, projected_scope},
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::{
    fs,
    io::{self, Read},
    path::Path,
    time::Duration,
};
use uuid::Uuid;

#[derive(Clone, Copy)]
enum CacheKind {
    Docker,
    Host,
    ProjectedDocker(ObjectId),
}
impl CacheKind {
    fn table(self) -> &'static str {
        match self {
            Self::Docker => "oci_action_cache",
            Self::Host => "host_action_cache",
            Self::ProjectedDocker(_) => "oci_projected_action_cache",
        }
    }
    fn reason(self) -> &'static str {
        match self {
            Self::Docker => "verified Docker cache replay",
            Self::Host => "verified trusted-host cache replay",
            Self::ProjectedDocker(_) => "verified scoped Docker cache replay",
        }
    }
    fn projection(self) -> Option<ObjectId> {
        match self {
            Self::ProjectedDocker(id) => Some(id),
            _ => None,
        }
    }
}

impl RunStore {
    pub fn run_cached_docker(
        &self,
        plan: &PipelinePlan,
        materialize: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<RunReceipt> {
        let task = cacheable_docker_task(plan)?;
        let probe = tempfile::tempdir_in(self.root())?;
        let docker = Docker::local(probe.path())?;
        let key = action_key(plan, &docker, None)?;
        let c = self.connection()?;
        ensure(&c, CacheKind::Docker)?;
        if let Some((producer, artifact)) = lookup(&c, CacheKind::Docker, key, &task.name, plan)? {
            if self.verify_artifact(artifact).is_ok() {
                return self.replay_verified(plan, CacheKind::Docker, key, producer, artifact);
            }
        }
        let receipt = self.run_local_docker(plan, materialize)?;
        self.remember_verified(&c, CacheKind::Docker, key, &task.name, &receipt)?;
        Ok(receipt)
    }

    pub fn run_cached_projected_docker(
        &self,
        plan: &PipelinePlan,
        repo: &Repository,
    ) -> io::Result<RunReceipt> {
        let paths = projected_paths(plan)?;
        let proof = repo.scoped_inputs(plan.history, &paths)?;
        self.run_cached_projection(plan, proof.identity, |into| {
            repo.materialize_scoped_inputs(proof, into).map(|_| ())
        })
    }

    pub fn run_cached_projected_project_docker(
        &self,
        plan: &PipelinePlan,
        project: &Project,
    ) -> io::Result<RunReceipt> {
        let proof = project.scoped_project_inputs(plan.history, &projected_paths(plan)?)?;
        self.run_cached_projection(plan, proof.identity, |into| {
            project.materialize_scoped_project_inputs(proof, into)
        })
    }

    fn run_cached_projection(
        &self,
        plan: &PipelinePlan,
        projected: ObjectId,
        materialize: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<RunReceipt> {
        let task = cacheable_docker_task(plan)?;
        let kind = CacheKind::ProjectedDocker(projected);
        let probe = tempfile::tempdir_in(self.root())?;
        let docker = Docker::local(probe.path())?;
        let key = action_key(plan, &docker, Some(projected))?;
        let c = self.connection()?;
        ensure(&c, kind)?;
        if let Some((producer, artifact)) = lookup(&c, kind, key, &task.name, plan)? {
            if self.verify_artifact(artifact).is_ok() {
                return self.replay_verified(plan, kind, key, producer, artifact);
            }
        }
        let receipt = self.run_projected_docker(plan, projected, materialize)?;
        self.remember_verified(&c, kind, key, &task.name, &receipt)?;
        Ok(receipt)
    }

    pub fn run_cached_host_from_project(
        mut self,
        plan: &PipelinePlan,
        scope: &str,
        project: &crate::project::Project,
        donor: &crate::project::ReadOnlyProjectIdentity,
        materialize: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<RunReceipt> {
        if plan.definition.isolated_jobs.is_none() {
            return Err(invalid(
                "cross-Project reuse requires a pinned isolated host DAG",
            ));
        }
        self.set_host_cache_donor(project, donor)?;
        self.run_cached_host(plan, scope, materialize)
    }

    #[cfg(feature = "signing")]
    pub fn run_cached_host_from_capsule(
        self,
        plan: &PipelinePlan,
        scope: &str,
        destination: &Project,
        (producer_project, capsule, public_key): (Uuid, &Path, &Path),
        materialize: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<RunReceipt> {
        self.run_cached_host_from_capsules(
            plan,
            scope,
            destination,
            (producer_project, &[capsule.to_path_buf()], public_key),
            materialize,
        )
    }

    #[cfg(feature = "signing")]
    pub fn run_cached_host_from_capsules(
        mut self,
        plan: &PipelinePlan,
        scope: &str,
        destination: &Project,
        (producer_project, capsules, public_key): (Uuid, &[std::path::PathBuf], &Path),
        materialize: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<RunReceipt> {
        if plan.definition.isolated_jobs.is_none()
            || plan.definition.uses_oci()
            || self.root() != destination.info().root.join(".ravel-project/runtime")
            || destination.info().id == producer_project
            || self.cache_donor.is_some()
        {
            return Err(invalid(
                "portable cache reuse requires a different scoped Project and pinned isolated host DAG",
            ));
        }
        let key = crate::signing::read_public(public_key)?;
        self.cache_capsules = Some(crate::signing::ActionDonors::open(
            capsules,
            key,
            producer_project,
        )?);
        self.run_cached_host(plan, scope, materialize)
    }

    pub fn run_cached_host(
        &self,
        plan: &PipelinePlan,
        scope: &str,
        materialize: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<RunReceipt> {
        if scope.is_empty()
            || scope.len() > 96
            || !scope
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            return Err(invalid(
                "trusted-host toolchain scope must be a short non-secret label",
            ));
        }
        if plan.definition.isolated_jobs.is_some() {
            if !plan
                .definition
                .tasks
                .iter()
                .any(|task| task.deterministic_host_cache)
                || plan.definition.identity()? != plan.pipeline
                || plan.definition.order()? != plan.order
            {
                return Err(invalid(
                    "this pinned isolated DAG has no eligible trusted-host cache task",
                ));
            }
            return self.run_cached_isolated_host(plan, scope, materialize);
        }
        if plan.definition.tasks.len() != 1
            || !plan.definition.tasks[0].deterministic_host_cache
            || plan.definition.identity()? != plan.pipeline
            || plan.definition.order()? != plan.order
        {
            return Err(invalid(
                "this pinned pipeline did not declare an eligible trusted-host cache task",
            ));
        }
        let task = &plan.definition.tasks[0];
        let c = self.connection()?;
        let key = host_action_key(plan, scope)?;
        ensure(&c, CacheKind::Host)?;
        if let Some((producer, artifact)) = lookup(&c, CacheKind::Host, key, &task.name, plan)? {
            if self.verify_artifact(artifact).is_ok()
                && host_action_key(plan, scope).is_ok_and(|verified| verified == key)
            {
                return self.replay_verified(plan, CacheKind::Host, key, producer, artifact);
            }
        }
        let receipt = self.run_trusted_host(plan, materialize)?;
        if receipt.state == "succeeded"
            && host_action_key(plan, scope).is_ok_and(|current| current == key)
        {
            self.remember_verified(&c, CacheKind::Host, key, &task.name, &receipt)?;
        }
        Ok(receipt)
    }

    fn remember_verified(
        &self,
        c: &Connection,
        kind: CacheKind,
        key: ObjectId,
        task: &str,
        receipt: &RunReceipt,
    ) -> io::Result<()> {
        let verified_scope = match kind.projection() {
            Some(id) => {
                !receipt.full_coverage
                    && receipt.cache_of.is_none()
                    && receipt.projected_inputs.as_deref() == Some(id.to_string().as_str())
            }
            None => receipt.full_coverage,
        };
        if receipt.state != "succeeded" || !verified_scope {
            return Ok(());
        }
        let artifact = self
            .run_artifacts(receipt.id)?
            .into_iter()
            .find(|(name, _)| name == task)
            .ok_or_else(|| invalid("successful cacheable task did not capture its artifact"))?
            .1;
        let artifact: ObjectId = artifact.id.parse().map_err(io::Error::other)?;
        self.verify_artifact(artifact)?;
        c.execute(
            &format!("INSERT INTO {}(key,producer,task,artifact) VALUES(?1,?2,?3,?4)
            ON CONFLICT(key) DO UPDATE SET producer=excluded.producer,task=excluded.task,artifact=excluded.artifact", kind.table()),
            params![&key.0[..],receipt.id.to_string(),task,&artifact.0[..]],
        ).map_err(sql_error)?;
        Ok(())
    }

    fn replay_verified(
        &self,
        plan: &PipelinePlan,
        kind: CacheKind,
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
        if lookup(&tx, kind, key, name, plan)? != Some((producer, artifact)) {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "deterministic cache entry changed before replay",
            ));
        }
        let mut coverage = serde_json::json!({"cache_of":producer,"action_key":key.to_string()});
        if let Some(id) = kind.projection() {
            coverage["projected_inputs"] = id.to_string().into();
        }
        Self::insert_execution(&tx, run, plan, RunScope::Full, None)?;
        if tx.execute("UPDATE attempts SET state='succeeded',reason=?3 WHERE run=?1 AND task=?2 AND attempt=1 AND state='queued'",
            params![run.to_string(),name,kind.reason()]).map_err(sql_error)? != 1 {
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
                params![run.to_string(), coverage.to_string()],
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

fn cacheable_docker_task(plan: &PipelinePlan) -> io::Result<&Task> {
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
    Ok(task)
}

fn projected_paths(plan: &PipelinePlan) -> io::Result<Vec<crate::path::RepoPath>> {
    let task = cacheable_docker_task(plan)?;
    if task.inputs.is_empty() {
        return Err(invalid("scoped Docker cache requires declared input paths"));
    }
    task.inputs
        .iter()
        .map(|p| p.parse().map_err(io::Error::other))
        .collect()
}

fn host_action_key(plan: &PipelinePlan, scope: &str) -> io::Result<ObjectId> {
    const MAX_EXECUTABLE: u64 = 128 << 20;
    let executable = Path::new(&plan.definition.tasks[0].argv[0]);
    if !fs::metadata(executable)?.is_file() {
        return Err(invalid("trusted-host cache requires a regular executable"));
    }
    let mut file = fs::File::open(executable)?;
    let before = file.metadata()?;
    if !before.is_file() || before.len() == 0 || before.len() > MAX_EXECUTABLE {
        return Err(invalid(
            "trusted-host cache executable size is outside its fingerprint budget",
        ));
    }
    let handle = same_file::Handle::from_file(file.try_clone()?)?;
    let mut fingerprint = blake3::Hasher::new();
    let copied = io::copy(&mut (&mut file).take(before.len() + 1), &mut fingerprint)?;
    let after = file.metadata()?;
    if copied != before.len()
        || before.len() != after.len()
        || before.modified()? != after.modified()?
        || same_file::Handle::from_path(executable)? != handle
    {
        return Err(invalid(
            "trusted-host cache executable changed while fingerprinting",
        ));
    }
    let mut h = blake3::Hasher::new();
    h.update(b"RAVEL\0TRUSTED-HOST-ACTION\0v1\0");
    h.update(&plan.pipeline.0);
    h.update(&plan.content.0);
    h.update(&plan.config.0);
    h.update(fingerprint.finalize().as_bytes());
    h.update(&rustix::process::geteuid().as_raw().to_le_bytes());
    h.update(&rustix::process::getegid().as_raw().to_le_bytes());
    for value in [std::env::consts::OS, std::env::consts::ARCH, scope] {
        h.update(&(value.len() as u32).to_le_bytes());
        h.update(value.as_bytes());
    }
    Ok(ObjectId(*h.finalize().as_bytes()))
}

fn action_key(
    plan: &PipelinePlan,
    docker: &Docker,
    scoped: Option<ObjectId>,
) -> io::Result<ObjectId> {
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
    h.update(if scoped.is_some() {
        b"RAVEL\0VERIFIED-OCI-PROJECTION\0v1\0"
    } else {
        b"RAVEL\0VERIFIED-OCI-ACTION\0v1\0"
    });
    h.update(&plan.pipeline.0);
    h.update(&scoped.unwrap_or(plan.content).0);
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
fn ensure(c: &Connection, kind: CacheKind) -> io::Result<()> {
    c.execute_batch(&format!(
        "CREATE TABLE IF NOT EXISTS {}(
        key BLOB PRIMARY KEY CHECK(length(key)=32), producer TEXT NOT NULL REFERENCES runs(id),
        task TEXT NOT NULL, artifact BLOB NOT NULL CHECK(length(artifact)=32)
    ) WITHOUT ROWID, STRICT;",
        kind.table()
    ))
    .map_err(sql_error)
}
fn lookup(
    c: &Connection,
    kind: CacheKind,
    key: ObjectId,
    task: &str,
    plan: &PipelinePlan,
) -> io::Result<Option<(Uuid, ObjectId)>> {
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
    let b = c
        .query_row(
            &format!(
                "SELECT cache.producer,cache.artifact FROM {} cache
        JOIN runs ON runs.id=cache.producer
        JOIN artifact_provenance p ON p.run=cache.producer AND p.task=cache.task
            AND p.attempt=1 AND p.artifact=cache.artifact
        JOIN attempts a ON a.run=p.run AND a.task=p.task AND a.attempt=p.attempt
        WHERE cache.key=?1 AND cache.task=?2 AND a.state='succeeded'
          AND runs.state='succeeded' AND runs.impact IS ?3
          AND runs.pipeline=?4 AND runs.config=?5 AND (?6 IS NULL OR runs.content=?6)",
                kind.table()
            ),
            params![
                &key.0[..],
                task,
                kind.projection().map(|id| projected_scope(id).to_string()),
                &plan.pipeline.0[..],
                &plan.config.0[..],
                kind.projection().is_none().then_some(&plan.content.0[..])
            ],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?)),
        )
        .optional()
        .map_err(sql_error)?;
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
        ensure(&c, CacheKind::Docker).unwrap();
        let stale = store
            .replay_verified(&plan, CacheKind::Docker, key, producer.id, artifact)
            .unwrap_err();
        assert_eq!(stale.kind(), io::ErrorKind::WouldBlock);
        assert_eq!(store.recent(10).unwrap().len(), 1);
        c.execute(
            "INSERT INTO oci_action_cache VALUES(?1,?2,'build',?3)",
            params![&key.0[..], producer.id.to_string(), &artifact.0[..]],
        )
        .unwrap();
        let wrong_config = PipelinePlan {
            history: plan.history,
            content: plan.content,
            config: ObjectId([5; 32]),
            pipeline: plan.pipeline,
            order: plan.order.clone(),
            definition: plan.definition.clone(),
        };
        assert_eq!(
            store
                .replay_verified(&wrong_config, CacheKind::Docker, key, producer.id, artifact)
                .unwrap_err()
                .kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(store.recent(10).unwrap().len(), 1);
        c.execute_batch(
            "CREATE TRIGGER fixture_reject BEFORE INSERT ON artifact_provenance
            BEGIN SELECT RAISE(ABORT,'fixture cut'); END;",
        )
        .unwrap();
        assert!(
            store
                .replay_verified(&plan, CacheKind::Docker, key, producer.id, artifact)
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
            .replay_verified(&plan, CacheKind::Docker, key, producer.id, artifact)
            .unwrap();
        assert_eq!(replayed.state, "succeeded");
        assert_eq!(replayed.cache_of, Some(producer.id));
        assert!(!replayed.full_coverage);
        assert_eq!(store.run_artifacts(replayed.id).unwrap(), produced);
        assert!(!store.root().join(replayed.id.to_string()).exists());
    }
}
