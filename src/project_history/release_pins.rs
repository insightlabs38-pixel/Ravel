//! Reverse provenance from one exact native repository/Commit to recorded
//! Project deployments. Neither the runtime's live endpoints nor the original
//! repositories are opened to answer this metadata query.
use crate::{
    object::ObjectId,
    project::{METADATA, Project},
    project_release::ReleaseEvidence,
    repository::sql_error,
    run_store::RunStore,
    snapshots::read_snapshot,
};
use rusqlite::params;
use serde::Serialize;
use std::{collections::BTreeMap, fs, io};
use uuid::Uuid;

use super::{SnapshotGenerationEvidence, SnapshotServiceEvidence, invalid};

pub struct RolloutPinQuery {
    pub repository: Uuid,
    pub commit: ObjectId,
    pub after: Option<Uuid>,
    pub scan: usize,
    pub limit: usize,
    pub retained: bool,
}

#[derive(Debug, Serialize)]
pub struct RolloutPinPage {
    pub project: Uuid,
    pub repository: Uuid,
    pub commit: String,
    pub retained: bool,
    pub runtime_present: bool,
    pub scanned: usize,
    pub next: Option<Uuid>,
    pub matches: Vec<RolloutPinMatch>,
}

#[derive(Debug, Serialize)]
pub struct RolloutPinMatch {
    pub snapshot: String,
    pub components: Vec<Uuid>,
    #[serde(flatten)]
    pub generation: SnapshotGenerationEvidence,
}

impl Project {
    pub fn rollout_pin_evidence(&self, query: &RolloutPinQuery) -> io::Result<RolloutPinPage> {
        if query.repository.is_nil()
            || !(1..=4096).contains(&query.scan)
            || !(1..=256).contains(&query.limit)
        {
            return Err(invalid(
                "rollout pin evidence needs a repository and bounded positive page budgets",
            ));
        }
        let mut report = RolloutPinPage {
            project: self.info().id,
            repository: query.repository,
            commit: query.commit.to_string(),
            retained: query.retained,
            runtime_present: false,
            scanned: 0,
            next: None,
            matches: Vec::new(),
        };
        let metadata = self.info().root.join(METADATA);
        match fs::symlink_metadata(metadata.join("runtime")) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(report),
            Err(error) => return Err(error),
            Ok(meta) if !meta.is_dir() => {
                return Err(invalid("Project runtime must be an ordinary directory"));
            }
            Ok(_) => (),
        }
        let store = RunStore::open_read_only(&metadata)?;
        let mut db = store.connection()?;
        let runtime = db.transaction().map_err(sql_error)?;
        report.runtime_present = true;
        if !runtime.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='project_generations')",
            [], |row| row.get::<_, bool>(0),
        ).map_err(sql_error)? {
            return Ok(report);
        }
        let candidates = if query.retained {
            "SELECT id FROM project_generations WHERE id>?1 ORDER BY id LIMIT ?2"
        } else {
            "SELECT id FROM (
                SELECT desired AS id FROM project_rollouts WHERE desired>?1
                UNION
                SELECT serving AS id FROM project_rollouts WHERE serving>?1
             ) ORDER BY id LIMIT ?2"
        };
        let mut native = self.connection()?;
        let snapshots = native.transaction().map_err(sql_error)?;
        let mut statement = runtime
            .prepare(&format!(
                "WITH candidates AS MATERIALIZED ({candidates})
            SELECT c.id,g.rollout,g.release,r.desired,r.serving,
                CASE WHEN length(CAST(g.evidence AS BLOB))<=65536 THEN g.evidence ELSE NULL END
            FROM candidates c LEFT JOIN project_generations g ON g.id=c.id
            LEFT JOIN project_rollouts r ON r.name=g.rollout ORDER BY c.id"
            ))
            .map_err(sql_error)?;
        let mut rows = statement
            .query(params![
                query.after.map(|id| id.to_string()).unwrap_or_default(),
                query.scan + 1,
            ])
            .map_err(sql_error)?;
        let mut last = None;
        // Several generations often reference the same immutable Snapshot.
        // Cache only the small exact projection, inside these read transactions.
        let mut resolved = BTreeMap::<ObjectId, (ObjectId, Vec<Uuid>)>::new();
        while let Some(row) = rows.next().map_err(sql_error)? {
            if report.scanned == query.scan || report.matches.len() == query.limit {
                report.next = last;
                break;
            }
            let id: String = row.get(0).map_err(sql_error)?;
            let generation: Uuid = id.parse().map_err(io::Error::other)?;
            let rollout: String = row.get(1).map_err(sql_error)?;
            let release: String = row.get(2).map_err(sql_error)?;
            let desired: Option<String> = row.get(3).map_err(sql_error)?;
            let serving: Option<String> = row.get(4).map_err(sql_error)?;
            let raw: Option<String> = row.get(5).map_err(sql_error)?;
            let evidence: ReleaseEvidence = serde_json::from_str(
                raw.as_deref()
                    .ok_or_else(|| invalid("recorded release evidence exceeds its read bound"))?,
            )
            .map_err(io::Error::other)?;
            if id != generation.to_string()
                || evidence.schema != 1
                || evidence.project != report.project
                || evidence.identity()? != release
            {
                return Err(invalid(
                    "recorded generation evidence does not match its identity",
                ));
            }
            let snapshot_id: ObjectId = evidence.snapshot.parse().map_err(io::Error::other)?;
            if !resolved.contains_key(&snapshot_id) && resolved.len() == 64 {
                resolved.clear();
            }
            let (content, components) = match resolved.entry(snapshot_id) {
                std::collections::btree_map::Entry::Occupied(prior) => prior.into_mut(),
                std::collections::btree_map::Entry::Vacant(place) => {
                    let snapshot = read_snapshot(&snapshots, snapshot_id)?.ok_or_else(|| {
                        invalid("recorded generation Snapshot is not available locally")
                    })?;
                    let components = snapshot
                        .pins
                        .iter()
                        .filter(|pin| {
                            (pin.repository, pin.commit) == (query.repository, query.commit)
                        })
                        .map(|pin| pin.component)
                        .collect();
                    place.insert((snapshot.content, components))
                }
            };
            if snapshot_id.to_string() != evidence.snapshot
                || content.to_string() != evidence.content
            {
                return Err(invalid(
                    "recorded generation does not match the verified Snapshot",
                ));
            }
            report.scanned += 1;
            last = Some(generation);
            if !components.is_empty() {
                report.matches.push(RolloutPinMatch {
                    snapshot: evidence.snapshot,
                    components: components.clone(),
                    generation: SnapshotGenerationEvidence {
                        id: generation,
                        rollout,
                        release,
                        run: evidence.run,
                        desired: desired.as_deref() == Some(&id),
                        recorded_serving: serving.as_deref() == Some(&id),
                        services: evidence
                            .services
                            .into_iter()
                            .map(|service| SnapshotServiceEvidence {
                                name: service.name,
                                task: service.task,
                                artifact: service.artifact,
                            })
                            .collect(),
                    },
                });
            }
        }
        Ok(report)
    }
}
