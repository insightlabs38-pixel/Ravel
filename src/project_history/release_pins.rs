//! Reverse provenance from one exact native repository/Commit to recorded
//! Project deployments. Neither the runtime's live endpoints nor the original
//! repositories are opened to answer this metadata query.
use crate::{
    change_sets::SetPhase,
    object::ObjectId,
    project::{METADATA, Project, bindings},
    project_release::ReleaseEvidence,
    repository::{database_read_only, sql_error},
    run_store::RunStore,
    snapshots::read_snapshot,
};
use rusqlite::params;
use serde::Serialize;
use std::{collections::BTreeMap, fs, io};
use uuid::Uuid;

use super::{
    SnapshotGenerationEvidence, SnapshotServiceEvidence, invalid,
    native_pins::{PinAncestry, bound_component},
};

#[derive(Clone, Copy, Eq, PartialEq)]
enum PinMatch {
    Exact,
    Ancestry,
    Carries,
}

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
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub ancestry: bool,
    /// Matched by exact patch identity (ancestry or an exact copy).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub carries: bool,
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

pub struct RolloutChangeSetQuery<'a> {
    pub change_set: &'a str,
    pub after: Option<Uuid>,
    pub scan: usize,
    pub limit: usize,
    pub retained: bool,
}

#[derive(Debug, Serialize)]
pub struct RolloutChangeSetPage {
    pub project: Uuid,
    pub change_set: Uuid,
    pub selection: String,
    pub publication: String,
    pub retained: bool,
    pub runtime_present: bool,
    pub scanned: usize,
    pub next: Option<Uuid>,
    pub matches: Vec<RolloutChangeSetMatch>,
}

#[derive(Debug, Serialize)]
pub struct RolloutChangeSetMatch {
    pub snapshot: String,
    pub exact_publication: bool,
    #[serde(flatten)]
    pub generation: SnapshotGenerationEvidence,
}

#[derive(Clone, Copy)]
pub struct RolloutArtifactQuery {
    pub artifact: ObjectId,
    pub after: Option<Uuid>,
    pub scan: usize,
    pub limit: usize,
    pub retained: bool,
}

#[derive(Debug, Serialize)]
pub struct RolloutArtifactPage {
    pub project: Uuid,
    pub artifact: String,
    pub retained: bool,
    pub runtime_present: bool,
    pub scanned: usize,
    pub next: Option<Uuid>,
    pub matches: Vec<RolloutArtifactMatch>,
}

#[derive(Debug, Serialize)]
pub struct RolloutArtifactMatch {
    pub snapshot: String,
    #[serde(flatten)]
    pub generation: SnapshotGenerationEvidence,
}

#[derive(Clone, Copy)]
struct PageBounds {
    after: Option<Uuid>,
    scan: usize,
    limit: usize,
    retained: bool,
}

struct Page<T> {
    runtime_present: bool,
    scanned: usize,
    next: Option<Uuid>,
    matches: Vec<T>,
}

struct Generation {
    id: Uuid,
    rollout: String,
    release: String,
    evidence: ReleaseEvidence,
    desired: bool,
    serving: bool,
}

impl Generation {
    fn snapshot_id(&self) -> io::Result<ObjectId> {
        let id = self
            .evidence
            .snapshot
            .parse::<ObjectId>()
            .map_err(io::Error::other)?;
        if id.to_string() != self.evidence.snapshot {
            return Err(invalid("noncanonical recorded generation Snapshot"));
        }
        Ok(id)
    }

    fn project_content(&self, current: ObjectId) -> io::Result<()> {
        if self.evidence.content != current.to_string() {
            return Err(invalid(
                "recorded generation does not match the verified Snapshot",
            ));
        }
        Ok(())
    }

    fn project(self, artifact: Option<&str>) -> SnapshotGenerationEvidence {
        SnapshotGenerationEvidence {
            id: self.id,
            rollout: self.rollout,
            release: self.release,
            run: self.evidence.run,
            desired: self.desired,
            recorded_serving: self.serving,
            services: self
                .evidence
                .services
                .into_iter()
                .filter(|service| artifact.is_none_or(|id| service.artifact == id))
                .map(|service| SnapshotServiceEvidence {
                    name: service.name,
                    task: service.task,
                    artifact: service.artifact,
                })
                .collect(),
        }
    }
}

