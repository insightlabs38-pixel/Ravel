//! Reverse links from exact artifact content into immutable Project evidence.
use crate::{
    artifacts::decode_record,
    object::ObjectId,
    project::{METADATA, Project},
    project_release::ReleaseEvidence,
    repository::{database_read_only, sql_error},
    run_store::{RunStore, version},
    snapshots::{load_manifest, read_snapshot},
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use std::{collections::BTreeMap, io};
use uuid::Uuid;

const ROLLOUT_SCAN: usize = 4096;

#[derive(Debug, Serialize)]
pub struct ArtifactLineage {
    pub artifact: String,
    pub files: usize,
    pub runs: Vec<ArtifactRunLink>,
    pub sources: Vec<ArtifactSource>,
    pub generations: Vec<ArtifactGenerationLink>,
    pub more_run_links: bool,
    pub more_generation_rows: bool,
    pub retention_pins: Vec<String>,
    pub more_retention_pins: bool,
    pub scanned_retained_history: bool,
}
#[derive(Debug, Serialize)]
pub struct ArtifactRunLink {
    pub run: Uuid,
    pub task: String,
    pub attempt: u32,
    pub run_state: String,
    pub full_coverage: bool,
    pub history: String,
    pub pipeline: String,
    pub reuse: Option<ArtifactReuse>,
}
#[derive(Clone, Debug, Serialize)]
pub struct ArtifactReuse {
    pub producer: Uuid,
    pub producer_project: Option<Uuid>,
    pub action: Option<String>,
}
#[derive(Debug, Serialize)]
pub struct ArtifactGenerationLink {
    pub rollout: String,
    pub generation: Uuid,
    pub release: String,
    pub snapshot: String,
    pub run: Uuid,
    pub service: String,
    pub task: String,
    pub attempt: u32,
    pub desired: bool,
    pub recorded_serving: bool,
}
#[derive(Debug, Serialize)]
pub struct ArtifactSource {
    pub history: String,
    pub content: String,
    pub recorded_snapshot: bool,
    pub pins: Vec<ArtifactPin>,
    pub change_sets: Vec<ArtifactChangeSet>,
    pub more_change_sets: bool,
    pub queue_intents: Vec<ArtifactQueueIntent>,
    pub more_queue_intents: bool,
}
#[derive(Debug, Serialize)]
pub struct ArtifactQueueIntent {
    pub operation: Uuid,
    pub phase: &'static str,
    pub proof: crate::change_sets::QueuePreparation,
}
#[derive(Debug, Serialize)]
pub struct ArtifactChangeSet {
    pub id: Uuid,
    pub name: String,
    pub selection: String,
    pub phase: crate::change_sets::SetPhase,
    pub members: Vec<ArtifactChangeMember>,
}
#[derive(Debug, Serialize)]
pub struct ArtifactChangeMember {
    pub component: Uuid,
    pub change: Uuid,
    pub revision: String,
}
#[derive(Debug, Serialize)]
pub struct ArtifactPin {
    pub component: String,
    pub repository: Uuid,
    pub commit: String,
}

impl Project {
    /// Inspect metadata only; this cannot authorize replay, release, or deletion.
    pub fn artifact_lineage(
        &self,
        id: ObjectId,
        limit: usize,
        history: bool,
    ) -> io::Result<ArtifactLineage> {
        if !(1..=256).contains(&limit) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "artifact lineage needs a 1–256 row limit",
            ));
        }
        let metadata = self.info().root.join(METADATA);
        let store = RunStore::open_read_only(&metadata)?;
        let mut c = store.connection()?;
        let runtime = c.transaction().map_err(sql_error)?;
        let RuntimeLinks {
            files,
            runs,
            source_ids,
            more_run_links,
        } = runtime_links(&runtime, id, limit)?;
        let (retention_pins, more_retention_pins) = retention_pins(&runtime, id, limit)?;
        let (generations, more_generation_rows) =
            generation_links(&runtime, self.info().id, id, history, limit)?;
        let mut project = database_read_only(&metadata)?;
        let tx = project.transaction().map_err(sql_error)?;
        let sources = source_ids
            .into_iter()
            .map(|(history, content)| {
                let id = history.parse().map_err(io::Error::other)?;
                let record = read_snapshot(&tx, id)?;
                let pins = if let Some(snapshot) = &record {
                    if snapshot.project != self.info().id || snapshot.content.to_string() != content
                    {
                        return Err(invalid(
                            "retained artifact Run has mismatched Project source",
                        ));
                    }
                    let model = load_manifest(&tx, snapshot.manifest)?;
                    snapshot
                        .pins
                        .iter()
                        .zip(model.manifest.components)
                        .map(|(pin, member)| ArtifactPin {
                            component: member.name,
                            repository: pin.repository,
                            commit: pin.commit.to_string(),
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                let (change_sets, more_change_sets) = related_sets(&tx, self.info().id, id)?;
                let (queue_intents, more_queue_intents) = related_queues(&tx, id)?;
                Ok(ArtifactSource {
                    history,
                    content,
                    recorded_snapshot: record.is_some(),
                    pins,
                    change_sets,
                    more_change_sets,
                    queue_intents,
                    more_queue_intents,
                })
            })
            .collect::<io::Result<_>>()?;
        Ok(ArtifactLineage {
            artifact: id.to_string(),
            files,
            runs,
            sources,
            generations,
            more_run_links,
            more_generation_rows,
            retention_pins,
            more_retention_pins,
            scanned_retained_history: history,
        })
    }
}

struct RuntimeLinks {
    files: usize,
    runs: Vec<ArtifactRunLink>,
    source_ids: BTreeMap<String, String>,
    more_run_links: bool,
}

fn runtime_links(runtime: &Connection, id: ObjectId, limit: usize) -> io::Result<RuntimeLinks> {
    let schema = version(runtime)?;
    // A missing manifest is not equivalent to a never-used artifact.
    if !table(runtime, "artifacts")? {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "artifact store has no retained manifest",
        ));
    }
    let text: Option<String> = runtime
        .query_row(
            "SELECT CASE WHEN length(CAST(manifest AS BLOB)) <= 2097152 THEN manifest END FROM artifacts WHERE id=?1",
            [&id.0[..]],
            |row| row.get(0),
        )
        .optional()
        .map_err(sql_error)?
        .ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "artifact manifest is unavailable")
        })?;
    let files = decode_record(
        id,
        text.as_deref()
            .ok_or_else(|| invalid("artifact manifest exceeds its byte limit"))?,
    )?
    .entries
    .len();
    let has_order = table(runtime, "ordered_runs")?;
    let ordered = if has_order {
        "SELECT p.run,p.task,p.attempt FROM artifact_provenance p
         LEFT JOIN ordered_runs o ON o.run=p.run WHERE p.artifact=?1
         ORDER BY o.sequence DESC,p.run,p.task,p.attempt LIMIT ?2"
    } else {
        "SELECT p.run,p.task,p.attempt FROM artifact_provenance p
         WHERE p.artifact=?1 ORDER BY p.run,p.task,p.attempt LIMIT ?2"
    };
    let mut q = runtime.prepare(ordered).map_err(sql_error)?;
    let links = q
        .query_map(params![&id.0[..], limit + 1], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, u32>(2)?,
            ))
        })
        .map_err(sql_error)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(sql_error)?;
    let more_run_links = links.len() > limit;
    let mut receipts = BTreeMap::new();
    let mut source_ids = BTreeMap::new();
    let mut runs = Vec::with_capacity(links.len().min(limit));
    for (run, task, attempt) in links.into_iter().take(limit) {
        let id: Uuid = run.parse().map_err(io::Error::other)?;
        let receipt = match receipts.entry(id) {
            std::collections::btree_map::Entry::Occupied(item) => item.into_mut(),
            std::collections::btree_map::Entry::Vacant(item) => {
                item.insert(RunStore::receipt_in(runtime, schema, id)?)
            }
        };
        if !receipt
            .attempts
            .iter()
            .any(|r| r.task == task && r.attempt == attempt && r.state == "succeeded")
        {
            return Err(invalid("artifact link lacks a successful exact attempt"));
        }
        let reuse = receipt
            .task_replays
            .iter()
            .find(|r| r.task == task)
            .map(|r| ArtifactReuse {
                producer: r.producer,
                producer_project: r.producer_project,
                action: Some(r.action.clone()),
            })
            .or_else(|| {
                receipt.cache_of.map(|id| ArtifactReuse {
                    producer: id,
                    producer_project: None,
                    action: None,
                })
            });
        if source_ids
            .insert(receipt.history.clone(), receipt.content.clone())
            .is_some_and(|content| content != receipt.content)
        {
            return Err(invalid("artifact Runs disagree on one source identity"));
        }
        runs.push(ArtifactRunLink {
            run: id,
            task,
            attempt,
            run_state: receipt.state.clone(),
            full_coverage: receipt.full_coverage,
            history: receipt.history.clone(),
            pipeline: receipt.pipeline.clone(),
            reuse,
        });
    }
    Ok(RuntimeLinks {
        files,
        runs,
        source_ids,
        more_run_links,
    })
}

