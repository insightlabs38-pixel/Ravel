//! Verified action reuse for explicitly scoped isolated host tasks.
use crate::{
    artifacts::Artifact,
    isolated_tasks::DependencyOutput,
    object::ObjectId,
    pipeline::Task,
    repository::sql_error,
    run_store::{IsolatedCacheMiss as Miss, RunStore},
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::{
    fs,
    io::{self, Read},
    path::Path,
};
use uuid::Uuid;

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) struct CacheHit {
    producer: Uuid,
    artifact: ObjectId,
    donor_project: Option<Uuid>,
    capsule: Option<ObjectId>,
}

enum Evidence {
    Missing,
    Ambiguous,
    Exact(CacheHit),
}

pub(crate) fn ensure(db: &Connection) -> io::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS isolated_actions(
             sequence INTEGER PRIMARY KEY,
             action BLOB NOT NULL CHECK(length(action)=32), producer TEXT NOT NULL REFERENCES runs(id),
             task TEXT NOT NULL, artifact BLOB NOT NULL CHECK(length(artifact)=32),
             UNIQUE(action,producer,task)
         ) STRICT;
         CREATE INDEX IF NOT EXISTS isolated_actions_by_key ON isolated_actions(action,task,sequence);
         CREATE TABLE IF NOT EXISTS isolated_task_replays(
             run TEXT NOT NULL REFERENCES runs(id), task TEXT NOT NULL,
             producer TEXT NOT NULL REFERENCES runs(id), action BLOB NOT NULL CHECK(length(action)=32),
             PRIMARY KEY(run,task)
         ) WITHOUT ROWID, STRICT;
         CREATE TABLE IF NOT EXISTS external_isolated_task_replays(
             run TEXT NOT NULL REFERENCES runs(id), task TEXT NOT NULL, project TEXT NOT NULL,
             producer TEXT NOT NULL, action BLOB NOT NULL CHECK(length(action)=32),
             PRIMARY KEY(run,task)
         ) WITHOUT ROWID, STRICT;",
    ).map_err(sql_error)?;
    #[cfg(feature = "signing")]
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS signed_isolated_task_replays(
             run TEXT NOT NULL, task TEXT NOT NULL,
             statement BLOB NOT NULL CHECK(length(statement)=32), signer TEXT NOT NULL CHECK(length(signer)=64),
             PRIMARY KEY(run,task),
             FOREIGN KEY(run,task) REFERENCES external_isolated_task_replays(run,task)
         ) WITHOUT ROWID, STRICT;",
    ).map_err(sql_error)?;
    Ok(())
}

/// This is only an admission hint. It never authorizes a cache replay.
pub(crate) fn has_replay_candidate(store: &RunStore, db: &Connection) -> bool {
    #[cfg(feature = "signing")]
    if store.cache_capsules.is_some() {
        return true;
    }
    store.cache_donor.is_some()
        || db
            .query_row("SELECT EXISTS(SELECT 1 FROM isolated_actions)", [], |row| {
                row.get(0)
            })
            .unwrap_or(false)
}

pub(crate) fn action_key(
    task: &Task,
    input: ObjectId,
    outputs: &[DependencyOutput],
    policy: ObjectId,
    scope: &str,
) -> io::Result<ObjectId> {
    evaluate_action(task, input, outputs, policy, scope, false).map(|(id, _)| id)
}

pub(crate) type Basis = [u8; 6 * 32];
pub(crate) type MissObservation<'a> = (&'a str, Miss, Option<Box<Basis>>);