impl Project {
    pub fn rollout_pin_evidence(&self, query: &RolloutPinQuery) -> io::Result<RolloutPinPage> {
        self.rollout_commit_evidence_inner(query, PinMatch::Exact, None)
    }

    /// Find recorded deployments whose exact component pin carries the
    /// Commit's change by ancestry or by an exact copy (cherry-pick, squash)
    /// that was not reverted afterwards. See `change_trace`.
    pub fn rollout_carries_change_evidence(
        &self,
        query: &RolloutPinQuery,
    ) -> io::Result<RolloutPinPage> {
        self.rollout_commit_evidence_inner(query, PinMatch::Carries, None)
    }

    /// Find recorded deployments whose exact component pin contains a
    /// native Commit, not merely deployments pinned to that exact Commit.
    pub fn rollout_contains_commit_evidence(
        &self,
        query: &RolloutPinQuery,
    ) -> io::Result<RolloutPinPage> {
        self.rollout_commit_evidence_inner(query, PinMatch::Ancestry, None)
    }

    pub(super) fn rollout_component_delivery(
        &self,
        query: &RolloutPinQuery,
        component: Uuid,
        carries: bool,
    ) -> io::Result<RolloutPinPage> {
        self.rollout_commit_evidence_inner(
            query,
            if carries {
                PinMatch::Carries
            } else {
                PinMatch::Ancestry
            },
            Some(component),
        )
    }

    fn rollout_commit_evidence_inner(
        &self,
        query: &RolloutPinQuery,
        mode: PinMatch,
        component: Option<Uuid>,
    ) -> io::Result<RolloutPinPage> {
        let contains = mode != PinMatch::Exact;
        if query.repository.is_nil() {
            return Err(invalid("rollout pin evidence requires an exact repository"));
        }
        let owner = self.info().id;
        let mut native = database_read_only(&self.info().root.join(METADATA))?;
        let snapshots = native.transaction().map_err(sql_error)?;
        let local = if contains {
            bindings(&snapshots)?
        } else {
            BTreeMap::new()
        };
        let mut graph = PinAncestry::new(&local);
        let mut graph_budget = 1_000_000usize;
        let traced = if mode == PinMatch::Carries {
            let component = bound_component(&local, component, query.repository)?;
            Some(crate::snapshots::bound_repository(
                &local,
                component,
                query.repository,
            )?)
        } else {
            None
        };
        let mut tracer = traced
            .as_ref()
            .map(|repo| {
                crate::change_trace::ChangeTracer::new(
                    repo,
                    query.commit,
                    false,
                    crate::change_trace::DEFAULT_TRACE_BUDGET,
                )
            })
            .transpose()?;
        let mut resolved = BTreeMap::<ObjectId, (ObjectId, Vec<Uuid>)>::new();
        let bounds = PageBounds {
            after: query.after,
            scan: query.scan,
            limit: query.limit,
            retained: query.retained,
        };
        let page = walk(self, bounds, |row| {
            let id = row.snapshot_id()?;
            if !resolved.contains_key(&id) && resolved.len() == 64 {
                resolved.clear();
            }
            let (content, components) = match resolved.entry(id) {
                std::collections::btree_map::Entry::Occupied(prior) => prior.into_mut(),
                std::collections::btree_map::Entry::Vacant(place) => {
                    let snapshot = read_snapshot(&snapshots, id)?.ok_or_else(|| {
                        invalid("recorded generation Snapshot is not available locally")
                    })?;
                    if snapshot.project != owner {
                        return Err(invalid(
                            "recorded generation Snapshot belongs to another Project",
                        ));
                    }
                    let mut components = Vec::new();
                    for pin in snapshot.pins.into_iter().filter(|pin| {
                        pin.repository == query.repository
                            && component.is_none_or(|c| c == pin.component)
                    }) {
                        let selected = if let Some(tracer) = tracer.as_mut() {
                            tracer.verify_pin(pin.commit, pin.tree)?;
                            matches!(
                                tracer.state(pin.commit)?.presence,
                                crate::change_trace::Presence::Carried
                                    | crate::change_trace::Presence::PartiallyReverted
                                    | crate::change_trace::Presence::Ambiguous
                            )
                        } else if contains {
                            let (found, used) = graph.contains(pin, query.commit, graph_budget)?;
                            graph_budget -= used;
                            found
                        } else {
                            pin.commit == query.commit
                        };
                        if selected {
                            components.push(pin.component);
                        }
                    }
                    place.insert((snapshot.content, components))
                }
            };
            row.project_content(*content)?;
            Ok((!components.is_empty()).then(|| RolloutPinMatch {
                snapshot: row.evidence.snapshot.clone(),
                components: components.clone(),
                generation: row.project(None),
            }))
        })?;
        Ok(RolloutPinPage {
            project: owner,
            repository: query.repository,
            commit: query.commit.to_string(),
            retained: query.retained,
            ancestry: contains,
            carries: mode == PinMatch::Carries,
            runtime_present: page.runtime_present,
            scanned: page.scanned,
            next: page.next,
            matches: page.matches,
        })
    }