fn retention_pins(c: &Connection, id: ObjectId, limit: usize) -> io::Result<(Vec<String>, bool)> {
    if !table(c, "artifact_retention_pins")? {
        return Ok((Vec::new(), false));
    }
    let mut q = c
        .prepare(
            "SELECT name FROM artifact_retention_pins WHERE artifact=?1 ORDER BY name LIMIT ?2",
        )
        .map_err(sql_error)?;
    let mut pins = q
        .query_map(params![&id.0[..], limit + 1], |row| row.get(0))
        .map_err(sql_error)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(sql_error)?;
    let more = pins.len() > limit;
    pins.truncate(limit);
    Ok((pins, more))
}

#[derive(Debug, Serialize)]
pub struct StandaloneArtifactLineage {
    pub artifact: String,
    pub files: usize,
    pub runs: Vec<ArtifactRunLink>,
    pub generations: Vec<StandaloneGenerationLink>,
    pub retention_pins: Vec<String>,
    pub more_run_links: bool,
    pub more_generation_rows: bool,
    pub more_retention_pins: bool,
    pub scanned_retained_history: bool,
}

#[derive(Debug, Serialize)]
pub struct StandaloneGenerationLink {
    pub kind: &'static str,
    pub lane: String,
    pub generation: Uuid,
    pub run: Uuid,
    pub task: String,
    pub desired: bool,
    pub recorded_serving: bool,
    pub recorded_last_healthy: bool,
}