pub(crate) fn evaluate_action(
    task: &Task,
    input: ObjectId,
    outputs: &[DependencyOutput],
    policy: ObjectId,
    scope: &str,
    observe: bool,
) -> io::Result<(ObjectId, Option<Box<Basis>>)> {
    let executable = fingerprint(Path::new(&task.argv[0]))?;
    let definition = serde_json::to_vec(task).map_err(io::Error::other)?;
    let mut hash = blake3::Hasher::new();
    hash.update(b"RAVEL\0ISOLATED-HOST-ACTION\0v1\0");
    hash.update(&input.0);
    hash.update(&policy.0);
    hash.update(&executable.0);
    let uid = rustix::process::geteuid().as_raw().to_le_bytes();
    let gid = rustix::process::getegid().as_raw().to_le_bytes();
    hash.update(&uid);
    hash.update(&gid);
    for value in [
        std::env::consts::OS.as_bytes(),
        std::env::consts::ARCH.as_bytes(),
        scope.as_bytes(),
        &definition,
    ] {
        field(&mut hash, value);
    }
    let mut deps = observe.then(blake3::Hasher::new);
    let count = (outputs.len() as u32).to_le_bytes();
    hash.update(&count);
    if let Some(dd) = &mut deps {
        dd.update(&count);
    }
    for item in outputs {
        let directory = item.directory.as_deref().unwrap_or("").as_bytes();
        field(&mut hash, directory);
        let id: ObjectId = item.artifact.id.parse().map_err(io::Error::other)?;
        hash.update(&id.0);
        if let Some(dd) = &mut deps {
            field(dd, directory);
            dd.update(&id.0);
        }
    }
    let basis = deps.map(|dd| {
        let mut host = blake3::Hasher::new();
        host.update(&uid);
        host.update(&gid);
        for value in [std::env::consts::OS, std::env::consts::ARCH, scope] {
            field(&mut host, value.as_bytes());
        }
        let mut basis = Box::new([0u8; 6 * 32]);
        for (chunk, digest) in basis.chunks_exact_mut(32).zip([
            input.0,
            policy.0,
            executable.0,
            *blake3::hash(&definition).as_bytes(),
            *dd.finalize().as_bytes(),
            *host.finalize().as_bytes(),
        ]) {
            chunk.copy_from_slice(&digest);
        }
        basis
    });
    Ok((ObjectId(*hash.finalize().as_bytes()), basis))
}

fn field(hash: &mut blake3::Hasher, value: &[u8]) {
    hash.update(&(value.len() as u64).to_le_bytes());
    hash.update(value);
}

fn fingerprint(executable: &Path) -> io::Result<ObjectId> {
    const MAX_EXECUTABLE: u64 = 128 << 20;
    if !executable.is_absolute() || !fs::metadata(executable)?.is_file() {
        return Err(invalid(
            "isolated cache needs a regular absolute executable",
        ));
    }
    let mut file = fs::File::open(executable)?;
    let before = file.metadata()?;
    if !before.is_file() || before.len() == 0 || before.len() > MAX_EXECUTABLE {
        return Err(invalid(
            "isolated cache executable exceeds fingerprint budget",
        ));
    }
    let open = same_file::Handle::from_file(file.try_clone()?)?;
    let mut hash = blake3::Hasher::new();
    let copied = io::copy(&mut (&mut file).take(before.len() + 1), &mut hash)?;
    let after = file.metadata()?;
    if copied != before.len()
        || before.len() != after.len()
        || before.modified()? != after.modified()?
        || same_file::Handle::from_path(executable)? != open
    {
        return Err(invalid(
            "isolated cache executable changed while fingerprinting",
        ));
    }
    Ok(ObjectId(*hash.finalize().as_bytes()))
}

pub(crate) enum Lookup {
    Reusable(CacheHit, Artifact),
    NotReused(Miss),
}