    /// Evidence of coincident exact selected pins, not a claim that the
    /// Change Set caused a rollout or that another Snapshot is its descendant.
    pub fn rollout_change_set_evidence(
        &self,
        query: &RolloutChangeSetQuery<'_>,
    ) -> io::Result<RolloutChangeSetPage> {
        let owner = self.info().id;
        let mut native = self.connection_read_only()?;
        let snapshots = native.transaction().map_err(sql_error)?;
        let (set, publication) =
            super::evidence::read_change_set_source(&snapshots, owner, query.change_set)?;
        let publication = publication
            .filter(|_| set.phase == SetPhase::Published)
            .ok_or_else(|| invalid("rollout Change Set trace requires a published set"))?;
        let mut exact = Vec::with_capacity(set.members.len());
        for member in &set.members {
            let i = publication
                .pins
                .binary_search_by_key(&member.component, |pin| pin.component)
                .map_err(|_| invalid("published Change Set member has no verified pin"))?;
            exact.push(publication.pins[i]);
        }
        let bounds = PageBounds {
            after: query.after,
            scan: query.scan,
            limit: query.limit,
            retained: query.retained,
        };
        let mut resolved = BTreeMap::<ObjectId, (ObjectId, bool)>::new();
        let page = walk(self, bounds, |row| {
            let id = row.snapshot_id()?;
            if !resolved.contains_key(&id) && resolved.len() == 64 {
                resolved.clear();
            }
            let (content, matched) = match resolved.entry(id) {
                std::collections::btree_map::Entry::Occupied(prior) => *prior.get(),
                std::collections::btree_map::Entry::Vacant(place) => {
                    let snapshot = read_snapshot(&snapshots, id)?.ok_or_else(|| {
                        invalid("recorded generation Snapshot is not available locally")
                    })?;
                    if snapshot.project != owner {
                        return Err(invalid(
                            "recorded generation Snapshot belongs to another Project",
                        ));
                    }
                    let matched = exact.iter().all(|want| {
                        snapshot
                            .pins
                            .binary_search_by_key(&want.component, |pin| pin.component)
                            .is_ok_and(|index| &snapshot.pins[index] == want)
                    });
                    *place.insert((snapshot.content, matched))
                }
            };
            row.project_content(content)?;
            Ok(matched.then(|| RolloutChangeSetMatch {
                snapshot: row.evidence.snapshot.clone(),
                exact_publication: id == publication.id,
                generation: row.project(None),
            }))
        })?;
        Ok(RolloutChangeSetPage {
            project: owner,
            change_set: set.id,
            selection: set.selection.to_string(),
            publication: publication.id.to_string(),
            retained: query.retained,
            runtime_present: page.runtime_present,
            scanned: page.scanned,
            next: page.next,
            matches: page.matches,
        })
    }