impl RunStore {
    /// Inspect recorded native Runtime provenance in one read transaction.
    /// Neither reachable bytes nor a live listener are implied by its records.
    pub fn standalone_artifact_lineage(
        &self,
        id: ObjectId,
        limit: usize,
        history: bool,
    ) -> io::Result<StandaloneArtifactLineage> {
        if !(1..=256).contains(&limit) {
            return Err(invalid("artifact lineage needs a 1–256 row limit"));
        }
        let mut db = self.connection()?;
        let runtime = db.transaction().map_err(sql_error)?;
        let RuntimeLinks {
            files,
            runs,
            more_run_links,
            ..
        } = runtime_links(&runtime, id, limit)?;
        let (retention_pins, more_retention_pins) = retention_pins(&runtime, id, limit)?;
        let mut generations = Vec::new();
        if table(&runtime, "static_generations")? {
            standalone_generations(
                &runtime,
                "static",
                params![&id.0[..], history, limit + 1],
                "SELECT d.name,g.id,g.run,g.task,g.id IS d.desired,g.id IS d.serving,0
                 FROM static_generations g JOIN deployments d ON d.name=g.deployment
                 WHERE g.artifact=?1 AND (?2 OR g.id=d.desired OR g.id=d.serving)
                 ORDER BY d.name,g.id LIMIT ?3",
                &mut generations,
            )?;
        }
        if generations.len() <= limit && table(&runtime, "backend_generations")? {
            standalone_generations(&runtime, "backend",
                params![id.to_string(), history, limit + 1 - generations.len()],
                "SELECT d.name,g.id,g.run,g.task,g.id IS d.desired,g.id IS d.serving,g.id IS d.last_healthy
                 FROM backend_generations g JOIN backend_services d ON d.id=g.backend
                 WHERE g.artifact=?1 AND (?2 OR g.id=d.desired OR g.id=d.serving OR g.id=d.last_healthy)
                 ORDER BY d.name,g.id LIMIT ?3", &mut generations)?;
        }
        let more_generation_rows = generations.len() > limit;
        generations.truncate(limit);
        Ok(StandaloneArtifactLineage {
            artifact: id.to_string(),
            files,
            runs,
            generations,
            retention_pins,
            more_run_links,
            more_generation_rows,
            more_retention_pins,
            scanned_retained_history: history,
        })
    }
}

fn standalone_generations(
    db: &Connection,
    kind: &'static str,
    params: impl rusqlite::Params,
    sql: &str,
    found: &mut Vec<StandaloneGenerationLink>,
) -> io::Result<()> {
    let mut q = db.prepare(sql).map_err(sql_error)?;
    let mut rows = q.query(params).map_err(sql_error)?;
    while let Some(row) = rows.next().map_err(sql_error)? {
        found.push(StandaloneGenerationLink {
            kind,
            lane: row.get(0).map_err(sql_error)?,
            generation: row
                .get::<_, String>(1)
                .map_err(sql_error)?
                .parse()
                .map_err(io::Error::other)?,
            run: row
                .get::<_, String>(2)
                .map_err(sql_error)?
                .parse()
                .map_err(io::Error::other)?,
            task: row.get(3).map_err(sql_error)?,
            desired: row.get(4).map_err(sql_error)?,
            recorded_serving: row.get(5).map_err(sql_error)?,
            recorded_last_healthy: row.get(6).map_err(sql_error)?,
        });
    }
    Ok(())
}

fn generation_links(
    c: &Connection,
    owner: Uuid,
    artifact: ObjectId,
    history: bool,
    limit: usize,
) -> io::Result<(Vec<ArtifactGenerationLink>, bool)> {
    if !table(c, "project_generations")? {
        return Ok((Vec::new(), false));
    }
    let key = artifact.to_string();
    // Bound the candidate row scan independently of matching hits. Only
    // matching descriptors (possibly containing deployed configuration) are
    // read by Rust; SQLite filters by the exact content ID.
    let sql = "WITH inspected AS MATERIALIZED (
        SELECT g.id,g.rollout,r.desired,r.serving
        FROM project_generations g JOIN project_rollouts r ON r.name=g.rollout
        WHERE ?1 OR g.id=r.desired OR g.id=r.serving ORDER BY g.rollout,g.id LIMIT ?2
    )
    SELECT g.id,g.rollout,g.release,desired,serving,
        CASE WHEN length(g.evidence)>65536 THEN NULL ELSE g.evidence END
    FROM inspected JOIN project_generations g ON g.id=inspected.id
    WHERE length(g.evidence)>65536 OR EXISTS(
        SELECT 1 FROM json_each(g.evidence,'$.services') WHERE json_extract(value,'$.artifact')=?3
    ) ORDER BY g.rollout,g.id";
    let mut q = c.prepare(sql).map_err(sql_error)?;
    let mut rows = q
        .query(params![history, ROLLOUT_SCAN + 1, key])
        .map_err(sql_error)?;
    let mut found = Vec::new();
    while let Some(row) = rows.next().map_err(sql_error)? {
        let id: String = row.get(0).map_err(sql_error)?;
        let rollout: String = row.get(1).map_err(sql_error)?;
        let release: String = row.get(2).map_err(sql_error)?;
        let desired: Option<String> = row.get(3).map_err(sql_error)?;
        let serving: Option<String> = row.get(4).map_err(sql_error)?;
        let raw: Option<String> = row.get(5).map_err(sql_error)?;
        let evidence: ReleaseEvidence = serde_json::from_str(
            raw.as_deref()
                .ok_or_else(|| invalid("release evidence exceeds 64 KiB"))?,
        )
        .map_err(io::Error::other)?;
        if evidence.schema != 1 || evidence.project != owner || evidence.identity()? != release {
            return Err(invalid(
                "artifact generation evidence does not match its identity",
            ));
        }
        let generation = id.parse().map_err(io::Error::other)?;
        for service in evidence.services.into_iter().filter(|r| r.artifact == key) {
            if found.len() == limit {
                return Ok((found, true));
            }
            found.push(ArtifactGenerationLink {
                rollout: rollout.clone(),
                generation,
                release: release.clone(),
                snapshot: evidence.snapshot.clone(),
                run: evidence.run,
                service: service.name,
                task: service.task,
                attempt: service.attempt,
                desired: desired.as_deref() == Some(&id),
                recorded_serving: serving.as_deref() == Some(&id),
            });
        }
    }
    // Compute the overflow separately even if none of the bounded rows match.
    let scanned:usize=c.query_row(
        "SELECT COUNT(*) FROM (SELECT g.id FROM project_generations g JOIN project_rollouts r ON r.name=g.rollout
          WHERE ?1 OR g.id=r.desired OR g.id=r.serving LIMIT ?2)",
        params![history,ROLLOUT_SCAN+1], |row|row.get(0)).map_err(sql_error)?;
    Ok((found, scanned > ROLLOUT_SCAN))
}
fn related_queues(c: &Connection, id: ObjectId) -> io::Result<(Vec<ArtifactQueueIntent>, bool)> {
    if !table(c, "snapshot_queue_proofs")? {
        return Ok((Vec::new(), false));
    }
    let mut q = c
        .prepare(
            "SELECT q.operation,s.phase,
           CASE WHEN length(q.proof)<=65536 THEN q.proof ELSE NULL END
         FROM snapshot_queue_proofs q JOIN snapshot_intents s ON s.operation=q.operation
         WHERE s.id=?1 ORDER BY s.sequence DESC LIMIT 17",
        )
        .map_err(sql_error)?;
    let rows = q
        .query_map([&id.0[..]], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, u8>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })
        .map_err(sql_error)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(sql_error)?;
    let more = rows.len() > 16;
    let selected = rows
        .into_iter()
        .take(16)
        .map(|(op, phase, raw)| {
            let operation = op.parse().map_err(io::Error::other)?;
            let phase = match phase {
                1 => "prepared",
                2 => "published",
                3 => "aborted",
                _ => return Err(invalid("invalid recorded queue phase")),
            };
            let proof = crate::change_sets::decode_queue_preparation(
                raw.as_deref()
                    .ok_or_else(|| invalid("oversized queue provenance in artifact lineage"))?,
            )?;
            if proof.snapshot != id.to_string() {
                return Err(invalid("artifact queue witness names a different Snapshot"));
            }
            Ok(ArtifactQueueIntent {
                operation,
                phase,
                proof,
            })
        })
        .collect::<io::Result<_>>()?;
    Ok((selected, more))
}