pub(crate) fn lookup(store: &RunStore, key: ObjectId, task: &str) -> io::Result<Lookup> {
    let local = local_evidence(store, key, task)?;
    #[cfg(feature = "signing")]
    match store
        .cache_capsules
        .as_ref()
        .map(|capsules| capsules.evidence(task, key))
    {
        Some(crate::signing::CapsuleEvidence::Ambiguous) => {
            return Ok(Lookup::NotReused(Miss::ConflictingEvidence));
        }
        Some(crate::signing::CapsuleEvidence::Exact(source)) => match &local {
            Evidence::Ambiguous => return Ok(Lookup::NotReused(Miss::ConflictingEvidence)),
            Evidence::Exact(here) if here.artifact != source.artifact => {
                return Ok(Lookup::NotReused(Miss::ConflictingEvidence));
            }
            Evidence::Missing => {
                return Ok(match source.import(store) {
                    Ok(manifest) => Lookup::Reusable(
                        CacheHit {
                            producer: source.run,
                            artifact: source.artifact,
                            donor_project: Some(source.scope),
                            capsule: Some(source.proof),
                        },
                        manifest,
                    ),
                    Err(_) => Lookup::NotReused(Miss::UnverifiedArtifact),
                });
            }
            Evidence::Exact(_) => (),
        },
        Some(crate::signing::CapsuleEvidence::Missing) | None => (),
    }
    let remote = store
        .cache_donor
        .as_ref()
        .map(|(_, other)| local_evidence(other, key, task));
    Ok(match (local, remote) {
        (Evidence::Ambiguous, _) | (_, Some(Ok(Evidence::Ambiguous))) => {
            Lookup::NotReused(Miss::ConflictingEvidence)
        }
        (Evidence::Exact(here), Some(Ok(Evidence::Exact(there))))
            if here.artifact != there.artifact =>
        {
            Lookup::NotReused(Miss::ConflictingEvidence)
        }
        (Evidence::Exact(here), _) => match store.verify_artifact(here.artifact) {
            Ok(proof) => Lookup::Reusable(here, proof),
            Err(_) => Lookup::NotReused(Miss::UnverifiedArtifact),
        },
        (Evidence::Missing, Some(Ok(Evidence::Exact(mut hit)))) => {
            let Some((project, donor)) = &store.cache_donor else {
                return Ok(Lookup::NotReused(Miss::DonorUnavailable));
            };
            let Ok(artifact) = donor.artifact(hit.artifact) else {
                return Ok(Lookup::NotReused(Miss::UnverifiedArtifact));
            };
            if store.import_cache_artifact(donor, &artifact).is_err() {
                return Ok(Lookup::NotReused(Miss::UnverifiedArtifact));
            }
            hit.donor_project = Some(*project);
            Lookup::Reusable(hit, artifact)
        }
        (Evidence::Missing, Some(Err(_))) => Lookup::NotReused(Miss::DonorUnavailable),
        _ => Lookup::NotReused(Miss::NoMatchingEvidence),
    })
}

pub(crate) fn record_misses(
    db: &mut Connection,
    id: Uuid,
    observations: &[MissObservation<'_>],
) -> io::Result<()> {
    if observations.is_empty() {
        return Ok(());
    }
    // This is the scheduler's final use of this connection. Do not
    // delay the authoritative Run result behind a diagnostic write.
    db.busy_timeout(std::time::Duration::ZERO)
        .map_err(sql_error)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sql_error)?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS isolated_cache_misses(
             run TEXT NOT NULL REFERENCES runs(id), task TEXT NOT NULL, reason TEXT NOT NULL,
             PRIMARY KEY(run,task)
         ) WITHOUT ROWID, STRICT;",
    )
    .map_err(sql_error)?;
    {
        let mut insert = tx
            .prepare("INSERT INTO isolated_cache_misses(run,task,reason) VALUES(?1,?2,?3)")
            .map_err(sql_error)?;
        let run = id.to_string();
        for (task, reason, _) in observations {
            insert
                .execute(params![&run, task, reason.code()])
                .map_err(sql_error)?;
        }
    }
    if observations.iter().any(|(_, _, basis)| basis.is_some()) {
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS isolated_cache_basis_v1(
                run TEXT NOT NULL, task TEXT NOT NULL,
                basis BLOB NOT NULL CHECK(length(basis)=192),
                PRIMARY KEY(run,task),
                FOREIGN KEY(run,task) REFERENCES isolated_cache_misses(run,task)
             ) WITHOUT ROWID, STRICT;",
        )
        .map_err(sql_error)?;
        let mut insert = tx
            .prepare("INSERT INTO isolated_cache_basis_v1(run,task,basis) VALUES(?1,?2,?3)")
            .map_err(sql_error)?;
        let run = id.to_string();
        for (task, _, basis) in observations {
            if let Some(basis) = basis {
                insert
                    .execute(params![&run, task, &basis[..]])
                    .map_err(sql_error)?;
            }
        }
    }
    tx.commit().map_err(sql_error)
}

