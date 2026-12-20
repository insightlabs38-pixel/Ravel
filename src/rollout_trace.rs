//! Named, exact provenance for recorded rollout state. Never starts a provider.
use crate::{
    artifacts::decode_record,
    object::ObjectId,
    project::{METADATA, Project},
    project_follow::{ProjectRolloutFollow, observed_follow},
    project_rollout::{ProjectRolloutStatus, generation, status},
    repository::{database_read_only, sql_error},
    run_store::{RunStore, version},
    snapshots::{load_manifest, read_ref, read_snapshot},
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};
use uuid::Uuid;

#[derive(Debug, Serialize)]
pub struct RolloutTrace {
    pub rollout: ProjectRolloutStatus,
    pub follow: Option<ProjectRolloutFollow>,
    pub observed_follow_tip: Option<String>,
    pub generations: Vec<GenerationTrace>,
}

#[derive(Debug, Serialize)]
pub struct GenerationTrace {
    pub id: Uuid,
    pub previous: Option<Uuid>,
    pub release: String,
    pub snapshot: String,
    pub content: String,
    pub run: Uuid,
    pub pipeline: String,
    pub configuration: String,
    pub pins: Vec<PinTrace>,
    pub services: Vec<ServiceTrace>,
}

#[derive(Debug, Serialize)]
pub struct PinTrace {
    pub name: String,
    pub mount: String,
    pub repository: Uuid,
    pub commit: String,
    pub tree: String,
}

#[derive(Debug, Serialize)]
pub struct ServiceTrace {
    pub name: String,
    pub task: String,
    pub attempt: u32,
    pub artifact: String,
    pub output_paths: usize,
    pub payload: PayloadCheck,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PayloadCheck {
    ManifestOnly,
    Verified,
    Missing,
    UnreadableOrInvalid,
}

impl Project {
    /// Check the current desired and serving generations (or one named historical
    /// generation). Runtime observations use one SQLite snapshot. Source pins
    /// and the observed follow tip use a separate read-only Project snapshot.
    pub fn rollout_trace(
        &self,
        name: &str,
        id: Option<Uuid>,
        deep: bool,
    ) -> io::Result<RolloutTrace> {
        let metadata = self.info().root.join(METADATA);
        let store = RunStore::open_read_only(&metadata)?;
        let mut runtime = store.connection()?;
        let runtime = runtime.transaction().map_err(sql_error)?;
        let mut project = database_read_only(&metadata)?;
        let project = project.transaction().map_err(sql_error)?;
        let rollout = status(&runtime, name)?;
        let follow = observed_follow(&runtime, &rollout)?;
        let observed_follow_tip = follow
            .as_ref()
            .map(|rule| -> io::Result<_> {
                let name = rule.reference.parse().map_err(io::Error::other)?;
                Ok(read_ref(&project, &name)?.map(|id| id.to_string()))
            })
            .transpose()?
            .flatten();
        let mut ids = Vec::with_capacity(2);
        if let Some(id) = id {
            ids.push(id);
        } else {
            ids.extend(rollout.desired);
            ids.extend(rollout.serving.filter(|id| Some(*id) != rollout.desired));
        }
        let mut checks = BTreeMap::new();
        let mut generations = Vec::with_capacity(ids.len());
        for id in ids {
            generations.push(inspect(
                &runtime,
                &project,
                &store,
                self.info().id,
                &rollout.name,
                id,
                deep,
                &mut checks,
            )?);
        }
        Ok(RolloutTrace {
            rollout,
            follow,
            observed_follow_tip,
            generations,
        })
    }
}

#[allow(clippy::too_many_arguments)]
fn inspect(
    runtime: &Connection,
    project: &Connection,
    store: &RunStore,
    owner: Uuid,
    name: &str,
    id: Uuid,
    deep: bool,
    checks: &mut BTreeMap<ObjectId, PayloadCheck>,
) -> io::Result<GenerationTrace> {
    let (release, evidence) = generation(runtime, name, id)?;
    if evidence.project != owner
        || evidence.schema != 1
        || !(1..=64).contains(&evidence.services.len())
        || evidence.identity()? != release
    {
        return Err(invalid("rollout release identity or owner does not match"));
    }
    let previous: Option<String> = runtime
        .query_row(
            "SELECT previous FROM project_generations WHERE rollout=?1 AND id=?2",
            params![name, id.to_string()],
            |row| row.get(0),
        )
        .map_err(sql_error)?;
    let previous = previous
        .map(|id| id.parse().map_err(io::Error::other))
        .transpose()?;
    let snapshot_id = evidence.snapshot.parse().map_err(io::Error::other)?;
    let snapshot = read_snapshot(project, snapshot_id)?
        .ok_or_else(|| invalid("release Snapshot is unavailable"))?;
    if snapshot.project != owner || snapshot.content.to_string() != evidence.content {
        return Err(invalid(
            "release source content or Project identity does not match",
        ));
    }
    let manifest = load_manifest(project, snapshot.manifest)?;
    let pins = manifest
        .manifest
        .components
        .iter()
        .zip(&snapshot.pins)
        .map(|(row, pin)| PinTrace {
            name: row.name.clone(),
            mount: row.mount.clone(),
            repository: pin.repository,
            commit: pin.commit.to_string(),
            tree: pin.tree.to_string(),
        })
        .collect();
    let receipt = RunStore::receipt_in(runtime, version(runtime)?, evidence.run)?;
    if receipt.state != "succeeded"
        || !receipt.full_coverage
        || receipt.history != evidence.snapshot
        || receipt.content != evidence.content
        || receipt.pipeline != evidence.pipeline
        || receipt.config != evidence.config
    {
        return Err(invalid(
            "released Run is not a full success for the recorded source and configuration",
        ));
    }
    let mut names = BTreeSet::new();
    let mut services = Vec::with_capacity(evidence.services.len());
    let run_key = evidence.run.to_string();
    let mut output = runtime
        .prepare_cached(
            "SELECT a.manifest FROM artifact_provenance p
         JOIN artifacts a ON a.id=p.artifact
         JOIN attempts t ON t.run=p.run AND t.task=p.task AND t.attempt=p.attempt
         WHERE p.run=?1 AND p.task=?2 AND p.attempt=?3 AND p.artifact=?4
           AND t.state='succeeded' AND t.exit_code=0",
        )
        .map_err(sql_error)?;
    for row in evidence.services {
        if !names.insert(row.name.clone()) {
            return Err(invalid("release repeats a service name"));
        }
        let artifact: ObjectId = row.artifact.parse().map_err(io::Error::other)?;
        let text: String = output
            .query_row(
                params![run_key, row.task, row.attempt, &artifact.0[..]],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql_error)?
            .ok_or_else(|| invalid("release artifact has no matching successful attempt"))?;
        let manifest = decode_record(artifact, &text)?;
        let payload = if deep {
            *checks
                .entry(artifact)
                .or_insert_with(|| match store.verify_artifact(artifact) {
                    Ok(_) => PayloadCheck::Verified,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => PayloadCheck::Missing,
                    Err(_) => PayloadCheck::UnreadableOrInvalid,
                })
        } else {
            PayloadCheck::ManifestOnly
        };
        services.push(ServiceTrace {
            name: row.name,
            task: row.task,
            attempt: row.attempt,
            artifact: row.artifact,
            output_paths: manifest.entries.len(),
            payload,
        });
    }
    Ok(GenerationTrace {
        id,
        previous,
        release,
        snapshot: evidence.snapshot,
        content: evidence.content,
        run: evidence.run,
        pipeline: evidence.pipeline,
        configuration: evidence.config,
        pins,
        services,
    })
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
