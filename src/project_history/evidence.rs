//! Read-only forward provenance from exact Snapshot inputs into recorded
//! local Runs and generations. Neither output bytes nor live endpoints are read.
use crate::{
    change_sets::SetPhase,
    object::ObjectId,
    project::{METADATA, Project},
    project_release::ReleaseEvidence,
    repository::sql_error,
    run_store::{RunStore, version},
    snapshot_identity::Snapshot,
    snapshots::{SnapshotPhase, SnapshotSelector, read_intent, read_snapshot, resolve_snapshot},
};
use rusqlite::{Connection, params};
use serde::Serialize;
use std::{fs, io};
use uuid::Uuid;

const GENERATION_SCAN: usize = 4096;

#[derive(Debug, Serialize)]
pub struct SnapshotEvidence {
    pub project: Uuid,
    pub snapshot: String,
    pub content: String,
    pub runtime_present: bool,
    pub runs: Vec<SnapshotRunEvidence>,
    pub generations: Vec<SnapshotGenerationEvidence>,
    pub more_runs: bool,
    pub more_generations: bool,
    pub includes_retained_generations: bool,
}

#[derive(Debug, Serialize)]
pub struct ChangeSetEvidence {
    pub project: Uuid,
    pub change_set: Uuid,
    pub selection: String,
    pub base: String,
    pub phase: SetPhase,
    pub operation: Option<Uuid>,
    /// Exact candidate or publication, not a later descendant with similar pins.
    pub snapshot: Option<SnapshotEvidence>,
}

#[derive(Debug, Serialize)]
pub struct SnapshotRunEvidence {
    pub id: Uuid,
    pub state: String,
    pub pipeline: String,
    pub config: String,
    pub full_coverage: bool,
    pub cache_of: Option<Uuid>,
    pub replayed_tasks: usize,
    pub projected_inputs: Option<String>,
    pub outputs: Vec<SnapshotOutputEvidence>,
}

#[derive(Debug, Serialize)]
pub struct SnapshotOutputEvidence {
    pub task: String,
    pub attempt: u32,
    pub artifact: String,
}

#[derive(Debug, Serialize)]
pub struct SnapshotGenerationEvidence {
    pub id: Uuid,
    pub rollout: String,
    pub release: String,
    pub run: Uuid,
    pub desired: bool,
    pub recorded_serving: bool,
    pub services: Vec<SnapshotServiceEvidence>,
}

#[derive(Debug, Serialize)]
pub struct SnapshotServiceEvidence {
    pub name: String,
    pub task: String,
    pub artifact: String,
}

impl Project {
    /// Pin a selected Snapshot and report its associated records. This is
    /// not an attestation that a deployment is reachable or live.
    pub fn snapshot_evidence(
        &self,
        selection: &SnapshotSelector,
        limit: usize,
        include_retained: bool,
    ) -> io::Result<SnapshotEvidence> {
        check_limit(limit)?;
        let snapshot = {
            let mut db = self.connection_read_only()?;
            let tx = db.transaction().map_err(sql_error)?;
            resolve_snapshot(&tx, selection)?
        };
        self.read_snapshot_evidence(&snapshot, limit, include_retained, true)
    }