fn local_evidence(store: &RunStore, key: ObjectId, task: &str) -> io::Result<Evidence> {
    let db = store.connection()?;
    let present: bool = db.query_row(
        "SELECT COUNT(*)=2 FROM sqlite_schema WHERE name IN ('artifact_provenance','isolated_actions') AND type='table'",
        [],
        |row| row.get(0),
    ).map_err(sql_error)?;
    if !present {
        return Ok(Evidence::Missing);
    }
    // A terminal sibling failure does not erase this task's fresh success.
    // Exact action identity, artifact provenance, and conflict checks remain.
    // If an allegedly deterministic action produced conflicting outputs,
    // neither output becomes authority for a later task.
    let mut query=db.prepare(
        "SELECT MIN(a.producer),a.artifact FROM isolated_actions a
         JOIN runs r ON a.producer=r.id
         JOIN attempts t ON t.run=a.producer AND t.task=a.task AND t.attempt=1
         JOIN artifact_provenance p ON p.run=a.producer AND p.task=a.task AND p.attempt=1 AND p.artifact=a.artifact
         WHERE a.action=?1 AND a.task=?2 AND r.state IN ('succeeded','failed')
           AND t.state='succeeded' AND t.exit_code=0
         GROUP BY a.artifact LIMIT 2",
    ).map_err(sql_error)?;
    let mut rows = query.query(params![&key.0[..], task]).map_err(sql_error)?;
    let Some(row) = rows.next().map_err(sql_error)? else {
        return Ok(Evidence::Missing);
    };
    let producer: Uuid = row
        .get::<_, String>(0)
        .map_err(sql_error)?
        .parse()
        .map_err(io::Error::other)?;
    let artifact = ObjectId(
        row.get::<_, Vec<u8>>(1)
            .map_err(sql_error)?
            .try_into()
            .map_err(|_| invalid("invalid isolated cache artifact identity"))?,
    );
    if rows.next().map_err(sql_error)?.is_some() {
        return Ok(Evidence::Ambiguous);
    }
    Ok(Evidence::Exact(CacheHit {
        producer,
        artifact,
        donor_project: None,
        capsule: None,
    }))
}

#[cfg(feature = "signing")]
pub(crate) fn fresh_action_id(
    store: &RunStore,
    run: Uuid,
    task: &str,
    artifact: ObjectId,
) -> io::Result<ObjectId> {
    let db = store.connection()?;
    let present: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='isolated_actions' AND type='table')",
        [], |row| row.get(0),
    ).map_err(sql_error)?;
    if !present {
        return Err(invalid("Run has no exact fresh isolated cache action"));
    }
    let mut query = db
        .prepare(
            "SELECT a.action FROM isolated_actions a
         JOIN runs r ON a.producer=r.id
         JOIN attempts t ON a.producer=t.run AND a.task=t.task AND t.attempt=1
         JOIN artifact_provenance p ON a.producer=p.run AND a.task=p.task AND p.attempt=1
         WHERE a.producer=?1 AND a.task=?2 AND a.artifact=?3 AND a.artifact=p.artifact
           AND r.state='succeeded' AND t.state='succeeded' AND t.exit_code=0
         LIMIT 2",
        )
        .map_err(sql_error)?;
    let rows = query
        .query_map(params![run.to_string(), task, &artifact.0[..]], |r| {
            r.get::<_, Vec<u8>>(0)
        })
        .map_err(sql_error)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(sql_error)?;
    let [raw] = rows.as_slice() else {
        return Err(invalid(
            "Run has no unique exact fresh isolated cache action",
        ));
    };
    let action = ObjectId(
        raw.as_slice()
            .try_into()
            .map_err(|_| invalid("invalid certified action ID"))?,
    );
    match local_evidence(store, action, task)? {
        Evidence::Exact(hit) if hit.artifact == artifact => Ok(action),
        _ => Err(invalid(
            "isolated cache action has ambiguous output evidence",
        )),
    }
}