fn related_sets(
    c: &Connection,
    project: Uuid,
    snapshot: ObjectId,
) -> io::Result<(Vec<ArtifactChangeSet>, bool)> {
    if !table(c, "change_sets")? {
        return Ok((Vec::new(), false));
    }
    let mut q = c
        .prepare(
            "SELECT s.id FROM change_sets s LEFT JOIN snapshot_intents i ON i.operation=s.operation
         WHERE s.published=?1 OR (s.phase=2 AND i.id=?1) ORDER BY s.sequence DESC LIMIT 17",
        )
        .map_err(sql_error)?;
    let ids = q
        .query_map([&snapshot.0[..]], |row| row.get::<_, String>(0))
        .map_err(sql_error)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(sql_error)?;
    let more = ids.len() > 16;
    let rows = ids
        .into_iter()
        .take(16)
        .map(|id| {
            let set = crate::change_sets::read(c, project, &id)?;
            Ok(ArtifactChangeSet {
                id: set.id,
                name: set.name,
                selection: set.selection.to_string(),
                phase: set.phase,
                members: set
                    .members
                    .into_iter()
                    .map(|m| ArtifactChangeMember {
                        component: m.component,
                        change: m.change,
                        revision: m.revision.to_string(),
                    })
                    .collect(),
            })
        })
        .collect::<io::Result<_>>()?;
    Ok((rows, more))
}
fn table(c: &Connection, name: &str) -> io::Result<bool> {
    c.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1)",
        [name],
        |row| row.get(0),
    )
    .map_err(sql_error)
}
fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
