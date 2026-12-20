//! Inspect ordered Change Set prefixes without preparing or publishing refs.
#[cfg(unix)]
mod triage;
use super::{SetPhase, read, validate_member};
use crate::{
    object::ObjectId,
    project::{METADATA, Project, bindings},
    repository::{database_read_only, sql_error},
    selector::Revision,
    snapshot_identity::{Pin, Snapshot},
    snapshots::{SnapshotSelector, bound_repository, load_manifest, resolve_snapshot},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::Path,
};
#[cfg(unix)]
pub use triage::{QueueTriage, QueueTriageReport};
use uuid::Uuid;

#[derive(Debug, Serialize)]
pub struct ChangeQueuePlan {
    pub id: String,
    pub base: String,
    pub manifest: String,
    pub prefixes: Vec<QueuePrefix>,
}
#[derive(Debug, Serialize)]
pub struct QueuePrefix {
    pub ordinal: usize,
    pub change_set: Uuid,
    pub name: String,
    pub selection: String,
    pub status: &'static str,
    pub snapshot: Option<String>,
    pub content: Option<String>,
    pub actions: Vec<QueuePinAction>,
    pub conflicts: Vec<QueueConflict>,
    pub later_dependencies: Vec<QueueDependency>,
}
#[derive(Debug, Serialize)]
pub struct QueueDependency {
    pub component: String,
    pub later_component: String,
}
#[derive(Debug, Serialize)]
pub struct QueuePinAction {
    pub component: String,
    pub action: &'static str,
    pub previous: String,
    pub proposed: String,
}
#[derive(Debug, Serialize)]
pub struct QueueConflict {
    pub component: String,
    pub earlier_set: Uuid,
    pub later_set: Uuid,
    pub earlier_commit: String,
    pub later_commit: String,
    pub same_tree: bool,
}

#[cfg(unix)]
pub struct QueueProbe<'a> {
    pub base: &'a SnapshotSelector,
    pub sets: &'a [String],
    pub ordinal: usize,
    pub expected: ObjectId,
    pub pipeline: &'a crate::path::RepoPath,
    pub component: &'a str,
    pub docker: bool,
    pub evidence: &'a Path,
}

#[cfg(unix)]
#[derive(Debug, Serialize)]
pub struct QueueTrial {
    pub plan: String,
    pub ordinal: usize,
    pub snapshot: String,
    pub run: crate::run_store::RunReceipt,
}

#[cfg(unix)]
pub struct QueuePreview<'a> {
    pub base: &'a SnapshotSelector,
    pub sets: &'a [String],
    pub ordinal: usize,
    pub expected: ObjectId,
    pub evidence: &'a Path,
    pub run: Uuid,
    pub task: &'a str,
    pub budget: u64,
    pub port: u16,
    pub requests: Option<usize>,
    pub serve_for_seconds: Option<u64>,
}

#[cfg(unix)]
#[derive(Debug, Serialize)]
pub struct QueuePreviewReady {
    pub plan: String,
    pub ordinal: usize,
    pub snapshot: String,
    pub run: Uuid,
    pub task: String,
    pub artifact: String,
    pub url: String,
    pub full_coverage: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serve_for_seconds: Option<u64>,
}

/// Retained selection evidence; it carries no CI authority by itself.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueuePreparation {
    pub plan: String,
    pub prefix: usize,
    pub base: String,
    pub manifest: String,
    pub snapshot: String,
    pub selections: Vec<QueueSelection>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueueSelection {
    pub change_set: Uuid,
    pub selection: String,
}

struct FrozenQueue {
    #[cfg(unix)]
    base: Snapshot,
    report: ChangeQueuePlan,
    prefixes: Vec<Option<Snapshot>>,
}

impl Project {
    pub fn plan_change_queue(
        &self,
        base: &SnapshotSelector,
        sets: &[String],
    ) -> io::Result<ChangeQueuePlan> {
        Ok(self.freeze_change_queue(base, sets)?.report)
    }