pub(crate) fn remember(
    db: &Connection,
    run: Uuid,
    task: &str,
    key: ObjectId,
    artifact: &Artifact,
) -> io::Result<()> {
    let artifact: ObjectId = artifact.id.parse().map_err(io::Error::other)?;
    db.execute(
        "INSERT INTO isolated_actions(action,producer,task,artifact) VALUES(?1,?2,?3,?4)",
        params![&key.0[..], run.to_string(), task, &artifact.0[..]],
    )
    .map_err(sql_error)?;
    Ok(())
}

pub(crate) fn replay(
    store: &RunStore,
    run: Uuid,
    task: &str,
    key: ObjectId,
    hit: CacheHit,
) -> io::Result<()> {
    if let Some(proof) = hit.capsule {
        #[cfg(not(feature = "signing"))]
        {
            let _ = proof;
            return Err(evidence_changed());
        }
        #[cfg(feature = "signing")]
        if !matches!(store.cache_capsules.as_ref().map(|set| set.evidence(task, key)),
            Some(crate::signing::CapsuleEvidence::Exact(source))
            if source.proof == proof && Some(source.scope) == hit.donor_project
                && source.run == hit.producer && source.artifact == hit.artifact)
        {
            return Err(evidence_changed());
        }
    } else if let Some(project) = hit.donor_project {
        let current = store
            .cache_donor
            .as_ref()
            .filter(|(source, _)| *source == project)
            .and_then(|(_, source)| local_evidence(source, key, task).ok());
        if !matches!(current, Some(Evidence::Exact(prior)) if prior.producer == hit.producer && prior.artifact == hit.artifact)
        {
            return Err(evidence_changed());
        }
    }
    if hit.donor_project.is_none() {
        #[cfg(feature = "signing")]
        match store
            .cache_capsules
            .as_ref()
            .map(|set| set.evidence(task, key))
        {
            Some(crate::signing::CapsuleEvidence::Ambiguous) => return Err(evidence_changed()),
            Some(crate::signing::CapsuleEvidence::Exact(source))
                if source.artifact != hit.artifact =>
            {
                return Err(evidence_changed());
            }
            _ => (),
        }
        if let Some((_, donor)) = &store.cache_donor {
            match local_evidence(donor, key, task) {
                Ok(Evidence::Ambiguous) => return Err(evidence_changed()),
                Ok(Evidence::Exact(other)) if other.artifact != hit.artifact => {
                    return Err(evidence_changed());
                }
                _ => (),
            }
        }
    }
    let mut db = store.connection()?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sql_error)?;
    let valid:Option<i64>=tx.query_row(
        "SELECT a.sequence FROM isolated_actions a
         JOIN runs r ON a.producer=r.id
         JOIN attempts t ON t.run=a.producer AND t.task=a.task AND t.attempt=1
         JOIN artifact_provenance p ON p.run=a.producer AND p.task=a.task AND p.attempt=1 AND p.artifact=a.artifact
         WHERE a.action=?1 AND a.task=?2 AND a.producer=?3 AND a.artifact=?4
           AND r.state IN ('succeeded','failed') AND t.state='succeeded' AND t.exit_code=0",
        params![&key.0[..],task,hit.producer.to_string(),&hit.artifact.0[..]],
        |row|row.get(0),
    ).optional().map_err(sql_error)?;
    let ambiguous: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM isolated_actions a
         JOIN runs r ON a.producer=r.id
         JOIN attempts t ON t.run=a.producer AND t.task=a.task AND t.attempt=1
         WHERE a.action=?1 AND a.task=?2 AND a.artifact!=?3 AND r.state IN ('succeeded','failed')
           AND t.state='succeeded' AND t.exit_code=0)",
            params![&key.0[..], task, &hit.artifact.0[..]],
            |row| row.get(0),
        )
        .map_err(sql_error)?;
    if (hit.donor_project.is_none() && valid.is_none()) || ambiguous {
        return Err(evidence_changed());
    }
    if tx
        .execute(
            "UPDATE attempts SET state='succeeded',reason='verified isolated host task replay'
         WHERE run=?1 AND task=?2 AND attempt=1 AND state='running'",
            params![run.to_string(), task],
        )
        .map_err(sql_error)?
        != 1
    {
        return Err(invalid("isolated attempt changed before cache replay"));
    }
    tx.execute(
        "INSERT INTO artifact_provenance VALUES(?1,?2,1,?3)",
        params![run.to_string(), task, &hit.artifact.0[..]],
    )
    .map_err(sql_error)?;
    if let Some(project) = hit.donor_project {
        tx.execute(
            "INSERT INTO external_isolated_task_replays VALUES(?1,?2,?3,?4,?5)",
            params![
                run.to_string(),
                task,
                project.to_string(),
                hit.producer.to_string(),
                &key.0[..]
            ],
        )
        .map_err(sql_error)?;
        #[cfg(feature = "signing")]
        if let Some(proof) = hit.capsule {
            let Some(crate::signing::CapsuleEvidence::Exact(source)) = store
                .cache_capsules
                .as_ref()
                .map(|set| set.evidence(task, key))
            else {
                return Err(evidence_changed());
            };
            tx.execute(
                "INSERT INTO signed_isolated_task_replays VALUES(?1,?2,?3,?4)",
                params![run.to_string(), task, &proof.0[..], source.signer],
            )
            .map_err(sql_error)?;
        }
    } else {
        tx.execute(
            "INSERT INTO isolated_task_replays VALUES(?1,?2,?3,?4)",
            params![run.to_string(), task, hit.producer.to_string(), &key.0[..]],
        )
        .map_err(sql_error)?;
    }
    if tx.execute(
        "UPDATE runs SET impact=?2 WHERE id=?1 AND state='running' AND (impact IS NULL OR impact=?2)",
        params![run.to_string(),r#"{"isolated_task_replays":true}"#],
    ).map_err(sql_error)?!=1 {
        return Err(invalid("isolated Run changed before task replay receipt"));
    }
    tx.commit().map_err(sql_error)
}