    /// Page through recorded deployment evidence by exact content, even if
    /// neither the original repositories nor artifact payloads are available.
    pub fn rollout_artifact_evidence(
        &self,
        query: &RolloutArtifactQuery,
    ) -> io::Result<RolloutArtifactPage> {
        let owner = self.info().id;
        let target = query.artifact.to_string();
        let mut native = database_read_only(&self.info().root.join(METADATA))?;
        let snapshots = native.transaction().map_err(sql_error)?;
        let mut verified = BTreeMap::new();
        let bounds = PageBounds {
            after: query.after,
            scan: query.scan,
            limit: query.limit,
            retained: query.retained,
        };
        let page = walk(self, bounds, |row| {
            if !row
                .evidence
                .services
                .iter()
                .any(|service| service.artifact == target)
            {
                return Ok(None);
            }
            let id = row.snapshot_id()?;
            let content = match verified.entry(id) {
                std::collections::btree_map::Entry::Occupied(prior) => *prior.get(),
                std::collections::btree_map::Entry::Vacant(place) => {
                    let snapshot = read_snapshot(&snapshots, id)?.ok_or_else(|| {
                        invalid("recorded generation Snapshot is not available locally")
                    })?;
                    if snapshot.project != owner {
                        return Err(invalid(
                            "recorded generation Snapshot belongs to another Project",
                        ));
                    }
                    *place.insert(snapshot.content)
                }
            };
            row.project_content(content)?;
            Ok(Some(RolloutArtifactMatch {
                snapshot: row.evidence.snapshot.clone(),
                generation: row.project(Some(&target)),
            }))
        })?;
        Ok(RolloutArtifactPage {
            project: owner,
            artifact: target,
            retained: query.retained,
            runtime_present: page.runtime_present,
            scanned: page.scanned,
            next: page.next,
            matches: page.matches,
        })
    }
}

fn walk<T>(
    project: &Project,
    bounds: PageBounds,
    mut select: impl FnMut(Generation) -> io::Result<Option<T>>,
) -> io::Result<Page<T>> {
    if !(1..=4096).contains(&bounds.scan) || !(1..=256).contains(&bounds.limit) {
        return Err(invalid(
            "rollout evidence needs bounded positive page budgets",
        ));
    }
    let mut page = Page {
        runtime_present: false,
        scanned: 0,
        next: None,
        matches: Vec::new(),
    };
    let metadata = project.info().root.join(METADATA);
    match fs::symlink_metadata(metadata.join("runtime")) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(page),
        Err(error) => return Err(error),
        Ok(meta) if !meta.is_dir() => {
            return Err(invalid("Project runtime must be an ordinary directory"));
        }
        Ok(_) => (),
    }
    let store = RunStore::open_read_only(&metadata)?;
    let mut db = store.connection()?;
    let runtime = db.transaction().map_err(sql_error)?;
    page.runtime_present = true;
    if !runtime.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='project_generations')",
        [], |row| row.get::<_, bool>(0),
    ).map_err(sql_error)? {
        return Ok(page);
    }
    let candidates = if bounds.retained {
        "SELECT id FROM project_generations WHERE id>?1 ORDER BY id LIMIT ?2"
    } else {
        "SELECT id FROM (
            SELECT desired AS id FROM project_rollouts WHERE desired>?1
            UNION
            SELECT serving AS id FROM project_rollouts WHERE serving>?1
         ) ORDER BY id LIMIT ?2"
    };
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
            bounds.after.map(|id| id.to_string()).unwrap_or_default(),
            bounds.scan + 1,
        ])
        .map_err(sql_error)?;
    let mut last = None;
    while let Some(row) = rows.next().map_err(sql_error)? {
        if page.scanned == bounds.scan || page.matches.len() == bounds.limit {
            page.next = last;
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
            || evidence.project != project.info().id
            || !(1..=64).contains(&evidence.services.len())
            || evidence.identity()? != release
        {
            return Err(invalid(
                "recorded generation evidence does not match its identity",
            ));
        }
        page.scanned += 1;
        last = Some(generation);
        if let Some(observation) = select(Generation {
            id: generation,
            rollout,
            release,
            evidence,
            desired: desired.as_deref() == Some(&id),
            serving: serving.as_deref() == Some(&id),
        })? {
            page.matches.push(observation);
        }
    }
    Ok(page)
}