    /// Materialize one exact passing structural prefix into a new directory.
    /// The prefix is not a published Snapshot, and this does not run CI.
    pub fn materialize_change_queue(
        &self,
        base: &SnapshotSelector,
        sets: &[String],
        ordinal: usize,
        expected: ObjectId,
        into: &Path,
    ) -> io::Result<ChangeQueuePlan> {
        if !cfg!(any(target_os = "linux", target_os = "macos", windows)) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "queue materialization requires native no-replace publication",
            ));
        }
        let frozen = self.freeze_change_queue(base, sets)?;
        if frozen.report.id != expected.to_string() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "review queue differs from the exact expected plan",
            ));
        }
        let snapshot = ordinal
            .checked_sub(1)
            .and_then(|idx| frozen.prefixes.get(idx))
            .and_then(Option::as_ref)
            .ok_or_else(|| invalid("queue prefix is missing or blocked"))?;
        let target = self.queue_target(snapshot, into)?;
        self.materialize_exact(snapshot, &target)?;
        Ok(frozen.report)
    }

    fn queue_target(&self, snapshot: &Snapshot, into: &Path) -> io::Result<std::path::PathBuf> {
        let leaf = into
            .file_name()
            .ok_or_else(|| invalid("queue preview requires a fresh directory name"))?;
        let parent = into
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let target = fs::canonicalize(parent)?.join(leaf);
        let overlaps = |at: &Path| target.starts_with(at) || at.starts_with(&target);
        if overlaps(&self.info().root) {
            return Err(invalid(
                "queue materialization must be independent of the Project",
            ));
        }
        let local = bindings(&self.connection()?)?;
        for pin in &snapshot.pins {
            let repo = bound_repository(&local, pin.component, pin.repository)?;
            if overlaps(&repo.info().root) || overlaps(repo.pool().root()) {
                return Err(invalid(
                    "queue materialization must be independent of repositories and pools",
                ));
            }
        }
        Ok(target)
    }

    /// Run a compatible prefix outside the Project Runtime. The outcome
    /// cannot attest a proposal or advance the published target.
    #[cfg(unix)]
    pub fn test_change_queue(&self, spec: QueueProbe<'_>) -> io::Result<QueueTrial> {
        let frozen = self.freeze_change_queue(spec.base, spec.sets)?;
        if frozen.report.id != spec.expected.to_string() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "review queue differs from the exact expected plan",
            ));
        }
        let snapshot = spec
            .ordinal
            .checked_sub(1)
            .and_then(|idx| frozen.prefixes.get(idx))
            .and_then(Option::as_ref)
            .ok_or_else(|| invalid("queue prefix is missing or blocked"))?;
        let mut pipeline = self.pipeline_from_snapshot(snapshot, spec.component, spec.pipeline)?;
        if pipeline.definition.uses_oci() != spec.docker {
            return Err(invalid(
                "queue test provider does not match the pinned pipeline",
            ));
        }
        pipeline.history = queue_trial_identity(spec.expected, spec.ordinal, snapshot.id);
        let evidence = self.queue_target(snapshot, spec.evidence)?;
        fs::create_dir(&evidence)?;
        crate::io::publish_new(
            &evidence.join("PLAN.json"),
            &serde_json::to_vec_pretty(&frozen.report).map_err(io::Error::other)?,
        )?;
        let runtime = crate::run_store::RunStore::open(&evidence, true)?;
        let run = runtime.run_composition(&pipeline, |into| {
            self.materialize_exact(snapshot, into).map(|_| ())
        })?;
        if run.full_coverage
            || run.history != pipeline.history.to_string()
            || run.content != snapshot.content.to_string()
        {
            return Err(invalid(
                "queue trial returned the wrong coverage or source identity",
            ));
        }
        let report = QueueTrial {
            plan: frozen.report.id,
            ordinal: spec.ordinal,
            snapshot: snapshot.id.to_string(),
            run,
        };
        crate::io::publish_new(
            &evidence.join("TRIAL.json"),
            &serde_json::to_vec_pretty(&report).map_err(io::Error::other)?,
        )?;
        Ok(report)
    }

    /// Serve a verified prior queue-trial artifact without executing another
    /// task or making the selected prefix a published Project Snapshot.
    #[cfg(unix)]
    pub fn preview_tested_queue(
        &self,
        spec: QueuePreview<'_>,
        announce: impl FnOnce(QueuePreviewReady) -> io::Result<()>,
    ) -> io::Result<()> {
        use crate::preview::{SpooledStaticSite, StaticSite};
        use crate::run_store::RunStore;
        let lease = crate::preview::validate_preview_lease(spec.serve_for_seconds)?;
        let frozen = self.freeze_change_queue(spec.base, spec.sets)?;
        if frozen.report.id != spec.expected.to_string() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "review queue differs from the exact expected plan",
            ));
        }
        let snapshot = spec
            .ordinal
            .checked_sub(1)
            .and_then(|index| frozen.prefixes.get(index))
            .and_then(Option::as_ref)
            .ok_or_else(|| invalid("queue prefix is missing or blocked"))?;
        let ledger = self.queue_target(snapshot, spec.evidence)?;
        if !fs::symlink_metadata(&ledger)?.is_dir()
            || !fs::symlink_metadata(ledger.join("runtime"))?.is_dir()
        {
            return Err(invalid(
                "queue preview requires an ordinary independent evidence directory",
            ));
        }
        let store = RunStore::open_read_only(&ledger)?;
        let run = store.receipt(spec.run)?;
        let identity = queue_trial_identity(spec.expected, spec.ordinal, snapshot.id).to_string();
        if run.state != "succeeded"
            || run.full_coverage
            || run.cache_of.is_some()
            || !run.task_replays.is_empty()
            || run.history != identity
            || run.content != snapshot.content.to_string()
            || run
                .impact
                .as_ref()
                .and_then(|scope| scope.get("composition_experiment"))
                .and_then(|v| v.as_str())
                != Some(identity.as_str())
        {
            return Err(invalid(
                "queue preview requires a successful scoped Run of this exact prefix",
            ));
        }
        let artifacts = store.run_artifacts(spec.run)?;
        let mut selected = artifacts.iter().filter(|(task, _)| task == spec.task);
        let (_, artifact) = selected
            .next()
            .filter(|_| selected.next().is_none())
            .ok_or_else(|| invalid("queue preview requires one exact task artifact"))?;
        if !artifact
            .entries
            .iter()
            .any(|entry| entry.path == "index.html")
        {
            return Err(invalid(
                "queue preview artifact needs an ordinary index.html",
            ));
        }
        let id = artifact.id.parse().map_err(io::Error::other)?;
        let mut site = SpooledStaticSite::load(&store, id, spec.budget)?;
        let listener = StaticSite::listen(([127, 0, 0, 1], spec.port).into())?;
        let address = listener.local_addr()?;
        announce(QueuePreviewReady {
            plan: frozen.report.id,
            ordinal: spec.ordinal,
            snapshot: snapshot.id.to_string(),
            run: spec.run,
            task: spec.task.to_owned(),
            artifact: artifact.id.clone(),
            url: format!("http://{address}"),
            full_coverage: false,
            serve_for_seconds: spec.serve_for_seconds,
        })?;
        site.serve_with_lease(listener, spec.requests, lease)
    }

    /// Prepare a normal protected Snapshot intent for a reviewed queue prefix.
    /// Original Change Sets stay immutable; the new intent is the publication unit.
    pub fn prepare_change_queue(
        &self,
        base: &SnapshotSelector,
        sets: &[String],
        ordinal: usize,
        expected: ObjectId,
        reference: &crate::refs::BranchName,
    ) -> io::Result<crate::snapshots::SnapshotIntent> {
        let frozen = self.freeze_change_queue(base, sets)?;
        if frozen.report.id != expected.to_string() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "review queue differs from the exact expected plan",
            ));
        }
        let snapshot = ordinal
            .checked_sub(1)
            .and_then(|i| frozen.prefixes.get(i))
            .and_then(Option::as_ref)
            .ok_or_else(|| invalid("queue prefix is missing or blocked"))?;
        let manifest = self.snapshot_manifest(snapshot.manifest)?;
        let picks = manifest
            .manifest
            .components
            .iter()
            .zip(&snapshot.pins)
            .map(|(member, pin)| (member.name.clone(), Revision::Commit(pin.commit)))
            .collect();
        let proof = QueuePreparation {
            plan: frozen.report.id,
            prefix: ordinal,
            base: frozen.report.base,
            manifest: frozen.report.manifest,
            snapshot: snapshot.id.to_string(),
            selections: frozen
                .report
                .prefixes
                .into_iter()
                .take(ordinal)
                .map(|p| QueueSelection {
                    change_set: p.change_set,
                    selection: p.selection,
                })
                .collect(),
        };
        self.prepare_queued_snapshot(
            reference,
            proof.base.parse().map_err(io::Error::other)?,
            &picks,
            &proof,
        )
    }

    pub fn change_queue_preparation(
        &self,
        operation: Uuid,
    ) -> io::Result<Option<QueuePreparation>> {
        let db = database_read_only(&self.info().root.join(METADATA))?;
        let exists:bool=db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='snapshot_queue_proofs')",
            [],|row|row.get(0),
        ).map_err(sql_error)?;
        if !exists {
            return Ok(None);
        }
        use rusqlite::OptionalExtension;
        let raw: Option<String> = db
            .query_row(
                "SELECT proof FROM snapshot_queue_proofs WHERE operation=?1",
                [operation.to_string()],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql_error)?;
        raw.as_deref().map(decode_queue_preparation).transpose()
    }

    fn freeze_change_queue(
        &self,
        base: &SnapshotSelector,
        requested: &[String],
    ) -> io::Result<FrozenQueue> {
        if !(1..=16).contains(&requested.len()) {
            return Err(invalid("queue requires one to sixteen named Change Sets"));
        }
        let mut db = database_read_only(&self.info().root.join(METADATA))?;
        let tx = db.transaction().map_err(sql_error)?;
        let base = resolve_snapshot(&tx, base)?;
        let manifest = load_manifest(&tx, base.manifest)?;
        let model = manifest
            .manifest
            .components
            .iter()
            .map(|c| (c.id, c))
            .collect::<BTreeMap<_, _>>();
        let local = bindings(&tx)?;
        let mut seen = BTreeSet::new();
        let sets = requested
            .iter()
            .map(|name| {
                let set = read(&tx, self.info().id, name)?;
                if set.base != base.id
                    || !matches!(set.phase, SetPhase::Draft | SetPhase::Prepared)
                    || !seen.insert(set.id)
                {
                    return Err(invalid(
                        "queue needs distinct draft or prepared Change Sets with one exact base",
                    ));
                }
                Ok(set)
            })
            .collect::<io::Result<Vec<_>>>()?;
        let mut positions = BTreeMap::new();
        let mut last = BTreeMap::new();
        for (idx, set) in sets.iter().enumerate() {
            for member in &set.members {
                last.insert(member.component, idx);
                if let std::collections::btree_map::Entry::Vacant(place) =
                    positions.entry(member.component)
                {
                    place.insert(bound_repository(
                        &local,
                        member.component,
                        member.repository,
                    )?);
                }
                validate_member(&base, member, &positions[&member.component])?;
            }
        }
        let mut selected = base
            .pins
            .iter()
            .map(|pin| (pin.component, *pin))
            .collect::<BTreeMap<_, _>>();
        let mut owners = BTreeMap::new();
        let mut blocked = false;
        let mut prefixes = Vec::with_capacity(sets.len());
        let mut report_rows = Vec::with_capacity(sets.len());
        let mut hasher = blake3::Hasher::new_derive_key("ravel ordered Project review queue v1");
        hasher.update(&base.id.0);
        for (idx, set) in sets.iter().enumerate() {
            hasher.update(set.id.as_bytes());
            hasher.update(&set.selection.0);
            let mut row = QueuePrefix {
                ordinal: idx + 1,
                change_set: set.id,
                name: set.name.clone(),
                selection: set.selection.to_string(),
                status: "compatible",
                snapshot: None,
                content: None,
                actions: vec![],
                conflicts: vec![],
                later_dependencies: vec![],
            };
            if blocked {
                row.status = "blocked_by_earlier_prefix";
                prefixes.push(None);
                report_rows.push(row);
                continue;
            }
            for member in &set.members {
                let id = member.component;
                let component = model
                    .get(&id)
                    .ok_or_else(|| invalid("queue component is missing from the exact manifest"))?;
                let repo = &positions[&id];
                let previous = selected
                    .get(&id)
                    .ok_or_else(|| invalid("queue component is not pinned"))?;
                let proposed = repo.inspect_revision(&Revision::Commit(member.proposed_commit))?;
                let prior = owners.get(&id).copied();
                let action = if previous.commit == proposed.id {
                    "unchanged_or_coalesced"
                } else if let Some(earlier) = prior {
                    if repo
                        .commit_merge_bases(previous.commit, proposed.id)?
                        .as_slice()
                        == [previous.commit]
                    {
                        "extends_earlier_commit"
                    } else {
                        row.conflicts.push(QueueConflict {
                            component: component.name.clone(),
                            earlier_set: earlier,
                            later_set: set.id,
                            earlier_commit: previous.commit.to_string(),
                            later_commit: proposed.id.to_string(),
                            same_tree: previous.tree == proposed.commit.root,
                        });
                        continue;
                    }
                } else {
                    "selects_pin"
                };
                row.actions.push(QueuePinAction {
                    component: component.name.clone(),
                    action,
                    previous: previous.commit.to_string(),
                    proposed: proposed.id.to_string(),
                });
                if previous.commit != proposed.id {
                    owners.insert(id, set.id);
                }
                selected.insert(
                    id,
                    Pin {
                        component: id,
                        repository: member.repository,
                        commit: proposed.id,
                        tree: proposed.commit.root,
                    },
                );
            }
            if !row.conflicts.is_empty() {
                blocked = true;
                row.status = "conflict";
                row.actions.clear();
                prefixes.push(None);
                report_rows.push(row);
                continue;
            }
            for &component in owners.keys() {
                let mut visited = BTreeSet::new();
                let mut next = model[&component].requires.clone();
                while let Some(dependency) = next.pop() {
                    if !visited.insert(dependency) {
                        continue;
                    }
                    let other = model
                        .get(&dependency)
                        .ok_or_else(|| invalid("queue manifest dependency is missing"))?;
                    if last.get(&dependency).is_some_and(|&later| later > idx) {
                        row.later_dependencies.push(QueueDependency {
                            component: model[&component].name.clone(),
                            later_component: other.name.clone(),
                        });
                    }
                    next.extend(other.requires.iter().copied());
                }
            }
            row.later_dependencies.sort_by(|a, b| {
                (&a.component, &a.later_component).cmp(&(&b.component, &b.later_component))
            });
            let candidate = Snapshot::assemble(
                &manifest,
                vec![base.id],
                selected.values().copied().collect(),
            )?;
            row.snapshot = Some(candidate.id.to_string());
            row.content = Some(candidate.content.to_string());
            prefixes.push(Some(candidate));
            report_rows.push(row);
        }
        let report = ChangeQueuePlan {
            id: hasher.finalize().to_hex().to_string(),
            base: base.id.to_string(),
            manifest: base.manifest.to_string(),
            prefixes: report_rows,
        };
        Ok(FrozenQueue {
            #[cfg(unix)]
            base,
            report,
            prefixes,
        })
    }
}