    /// Resolve the frozen Change Set and its exact candidate in one Project
    /// transaction. A matching content digest or descendant is not a substitute.
    pub fn change_set_evidence(
        &self,
        selector: &str,
        limit: usize,
        include_retained: bool,
    ) -> io::Result<ChangeSetEvidence> {
        check_limit(limit)?;
        let (set, snapshot) = {
            let mut db = self.connection_read_only()?;
            let tx = db.transaction().map_err(sql_error)?;
            let set = crate::change_sets::read(&tx, self.info().id, selector)?;
            let snapshot = if let Some(operation) = set.operation {
                let intent = read_intent(&tx, operation)?.ok_or_else(|| {
                    invalid("Change Set evidence has no recorded Snapshot intent")
                })?;
                let base = read_snapshot(&tx, set.base)?
                    .ok_or_else(|| invalid("Change Set evidence has no exact base Snapshot"))?;
                let wanted_phase = match set.phase {
                    SetPhase::Prepared => SnapshotPhase::Prepared,
                    SetPhase::Published => SnapshotPhase::Published,
                    SetPhase::Aborted => SnapshotPhase::Aborted,
                    SetPhase::Draft => {
                        return Err(invalid("draft Change Set has a Snapshot intent"));
                    }
                };
                if intent.phase != wanted_phase
                    || intent.expected != Some(base.id)
                    || intent.snapshot.parents != [base.id]
                    || intent.snapshot.manifest != base.manifest
                    || intent.snapshot.pins.len() != base.pins.len()
                {
                    return Err(invalid("Change Set intent does not match its frozen base"));
                }
                let mut changed = set.members.iter().peekable();
                for (old, new) in base.pins.iter().zip(&intent.snapshot.pins) {
                    if changed.peek().is_some_and(|m| m.component == old.component) {
                        let member = changed
                            .next()
                            .ok_or_else(|| invalid("missing exact Change Set member"))?;
                        if new.component != old.component
                            || new.repository != old.repository
                            || member.repository != old.repository
                            || member.old_commit != old.commit
                            || new.commit != member.proposed_commit
                        {
                            return Err(invalid("Change Set intent differs from its exact member"));
                        }
                    } else if old != new {
                        return Err(invalid("Change Set intent changed an unselected component"));
                    }
                }
                if changed.next().is_some() {
                    return Err(invalid("Change Set intent omits a frozen member"));
                }
                if let Some(published) = set.published {
                    if published != intent.snapshot.id
                        || read_snapshot(&tx, published)?.as_ref() != Some(&intent.snapshot)
                    {
                        return Err(invalid(
                            "Change Set publication differs from its exact intent",
                        ));
                    }
                }
                Some(intent.snapshot)
            } else {
                None
            };
            (set, snapshot)
        };
        let evidence = snapshot
            .as_ref()
            .map(|snapshot| {
                self.read_snapshot_evidence(
                    snapshot,
                    limit,
                    include_retained,
                    set.phase == SetPhase::Published,
                )
            })
            .transpose()?;
        Ok(ChangeSetEvidence {
            project: self.info().id,
            change_set: set.id,
            selection: set.selection.to_string(),
            base: set.base.to_string(),
            phase: set.phase,
            operation: set.operation,
            snapshot: evidence,
        })
    }

    fn read_snapshot_evidence(
        &self,
        snapshot: &Snapshot,
        limit: usize,
        include_retained: bool,
        published: bool,
    ) -> io::Result<SnapshotEvidence> {
        let mut report = SnapshotEvidence {
            project: self.info().id,
            snapshot: snapshot.id.to_string(),
            content: snapshot.content.to_string(),
            runtime_present: false,
            runs: Vec::new(),
            generations: Vec::new(),
            more_runs: false,
            more_generations: false,
            includes_retained_generations: include_retained && published,
        };
        let meta = self.info().root.join(METADATA);
        match fs::symlink_metadata(meta.join("runtime")) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(report),
            Err(e) => return Err(e),
            Ok(row) if !row.is_dir() => {
                return Err(invalid("Project Runtime is not an ordinary directory"));
            }
            Ok(_) => {}
        }
        let store = RunStore::open_read_only(&meta)?;
        let mut db = store.connection()?;
        let tx = db.transaction().map_err(sql_error)?;
        let (runs, more_runs) = inspect_runs(&tx, snapshot.id, &report.content, limit)?;
        let (generations, more_generations) = if published {
            inspect_generations(
                &tx,
                report.project,
                &report.snapshot,
                &report.content,
                limit,
                include_retained,
            )?
        } else {
            (Vec::new(), false)
        };
        report.runtime_present = true;
        report.runs = runs;
        report.more_runs = more_runs;
        report.generations = generations;
        report.more_generations = more_generations;
        Ok(report)
    }
}

fn check_limit(limit: usize) -> io::Result<()> {
    if !(1..=256).contains(&limit) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Project evidence needs a 1–256 row limit",
        ));
    }
    Ok(())
}