fn evidence_changed() -> io::Error {
    io::Error::new(
        io::ErrorKind::WouldBlock,
        "isolated cache evidence changed before replay",
    )
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod diagnostic_tests {
    use super::*;

    #[test]
    fn cache_diagnostics_do_not_wait_for_an_unrelated_writer() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("test.sqlite");
        let mut main = Connection::open(&path).unwrap();
        main.execute_batch("CREATE TABLE runs(id TEXT PRIMARY KEY);")
            .unwrap();
        ensure(&main).unwrap();
        let id = Uuid::new_v4();
        main.execute("INSERT INTO runs VALUES(?1)", [id.to_string()])
            .unwrap();
        let mut competing = Connection::open(&path).unwrap();
        let held = competing
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        // Even a long existing connection timeout must not delay Run status.
        main.busy_timeout(std::time::Duration::from_secs(25))
            .unwrap();
        let start = std::time::Instant::now();
        assert!(
            record_misses(
                &mut main,
                id,
                &[("compile", Miss::NoMatchingEvidence, None)]
            )
            .is_err()
        );
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
        drop(held);
        record_misses(
            &mut main,
            id,
            &[("compile", Miss::NoMatchingEvidence, None)],
        )
        .unwrap();
        let saved: String = main
            .query_row(
                "SELECT reason FROM isolated_cache_misses WHERE task='compile'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(saved, "no_matching_evidence");
    }
}