pub(crate) fn decode_queue_preparation(raw: &str) -> io::Result<QueuePreparation> {
    if raw.len() > 64 * 1024 {
        return Err(invalid("queue preparation proof exceeds its bound"));
    }
    let proof = serde_json::from_str(raw).map_err(io::Error::other)?;
    crate::io::require_canonical_json(
        &proof,
        raw.as_bytes(),
        "queue preparation proof is not canonical",
    )?;
    Ok(proof)
}

/// Called inside the ordinary Snapshot preparation transaction, after exact
/// pin composition and before any operation or proof becomes visible.
pub(crate) fn record_queue_preparation(
    db: &rusqlite::Connection,
    owner: Uuid,
    operation: Uuid,
    snapshot: &Snapshot,
    proof: &QueuePreparation,
) -> io::Result<()> {
    if proof.snapshot != snapshot.id.to_string()
        || proof.manifest != snapshot.manifest.to_string()
        || proof.prefix != proof.selections.len()
        || !(1..=16).contains(&proof.prefix)
    {
        return Err(invalid("prepared queue differs from its reviewed output"));
    }
    for selected in &proof.selections {
        let set = read(db, owner, &selected.change_set.to_string())?;
        if set.selection.to_string() != selected.selection
            || set.base.to_string() != proof.base
            || !matches!(set.phase, SetPhase::Draft | SetPhase::Prepared)
        {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "a queue selection changed before preparation",
            ));
        }
    }
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS snapshot_queue_proofs(
        operation TEXT PRIMARY KEY REFERENCES snapshot_intents(operation),
        proof TEXT NOT NULL
    ) WITHOUT ROWID, STRICT;",
    )
    .map_err(sql_error)?;
    db.execute(
        "INSERT INTO snapshot_queue_proofs VALUES(?1,?2)",
        rusqlite::params![
            operation.to_string(),
            serde_json::to_string(proof).map_err(io::Error::other)?
        ],
    )
    .map_err(sql_error)?;
    Ok(())
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[cfg(unix)]
fn queue_trial_identity(plan: ObjectId, ordinal: usize, snapshot: ObjectId) -> ObjectId {
    let mut key = blake3::Hasher::new_derive_key("ravel review queue trial v1");
    key.update(&plan.0);
    key.update(&(ordinal as u32).to_le_bytes());
    key.update(&snapshot.0);
    ObjectId(*key.finalize().as_bytes())
}