fn inspect_runs(
    tx: &Connection,
    id: ObjectId,
    content: &str,
    limit: usize,
) -> io::Result<(Vec<SnapshotRunEvidence>, bool)> {
    let schema = version(tx)?;
    let order = if has_table(tx, "ordered_runs")? {
        "SELECT r.id FROM runs r LEFT JOIN ordered_runs o ON o.run=r.id WHERE r.history=?1
            ORDER BY o.sequence DESC, r.id LIMIT ?2"
    } else {
        "SELECT id FROM runs WHERE history=?1 ORDER BY id LIMIT ?2"
    };
    let mut query = tx.prepare(order).map_err(sql_error)?;
    let records = query
        .query_map(params![&id.0[..], limit + 1], |row| row.get::<_, String>(0))
        .map_err(sql_error)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(sql_error)?;
    let more = records.len() > limit;
    let has_outputs = has_table(tx, "artifact_provenance")?;
    let mut outputs = if has_outputs {
        Some(tx.prepare_cached(
            "SELECT task,attempt,artifact FROM artifact_provenance WHERE run=?1 ORDER BY task,attempt LIMIT 257",
        ).map_err(sql_error)?)
    } else {
        None
    };
    let mut rows = Vec::with_capacity(records.len().min(limit));
    for record in records.into_iter().take(limit) {
        let key = record.parse().map_err(io::Error::other)?;
        let receipt = RunStore::receipt_in(tx, schema, key)?;
        if receipt.history != id.to_string() || receipt.content != content {
            return Err(invalid(
                "recorded Run does not name the exact Snapshot content",
            ));
        }
        let mut declared = Vec::new();
        if let Some(query) = outputs.as_mut() {
            let mut values = query.query([&record]).map_err(sql_error)?;
            while let Some(row) = values.next().map_err(sql_error)? {
                if declared.len() == 256 {
                    return Err(invalid(
                        "recorded Snapshot Run exceeds its output count bound",
                    ));
                }
                let task: String = row.get(0).map_err(sql_error)?;
                let attempt: u32 = row.get(1).map_err(sql_error)?;
                let id: Vec<u8> = row.get(2).map_err(sql_error)?;
                let id = ObjectId(
                    id.try_into()
                        .map_err(|_| invalid("invalid recorded artifact ID"))?,
                );
                if !receipt
                    .attempts
                    .iter()
                    .any(|r| r.task == task && r.attempt == attempt && r.state == "succeeded")
                {
                    return Err(invalid(
                        "recorded Snapshot artifact lacks a successful attempt",
                    ));
                }
                declared.push(SnapshotOutputEvidence {
                    task,
                    attempt,
                    artifact: id.to_string(),
                });
            }
        }
        rows.push(SnapshotRunEvidence {
            id: key,
            state: receipt.state,
            pipeline: receipt.pipeline,
            config: receipt.config,
            full_coverage: receipt.full_coverage,
            cache_of: receipt.cache_of,
            replayed_tasks: receipt.task_replays.len(),
            projected_inputs: receipt.projected_inputs,
            outputs: declared,
        });
    }
    Ok((rows, more))
}

fn inspect_generations(
    tx: &Connection,
    project: Uuid,
    snapshot: &str,
    content: &str,
    limit: usize,
    include_retained: bool,
) -> io::Result<(Vec<SnapshotGenerationEvidence>, bool)> {
    if !has_table(tx, "project_generations")? {
        return Ok((Vec::new(), false));
    }
    // The cap applies to inspected descriptors, not only matches. Return
    // explicit incompleteness even when a bounded search finds no result.
    let candidates = if include_retained {
        "SELECT g.id,g.rollout,r.desired,r.serving
         FROM project_generations g JOIN project_rollouts r ON r.name=g.rollout
         ORDER BY g.id LIMIT ?1"
    } else {
        // Active reads visit the indexed IDs named by the rollout heads, not
        // every inactive generation. UNION collapses desired == serving.
        "SELECT g.id,g.rollout,r.desired,r.serving FROM (
             SELECT desired AS id FROM project_rollouts WHERE desired IS NOT NULL
             UNION SELECT serving AS id FROM project_rollouts WHERE serving IS NOT NULL
         ) active JOIN project_generations g ON g.id=active.id
         JOIN project_rollouts r ON r.name=g.rollout ORDER BY g.id LIMIT ?1"
    };
    let sql = format!(
        "WITH inspected AS MATERIALIZED ({candidates})
    SELECT g.id,g.rollout,g.release,desired,serving,
        CASE WHEN length(CAST(g.evidence AS BLOB))<=65536 THEN g.evidence ELSE NULL END,
        (SELECT COUNT(*) FROM inspected)
    FROM inspected JOIN project_generations g ON g.id=inspected.id
    WHERE CASE WHEN length(CAST(g.evidence AS BLOB))>65536 OR NOT json_valid(g.evidence)
        THEN TRUE ELSE json_extract(g.evidence,'$.snapshot')=?2 END
    ORDER BY g.rollout,g.id"
    );
    let mut query = tx.prepare(&sql).map_err(sql_error)?;
    let mut records = query
        .query(params![GENERATION_SCAN + 1, snapshot])
        .map_err(sql_error)?;
    let mut rows = Vec::new();
    let mut overflow = false;
    while let Some(row) = records.next().map_err(sql_error)? {
        if rows.len() == limit {
            return Ok((rows, true));
        }
        let id: String = row.get(0).map_err(sql_error)?;
        let rollout: String = row.get(1).map_err(sql_error)?;
        let release: String = row.get(2).map_err(sql_error)?;
        let desired: Option<String> = row.get(3).map_err(sql_error)?;
        let serving: Option<String> = row.get(4).map_err(sql_error)?;
        let raw: Option<String> = row.get(5).map_err(sql_error)?;
        overflow |= row.get::<_, usize>(6).map_err(sql_error)? > GENERATION_SCAN;
        let evidence: ReleaseEvidence = serde_json::from_str(
            raw.as_deref()
                .ok_or_else(|| invalid("recorded release evidence exceeds its read bound"))?,
        )
        .map_err(io::Error::other)?;
        if evidence.schema != 1
            || evidence.project != project
            || evidence.snapshot != snapshot
            || evidence.content != content
            || evidence.identity()? != release
        {
            return Err(invalid(
                "recorded rollout does not match the exact Snapshot evidence",
            ));
        }
        rows.push(SnapshotGenerationEvidence {
            id: id.parse().map_err(io::Error::other)?,
            rollout,
            release,
            run: evidence.run,
            desired: desired.as_deref() == Some(&id),
            recorded_serving: serving.as_deref() == Some(&id),
            services: evidence
                .services
                .into_iter()
                .map(|r| SnapshotServiceEvidence {
                    name: r.name,
                    task: r.task,
                    artifact: r.artifact,
                })
                .collect(),
        });
    }
    drop(records);
    if rows.is_empty() {
        let scanned: usize = tx
            .query_row(
                &format!("SELECT COUNT(*) FROM ({candidates})"),
                [GENERATION_SCAN + 1],
                |row| row.get(0),
            )
            .map_err(sql_error)?;
        overflow = scanned > GENERATION_SCAN;
    }
    Ok((rows, overflow))
}

fn has_table(tx: &Connection, name: &str) -> io::Result<bool> {
    tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1)",
        [name],
        |row| row.get(0),
    )
    .map_err(sql_error)
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incomplete_retained_search_does_not_claim_no_possible_matching_generation() {
        let mut db = Connection::open_in_memory().unwrap();
        db.execute_batch("
            CREATE TABLE project_rollouts(name TEXT PRIMARY KEY, desired TEXT, serving TEXT);
            CREATE TABLE project_generations(id TEXT PRIMARY KEY, rollout TEXT, release TEXT, evidence TEXT);
            INSERT INTO project_rollouts VALUES ('site',NULL,NULL);
        ").unwrap();
        let tx = db.transaction().unwrap();
        for i in 0..GENERATION_SCAN + 3 {
            let id = Uuid::from_u128(i as u128 + 1).to_string();
            tx.execute("INSERT INTO project_generations VALUES (?1,'site','ignored','{\"snapshot\":\"other\"}')", [&id]).unwrap();
        }
        let project = Uuid::new_v4();
        let head = ObjectId([1; 32]).to_string();
        let content = ObjectId([2; 32]).to_string();
        let (active, active_partial) =
            inspect_generations(&tx, project, &head, &content, 20, false).unwrap();
        assert!(active.is_empty() && !active_partial);
        let (retained, retained_partial) =
            inspect_generations(&tx, project, &head, &content, 20, true).unwrap();
        assert!(retained.is_empty() && retained_partial);
    }
}
