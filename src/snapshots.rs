//! Snapshot publication uses Project-local intents and append-only component
//! retention receipts. It never asserts distributed database atomicity.
use crate::{
    object::ObjectId,
    project::{ManifestVersion, Project, bindings, load_current},
    project_manifest::Manifest,
    refs::BranchName,
    repository::{Repository, sql_error},
    selector::Revision,
    snapshot_identity::{Pin, Snapshot},
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
};
use uuid::Uuid;

mod reconcile;
mod tracking;
pub use reconcile::{ReconcileChoice, ReconcileComponent, TrackingReconcile};
pub use tracking::SnapshotTrackingRef;
pub(crate) use tracking::{TrackingExpectation, TrackingSource};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SnapshotPhase {
    Prepared,
    Published,
    Aborted,
}

#[derive(Debug)]
pub struct SnapshotIntent {
    pub operation: Uuid,
    pub reference: BranchName,
    pub expected: Option<ObjectId>,
    pub phase: SnapshotPhase,
    pub snapshot: Snapshot,
    pub revert_of: Option<ObjectId>,
    pub revert_components: Vec<Uuid>,
    pub workspace_origin: Option<Uuid>,
    pub workspace_base: Option<ObjectId>,
    pub patch_set: Option<ObjectId>,
    pub patch_source_snapshot: Option<ObjectId>,
}

#[derive(Clone, Copy)]
enum SnapshotOrigin<'a> {
    Ordinary,
    UnprotectedCreate,
    PatchSet {
        manifest: ObjectId,
        set: ObjectId,
        source: ObjectId,
    },
    ChangeSet(Uuid, ObjectId),
    Restack(&'a crate::change_sets::restack::RestackReceipt),
    Queue(&'a crate::change_sets::QueuePreparation),
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    Workspace {
        id: Uuid,
        manifest: ObjectId,
        base: ObjectId,
    },
    Revert {
        target: ObjectId,
        manifest: ObjectId,
        components: &'a BTreeSet<Uuid>,
    },
    Tracking {
        manifest: ObjectId,
        name: &'a BranchName,
        source: &'a TrackingSource,
        incoming: ObjectId,
    },
}

struct PendingPinGuard {
    project: Uuid,
    operation: Uuid,
    repos: Vec<Repository>,
    keep: bool,
}

impl Drop for PendingPinGuard {
    fn drop(&mut self) {
        if !self.keep {
            for repo in &self.repos {
                // Retention failures may leave conservative extra roots.
                let _ = repo.release_pending_project_pins(self.project, self.operation);
            }
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SnapshotSelector {
    Ref(BranchName),
    Tracking(BranchName),
    Id(ObjectId),
}

impl std::str::FromStr for SnapshotSelector {
    type Err = io::Error;
    fn from_str(value: &str) -> io::Result<Self> {
        if let Some(name) = value.strip_prefix("ref:") {
            return name.parse().map(Self::Ref).map_err(io::Error::other);
        }
        if let Some(name) = value.strip_prefix("tracking:") {
            return name.parse().map(Self::Tracking).map_err(io::Error::other);
        }
        if let Ok(id) = value.parse::<ObjectId>() {
            return Ok(Self::Id(id));
        }
        value.parse().map(Self::Ref).map_err(io::Error::other)
    }
}

pub(crate) const MAX_EXCHANGE_REFS: usize = 256;
type ExchangeRefs = Vec<(BranchName, ObjectId)>;
type ExchangeSelection = (
    Vec<Snapshot>,
    BTreeMap<ObjectId, ManifestVersion>,
    BTreeMap<Uuid, (Uuid, PathBuf)>,
);
pub(crate) struct SnapshotTrace<'a> {
    db: &'a Connection,
    bindings: BTreeMap<Uuid, (Uuid, PathBuf)>,
    manifest: Option<ManifestVersion>,
}

impl SnapshotTrace<'_> {
    pub(crate) fn get(&mut self, id: ObjectId) -> io::Result<Option<Snapshot>> {
        let Some(row) = read_snapshot_row(self.db, id)? else {
            return Ok(None);
        };
        let manifest = match self.manifest.take() {
            Some(manifest) if manifest.id == row.manifest => manifest,
            _ => load_manifest(self.db, row.manifest)?,
        };
        let exact = verify_snapshot_row(self.db, id, row, &manifest)?;
        self.manifest = Some(manifest);
        Ok(Some(exact))
    }

    pub(crate) fn manifest(&self, id: ObjectId) -> io::Result<&ManifestVersion> {
        self.manifest
            .as_ref()
            .filter(|manifest| manifest.id == id)
            .ok_or_else(|| invalid("historical Snapshot manifest is not loaded"))
    }

    pub(crate) fn bindings(&self) -> &BTreeMap<Uuid, (Uuid, PathBuf)> {
        &self.bindings
    }
}

/// Verified rows and manifests for one Project query read transaction.
pub(crate) struct SnapshotQueryReader<'a> {
    connection: &'a Connection,
    manifests: BTreeMap<ObjectId, ManifestVersion>,
    manifest_bytes: usize,
}
impl<'a> SnapshotQueryReader<'a> {
    pub(crate) fn new(connection: &'a Connection) -> Self {
        Self {
            connection,
            manifests: BTreeMap::new(),
            manifest_bytes: 0,
        }
    }

    pub(crate) fn select(&self, selector: &SnapshotSelector) -> io::Result<ObjectId> {
        snapshot_selection_id(self.connection, selector)
    }

    pub(crate) fn row(&mut self, id: ObjectId, remaining_pins: usize) -> io::Result<Snapshot> {
        let raw = read_snapshot_row(self.connection, id)?
            .ok_or_else(|| missing("Project snapshot query is missing a published Snapshot"))?;
        if raw.count > remaining_pins {
            return Err(invalid("Project snapshot query exceeds its pin budget"));
        }
        let manifest = portable_manifest(
            self.connection,
            &mut self.manifests,
            raw.manifest,
            &mut self.manifest_bytes,
        )?;
        verify_snapshot_row(self.connection, id, raw, manifest)
    }

    pub(crate) fn verify_published_operation(
        &self,
        operation: Uuid,
        base: ObjectId,
        result: &Snapshot,
    ) -> io::Result<()> {
        let intent = read_intent(self.connection, operation)?
            .ok_or_else(|| missing("Change Set publication operation is absent"))?;
        if intent.phase != SnapshotPhase::Published
            || intent.expected != Some(base)
            || intent.revert_of.is_some()
            || intent.workspace_origin.is_some()
            || intent.snapshot.id != result.id
            || intent.snapshot.content != result.content
            || intent.snapshot.pins != result.pins
        {
            return Err(invalid("Change Set does not match its published operation"));
        }
        Ok(())
    }

    pub(crate) fn manifest(&self, id: ObjectId) -> io::Result<&ManifestVersion> {
        self.manifests
            .get(&id)
            .ok_or_else(|| invalid("Project snapshot query has no verified manifest for a row"))
    }
}

impl Project {
    pub(crate) fn history_selection(
        &self,
        target: &SnapshotSelector,
        since: Option<&SnapshotSelector>,
    ) -> io::Result<(ExchangeSelection, Option<ObjectId>)> {
        let mut c = self.connection()?;
        let tx = c.transaction().map_err(sql_error)?;
        let exact = snapshot_selection_id(&tx, target)?;
        let baseline = since
            .map(|selector| resolve_snapshot(&tx, selector).map(|row| row.id))
            .transpose()?;
        Ok((
            collect_exchange_through::<true>(&tx, [exact], baseline)?,
            baseline,
        ))
    }

    pub(crate) fn with_snapshot_trace<T>(
        &self,
        selector: &SnapshotSelector,
        walk: impl FnOnce(Snapshot, SnapshotTrace<'_>) -> io::Result<T>,
    ) -> io::Result<T> {
        let mut db = self.connection()?;
        let tx = db.transaction().map_err(sql_error)?;
        let id = snapshot_selection_id(&tx, selector)?;
        let mut trace = SnapshotTrace {
            db: &tx,
            bindings: bindings(&tx)?,
            manifest: None,
        };
        let selected = trace
            .get(id)?
            .ok_or_else(|| missing("Project Snapshot does not exist"))?;
        walk(selected, trace)
    }

    /// Prove the exact recorded parent chain within the caller's edge budget.
    /// Only a verified manifest is reused; each intermediate Snapshot is
    /// reassembled from its own stored pins before trusting its parent.
    pub(crate) fn prove_snapshot_ancestor(
        &self,
        target: &Snapshot,
        ancestor: ObjectId,
        max_edges: usize,
    ) -> io::Result<bool> {
        if target.id == ancestor {
            return Ok(true);
        }
        let mut c = self.connection()?;
        let tx = c.transaction().map_err(sql_error)?;
        let mut pending = target.parents.first().copied();
        let mut cached: Option<ManifestVersion> = None;
        for _ in 0..max_edges {
            let Some(id) = pending else {
                break;
            };
            let Some(row) = read_snapshot_row(&tx, id)? else {
                break;
            };
            let manifest = match cached.take() {
                Some(manifest) if manifest.id == row.manifest => manifest,
                _ => load_manifest(&tx, row.manifest)?,
            };
            let exact = verify_snapshot_row(&tx, id, row, &manifest)?;
            if exact.id == ancestor {
                return Ok(true);
            }
            pending = exact.parents.first().copied();
            cached = Some(manifest);
        }
        Ok(false)
    }

    pub(crate) fn snapshot_comparison(
        &self,
        before: &SnapshotSelector,
        after: &SnapshotSelector,
    ) -> io::Result<crate::project_diff::Comparison> {
        let mut c = self.connection()?;
        let tx = c.transaction().map_err(sql_error)?;
        comparison_at(&tx, before, after, true)
    }

    pub(crate) fn workspace_snapshot_comparison(
        &self,
        from: &str,
        to: &str,
        include_bindings: bool,
    ) -> io::Result<(
        crate::project_workspace::WorkspaceView,
        crate::project_workspace::WorkspaceView,
        crate::project_diff::Comparison,
    )> {
        use crate::project_workspace::read_view;
        let mut c = self.connection()?;
        let tx = c.transaction().map_err(sql_error)?;
        let before = read_view(&tx, Some(from))?;
        let after = read_view(&tx, Some(to))?;
        let comparison = comparison_at(
            &tx,
            &SnapshotSelector::Id(before.snapshot),
            &SnapshotSelector::Id(after.snapshot),
            include_bindings,
        )?;
        Ok((before, after, comparison))
    }

    pub(crate) fn exchange_selection(
        &self,
        selector: &SnapshotSelector,
    ) -> io::Result<ExchangeSelection> {
        let mut c = self.connection()?;
        let tx = c.transaction().map_err(sql_error)?;
        let id = snapshot_selection_id(&tx, selector)?;
        collect_exchange::<true>(&tx, [id])
    }

    /// Read both bisect refs and verify the inclusive bracket in one
    /// catalog snapshot. Ancestry before its verified good bound is not
    /// part of the question being asked.
    pub(crate) fn bisect_exchange_history(
        &self,
        good: &SnapshotSelector,
        bad: &SnapshotSelector,
    ) -> io::Result<(Vec<Snapshot>, BTreeMap<ObjectId, ManifestVersion>)> {
        let mut c = self.connection()?;
        let tx = c.transaction().map_err(sql_error)?;
        let target = snapshot_selection_id(&tx, bad)?;
        let from = snapshot_selection_id(&tx, good)?;
        let (history, manifests, _) = collect_exchange_through::<true>(&tx, [target], Some(from))?;
        Ok((history, manifests))
    }

    pub(crate) fn exchange_ref_selection(&self) -> io::Result<(ExchangeRefs, ExchangeSelection)> {
        self.exchange_named_refs(&[])
    }

    pub(crate) fn exchange_named_refs(
        &self,
        names: &[BranchName],
    ) -> io::Result<(ExchangeRefs, ExchangeSelection)> {
        let mut c = self.connection()?;
        let tx = c.transaction().map_err(sql_error)?;
        let refs = if names.is_empty() {
            list_snapshot_refs(&tx, MAX_EXCHANGE_REFS + 1)?
        } else {
            if names.len() > MAX_EXCHANGE_REFS {
                return Err(invalid("Project ref archive selects too many refs"));
            }
            let mut selected: Vec<_> = names.iter().collect();
            selected.sort_unstable_by(|a, b| a.as_str().cmp(b.as_str()));
            if selected.windows(2).any(|pair| pair[0] == pair[1]) {
                return Err(invalid("Project ref archive selects a duplicate ref"));
            }
            selected
                .into_iter()
                .map(|name| {
                    let id = read_ref(&tx, name)?
                        .ok_or_else(|| missing("selected Project ref does not exist"))?;
                    Ok((name.clone(), id))
                })
                .collect::<io::Result<_>>()?
        };
        if refs.is_empty() || refs.len() > MAX_EXCHANGE_REFS {
            return Err(invalid("Project ref archive requires 1–256 published refs"));
        }
        let selection = collect_exchange::<true>(&tx, refs.iter().map(|(_, id)| *id))?;
        Ok((refs, selection))
    }

    pub(crate) fn install_exchange(
        &self,
        references: &[(BranchName, ObjectId)],
        primary: ObjectId,
        history: &[Snapshot],
        manifests: &BTreeMap<ObjectId, ManifestVersion>,
        repositories: &BTreeMap<Uuid, Repository>,
        final_project: &Path,
    ) -> io::Result<()> {
        let mut db = self.connection()?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        create_schema(&tx)?;
        let mut written = BTreeSet::new();
        let mut registered = BTreeSet::new();
        let mut bound = BTreeSet::new();
        let mut snapshot_insert = tx.prepare(
            "INSERT INTO snapshots(id,manifest,parent,content,pin_count,operation) VALUES(?1,?2,?3,?4,?5,?6)"
        ).map_err(sql_error)?;
        let mut pin_insert = tx.prepare(
            "INSERT INTO snapshot_pins(snapshot,component,repository,commit_id,tree_id) VALUES(?1,?2,?3,?4,?5)"
        ).map_err(sql_error)?;
        let mut retained: BTreeMap<Uuid, Vec<(Uuid, Pin)>> = BTreeMap::new();
        for snapshot in history {
            let manifest = manifests
                .get(&snapshot.manifest)
                .ok_or_else(|| invalid("missing restored manifest"))?;
            let parent = snapshot.parents.first().copied();
            if snapshot.parents.len() > 1
                || parent.is_some_and(|id| !written.contains(&id))
                || !written.insert(snapshot.id)
            {
                return Err(invalid(
                    "restored Snapshot ancestry is disconnected or duplicated",
                ));
            }
            if registered.insert(manifest.id)
                && crate::project::register_manifest(&tx, &manifest.manifest)? != manifest.id
            {
                return Err(invalid("restored manifest identity does not match"));
            }
            let op = Uuid::new_v4();
            snapshot_insert
                .execute(params![
                    &snapshot.id.0[..],
                    &snapshot.manifest.0[..],
                    parent.as_ref().map(|id| &id.0[..]),
                    &snapshot.content.0[..],
                    snapshot.pins.len(),
                    op.to_string()
                ])
                .map_err(sql_error)?;
            for (component, pin) in manifest.manifest.components.iter().zip(&snapshot.pins) {
                let repo = repositories
                    .get(&pin.repository)
                    .ok_or_else(|| invalid("missing restored repository"))?;
                retained.entry(pin.repository).or_default().push((op, *pin));
                if bound.insert(component.id) {
                    crate::project::write_exchange_binding(
                        &tx,
                        component,
                        repo,
                        &self.info().root,
                        final_project,
                    )?;
                }
                pin_insert
                    .execute(params![
                        &snapshot.id.0[..],
                        pin.component.to_string(),
                        pin.repository.to_string(),
                        &pin.commit.0[..],
                        &pin.tree.0[..]
                    ])
                    .map_err(sql_error)?;
            }
            let stored = read_snapshot_row(&tx, snapshot.id)?
                .ok_or_else(|| invalid("missing restored Snapshot row"))?;
            if verify_snapshot_row(&tx, snapshot.id, stored, manifest)? != *snapshot {
                return Err(invalid(
                    "restored Snapshot differs from its verified selection",
                ));
            }
        }
        drop(snapshot_insert);
        drop(pin_insert);
        for (id, pins) in retained {
            repositories
                .get(&id)
                .ok_or_else(|| invalid("missing retention repository"))?
                .retain_exchange_pins(self.info().id, &pins)?;
        }
        let current = history
            .iter()
            .find(|s| s.id == primary)
            .and_then(|s| manifests.get(&s.manifest))
            .ok_or_else(|| invalid("missing restored primary manifest"))?;
        crate::project::advance_manifest(&tx, &current.manifest)?;
        if references.is_empty() || !references.iter().any(|(_, id)| *id == primary) {
            return Err(invalid("missing restored primary ref"));
        }
        for (reference, head) in references {
            if !written.contains(head) {
                return Err(invalid("restored ref selects a missing Snapshot"));
            }
            tx.execute(
                "INSERT INTO snapshot_refs(name,id) VALUES(?1,?2)",
                params![reference.as_str(), &head.0[..]],
            )
            .map_err(sql_error)?;
        }
        tx.commit().map_err(sql_error)
    }

    pub fn snapshot_ref(&self, name: &BranchName) -> io::Result<Option<ObjectId>> {
        read_ref(&self.connection()?, name)
    }

    pub fn snapshot_refs(&self, limit: usize) -> io::Result<Vec<(BranchName, ObjectId)>> {
        if limit > 1000 {
            return Err(invalid("Snapshot ref listing limit cannot exceed 1000"));
        }
        list_snapshot_refs(&self.connection()?, limit)
    }

    /// Create an independent ref to an already published Snapshot, without republishing it.
    pub fn fork_snapshot(
        &self,
        name: &BranchName,
        from: &SnapshotSelector,
    ) -> io::Result<ObjectId> {
        let mut c = self.connection()?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let selected = resolve_snapshot(&tx, from)?;
        if tracking::tracking_only(&tx, selected.id)? {
            return Err(invalid(
                "fetched Snapshots need a local prepare-tracking proposal before publication",
            ));
        }
        #[cfg(unix)]
        crate::project_events::ensure_outbox(&tx)?;
        if tx
            .execute(
                "INSERT INTO snapshot_refs(name,id) VALUES(?1,?2) ON CONFLICT(name) DO NOTHING",
                params![name.as_str(), &selected.id.0[..]],
            )
            .map_err(sql_error)?
            != 1
        {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Project Snapshot ref already exists",
            ));
        }
        tx.commit().map_err(sql_error)?;
        #[cfg(unix)]
        crate::project_events::notify(&c, name);
        crate::deployment_events::project_ref_committed(self, name);
        Ok(selected.id)
    }

    pub fn resolve_snapshot(&self, value: &SnapshotSelector) -> io::Result<Snapshot> {
        let mut c = self.connection()?;
        let tx = c.transaction().map_err(sql_error)?;
        resolve_snapshot(&tx, value)
    }

    pub fn snapshot_pair(
        &self,
        left: &SnapshotSelector,
        right: &SnapshotSelector,
    ) -> io::Result<(Snapshot, Snapshot)> {
        let mut c = self.connection()?;
        let tx = c.transaction().map_err(sql_error)?;
        Ok((resolve_snapshot(&tx, left)?, resolve_snapshot(&tx, right)?))
    }

    pub fn snapshot(&self, id: ObjectId) -> io::Result<Option<Snapshot>> {
        let mut c = self.connection()?;
        let tx = c.transaction().map_err(sql_error)?;
        read_snapshot(&tx, id)
    }

    pub fn snapshots(&self, limit: usize) -> io::Result<Vec<Snapshot>> {
        if limit > 1000 {
            return Err(invalid("Snapshot listing limit cannot exceed 1000"));
        }
        let mut db = self.connection()?;
        let tx = db.transaction().map_err(sql_error)?;
        if version(&tx)? < 2 {
            return Ok(Vec::new());
        }
        let ids = {
            let sql = if tracking::has_tracking_only(&tx)? {
                "SELECT s.id FROM snapshots s
                 WHERE NOT EXISTS(SELECT 1 FROM snapshot_tracking_only t WHERE t.id=s.id)
                 ORDER BY s.sequence DESC LIMIT ?1"
            } else {
                "SELECT id FROM snapshots ORDER BY sequence DESC LIMIT ?1"
            };
            let mut q = tx.prepare(sql).map_err(sql_error)?;
            q.query_map([limit], |r| r.get::<_, Vec<u8>>(0))
                .map_err(sql_error)?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(sql_error)?
        };
        ids.into_iter()
            .map(|bytes| {
                read_snapshot(&tx, oid(bytes)?)?
                    .ok_or_else(|| invalid("Snapshot disappeared within its read transaction"))
            })
            .collect()
    }

    pub fn prepare_snapshot(
        &self,
        reference: &BranchName,
        expected: Option<ObjectId>,
        overrides: &BTreeMap<String, Revision>,
    ) -> io::Result<SnapshotIntent> {
        self.prepare_snapshot_inner(reference, expected, overrides, SnapshotOrigin::Ordinary)
    }

    /// The one-step CLI must not leave a proposal on protected Projects.
    pub fn prepare_unprotected_snapshot(
        &self,
        reference: &BranchName,
        expected: Option<ObjectId>,
        overrides: &BTreeMap<String, Revision>,
    ) -> io::Result<SnapshotIntent> {
        self.prepare_snapshot_inner(
            reference,
            expected,
            overrides,
            SnapshotOrigin::UnprotectedCreate,
        )
    }

    /// Propose a three-way composition of exact component pins through the
    /// ordinary local Snapshot lifecycle, without inheriting upstream CI.
    pub fn prepare_snapshot_from_tracking(
        &self,
        name: &BranchName,
        reference: &BranchName,
        expected_local: ObjectId,
        expected_incoming: ObjectId,
    ) -> io::Result<SnapshotIntent> {
        let plan = reconcile::plan(self, name, reference, expected_local, expected_incoming)?;
        if plan.receipt.conflicts != 0 {
            return Err(stale(
                "component pins conflict; inspect project snapshot plan-tracking and resolve explicitly",
            ));
        }
        if plan.receipt.incoming_changes == 0 {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "no incoming component changes to reconcile",
            ));
        }
        self.prepare_snapshot_inner(
            reference,
            Some(expected_local),
            &plan.revisions,
            SnapshotOrigin::Tracking {
                manifest: plan.manifest,
                name,
                source: &plan.source,
                incoming: expected_incoming,
            },
        )
    }

    pub(crate) fn prepare_queued_snapshot(
        &self,
        reference: &BranchName,
        expected: ObjectId,
        pins: &BTreeMap<String, Revision>,
        proof: &crate::change_sets::QueuePreparation,
    ) -> io::Result<SnapshotIntent> {
        self.prepare_snapshot_inner(
            reference,
            Some(expected),
            pins,
            SnapshotOrigin::Queue(proof),
        )
    }

    pub(crate) fn prepare_linked_snapshot(
        &self,
        reference: &BranchName,
        expected: Option<ObjectId>,
        overrides: &BTreeMap<String, Revision>,
        linked: Option<(Uuid, ObjectId)>,
    ) -> io::Result<SnapshotIntent> {
        let origin = linked.map_or(SnapshotOrigin::Ordinary, |(id, selection)| {
            SnapshotOrigin::ChangeSet(id, selection)
        });
        self.prepare_snapshot_inner(reference, expected, overrides, origin)
    }

    pub(crate) fn prepare_restacked_snapshot(
        &self,
        reference: &BranchName,
        expected: ObjectId,
        overrides: &BTreeMap<String, Revision>,
        proof: &crate::change_sets::restack::RestackReceipt,
    ) -> io::Result<SnapshotIntent> {
        self.prepare_snapshot_inner(
            reference,
            Some(expected),
            overrides,
            SnapshotOrigin::Restack(proof),
        )
    }

    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    pub(crate) fn prepare_snapshot_from_writable_workspace(
        &self,
        reference: &BranchName,
        expected: ObjectId,
        overrides: &BTreeMap<String, Revision>,
        workspace: Uuid,
        manifest: ObjectId,
        workspace_base: ObjectId,
    ) -> io::Result<SnapshotIntent> {
        self.prepare_snapshot_inner(
            reference,
            Some(expected),
            overrides,
            SnapshotOrigin::Workspace {
                id: workspace,
                manifest,
                base: workspace_base,
            },
        )
    }

    /// Prepare a new descendant with a previously published ancestor's exact pins.
    /// Component branches and working files never move.
    pub fn prepare_snapshot_revert(
        &self,
        reference: &BranchName,
        expected: ObjectId,
        target: &SnapshotSelector,
    ) -> io::Result<SnapshotIntent> {
        self.prepare_snapshot_revert_selection(reference, expected, target, None)
    }

    /// Revert exact selected pins to one published ancestor, while retaining
    /// all other pins from the expected current Snapshot. No owner ref moves.
    pub fn prepare_snapshot_revert_components(
        &self,
        reference: &BranchName,
        expected: ObjectId,
        target: &SnapshotSelector,
        components: &[String],
        include_dependencies: bool,
    ) -> io::Result<SnapshotIntent> {
        self.prepare_snapshot_revert_selection(
            reference,
            expected,
            target,
            Some((components, include_dependencies)),
        )
    }

    fn prepare_snapshot_revert_selection(
        &self,
        reference: &BranchName,
        expected: ObjectId,
        target: &SnapshotSelector,
        selection: Option<(&[String], bool)>,
    ) -> io::Result<SnapshotIntent> {
        let mut db = self.connection()?;
        let tx = db.transaction().map_err(sql_error)?;
        if read_ref(&tx, reference)? != Some(expected) {
            return Err(stale("Project ref changed before Snapshot revert"));
        }
        let selected = resolve_snapshot(&tx, target)?;
        if selected.id == expected {
            return Err(invalid(
                "Snapshot revert requires an older ancestor, not the current tip",
            ));
        }
        let manifest = load_current(&tx)?;
        let parent =
            read_snapshot(&tx, expected)?.ok_or_else(|| invalid("missing current Snapshot"))?;
        if parent.manifest != manifest.id
            || (selection.is_none() && selected.manifest != manifest.id)
        {
            return Err(stale(
                "Snapshot revert requires the expected current composition; a whole revert also requires the same historical composition",
            ));
        }
        verify_snapshot_ancestry(&tx, &parent, selected.id, &manifest, 65_536)?;
        let selected_components = selection
            .map(|(paths, dependencies)| {
                crate::project_workspace::select_components(&manifest.manifest, paths, dependencies)
            })
            .transpose()?
            .unwrap_or_default();
        let historical: BTreeMap<_, _> = selected.pins.iter().map(|p| (p.component, p)).collect();
        let current: BTreeMap<_, _> = parent.pins.iter().map(|p| (p.component, p)).collect();
        let mut overrides = BTreeMap::new();
        let mut changed = false;
        for component in &manifest.manifest.components {
            if !selected_components.is_empty() && !selected_components.contains(&component.id) {
                continue;
            }
            let pin = historical
                .get(&component.id)
                .ok_or_else(|| invalid("Snapshot revert target is missing a selected component"))?;
            if pin.repository != component.repository {
                return Err(invalid(
                    "Snapshot revert target names a different repository",
                ));
            }
            changed |= current.get(&component.id) != Some(pin);
            overrides.insert(component.name.clone(), Revision::Commit(pin.commit));
        }
        if !selected_components.is_empty() && !changed {
            return Err(invalid(
                "selected components already have the ancestor's exact pins",
            ));
        }
        tx.commit().map_err(sql_error)?;
        self.prepare_snapshot_inner(
            reference,
            Some(expected),
            &overrides,
            SnapshotOrigin::Revert {
                target: selected.id,
                manifest: manifest.id,
                components: &selected_components,
            },
        )
    }

    pub(crate) fn prepare_snapshot_from_patch_set(
        &self,
        reference: &BranchName,
        expected: ObjectId,
        manifest: ObjectId,
        set: ObjectId,
        source: ObjectId,
        overrides: &BTreeMap<String, Revision>,
    ) -> io::Result<SnapshotIntent> {
        self.prepare_snapshot_inner(
            reference,
            Some(expected),
            overrides,
            SnapshotOrigin::PatchSet {
                manifest,
                set,
                source,
            },
        )
    }

    fn prepare_snapshot_inner(
        &self,
        reference: &BranchName,
        expected: Option<ObjectId>,
        overrides: &BTreeMap<String, Revision>,
        origin: SnapshotOrigin<'_>,
    ) -> io::Result<SnapshotIntent> {
        let mut db = self.connection()?;
        let tx = db.transaction().map_err(sql_error)?;
        let manifest = load_current(&tx)?;
        if let (SnapshotOrigin::UnprotectedCreate, Some(pipeline)) =
            (&origin, &manifest.manifest.required_pipeline)
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "Project requires a successful Run of pipeline {pipeline} before publication; use project snapshot prepare, run with --proposal, attest, then resume"
                ),
            ));
        }
        if read_ref(&tx, reference)? != expected {
            return Err(stale("Project ref changed before Snapshot preparation"));
        }
        if let SnapshotOrigin::Tracking {
            manifest: captured,
            name,
            source,
            incoming,
        } = origin
        {
            let tracking = tracking::read_tracking(&tx, name)?;
            if manifest.id != captured
                || !tracking.is_some_and(|row| row.head == incoming && &row.source == source)
            {
                return Err(stale(
                    "Project layout or tracking ref changed before proposal preparation",
                ));
            }
        }
        let (patch_set, patch_source_snapshot) = if let SnapshotOrigin::PatchSet {
            manifest: captured,
            set,
            source,
        } = origin
        {
            if captured != manifest.id || expected.is_none() || overrides.is_empty() {
                return Err(stale(
                    "Project layout or patch base changed before preparation",
                ));
            }
            (Some(set), (Some(source) != expected).then_some(source))
        } else {
            (None, None)
        };
        let local = bindings(&tx)?;
        let parent = expected
            .map(|id| read_snapshot(&tx, id))
            .transpose()?
            .flatten();
        if expected.is_some() && parent.is_none() {
            return Err(invalid("Project ref points at a missing Snapshot"));
        }
        if matches!(origin, SnapshotOrigin::ChangeSet(..))
            && parent
                .as_ref()
                .is_none_or(|value| value.manifest != manifest.id)
        {
            return Err(stale("Change Set base manifest has changed"));
        }
        if let SnapshotOrigin::Queue(proof) = origin {
            if manifest.id.to_string() != proof.manifest
                || manifest.manifest.required_pipeline.is_none()
            {
                return Err(stale(
                    "queue preparation requires the same exact protected Project manifest",
                ));
            }
        }
        if let SnapshotOrigin::Restack(proof) = origin {
            if manifest.id.to_string() != proof.manifest
                || parent
                    .as_ref()
                    .is_none_or(|value| value.manifest != manifest.id)
            {
                return Err(stale("Project manifest changed since the restack target"));
            }
        }
        let workspace_source: Option<(Uuid, ObjectId)> = match origin {
            #[cfg(any(target_os = "linux", target_os = "macos", windows))]
            SnapshotOrigin::Workspace {
                id,
                manifest: captured,
                base,
            } => {
                if manifest.id != captured {
                    return Err(stale(
                        "Project composition changed since writable workspace provisioning",
                    ));
                }
                Some((id, base))
            }
            _ => None,
        };
        let (revert_of, revert_components) = match origin {
            SnapshotOrigin::Revert {
                target,
                manifest: captured,
                components,
            } => {
                if manifest.id != captured {
                    return Err(stale("Project composition changed during Snapshot revert"));
                }
                (Some(target), components.iter().copied().collect::<Vec<_>>())
            }
            _ => (None, Vec::new()),
        };
        tx.commit().map_err(sql_error)?;
        let prior: BTreeMap<_, _> = parent
            .as_ref()
            .map(|p| p.pins.iter().map(|pin| (pin.component, *pin)).collect())
            .unwrap_or_default();
        if overrides
            .keys()
            .any(|n| !manifest.manifest.components.iter().any(|c| &c.name == n))
        {
            return Err(invalid("Snapshot selector names an unknown component"));
        }
        let mut pins = Vec::new();
        let mut changing_refs = Vec::new();
        for component in &manifest.manifest.components {
            let repo = bound_repository(&local, component.id, component.repository)?;
            let revision = match overrides.get(&component.name) {
                Some(revision) => revision.clone(),
                None => prior
                    .get(&component.id)
                    .filter(|p| p.repository == component.repository)
                    .map(|old| Revision::Commit(old.commit))
                    .unwrap_or(Revision::Current),
            };
            let selected = repo.inspect_revision(&revision)?;
            pins.push(Pin {
                component: component.id,
                repository: component.repository,
                commit: selected.id,
                tree: selected.commit.root,
            });
            if matches!(revision, Revision::Current | Revision::Branch(_)) {
                changing_refs.push((repo, revision, selected.id));
            }
        }
        for (repo, revision, id) in changing_refs {
            if repo.inspect_revision(&revision)?.id != id {
                return Err(stale(
                    "a selected component ref changed; prepare a fresh Snapshot explicitly",
                ));
            }
        }
        let snapshot = Snapshot::assemble(&manifest, expected.into_iter().collect(), pins)?;
        let op = Uuid::new_v4();
        let mut roots = PendingPinGuard {
            project: self.info().id,
            operation: op,
            repos: Vec::new(),
            keep: false,
        };
        for pin in &snapshot.pins {
            let repo = bound_repository(&local, pin.component, pin.repository)?;
            repo.hold_pending_project_pin(roots.project, op, pin)?;
            roots.repos.push(repo);
        }
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        if load_current(&tx)?.id != manifest.id || read_ref(&tx, reference)? != expected {
            return Err(stale("Project manifest or ref changed during preparation"));
        }
        let bound_now = bindings(&tx)?;
        if snapshot
            .pins
            .iter()
            .any(|pin| bound_now.get(&pin.component) != local.get(&pin.component))
        {
            return Err(stale(
                "component binding changed before Snapshot preparation",
            ));
        }
        create_schema(&tx)?;
        tx.execute(
            "INSERT INTO snapshot_intents(operation,reference,expected,manifest,id,content,phase,pin_count)
             VALUES(?1,?2,?3,?4,?5,?6,1,?7)",
            params![op.to_string(),reference.as_str(),expected.map(|id|id.0.to_vec()),
                &manifest.id.0[..],&snapshot.id.0[..],&snapshot.content.0[..],snapshot.pins.len()],
        ).map_err(sql_error)?;
        {
            let mut put = tx
                .prepare("INSERT INTO snapshot_intent_pins VALUES(?1,?2,?3,?4,?5)")
                .map_err(sql_error)?;
            for pin in &snapshot.pins {
                put.execute(params![
                    op.to_string(),
                    pin.component.to_string(),
                    pin.repository.to_string(),
                    &pin.commit.0[..],
                    &pin.tree.0[..]
                ])
                .map_err(sql_error)?;
            }
        }
        if let SnapshotOrigin::Tracking {
            source, incoming, ..
        } = origin
        {
            reconcile::record(&tx, op, snapshot.id, source, incoming)?;
        }
        if let SnapshotOrigin::ChangeSet(id, selection) = origin {
            crate::change_sets::associate(&tx, id, selection, expected, op)?;
        }
        if let SnapshotOrigin::Queue(proof) = origin {
            crate::change_sets::record_queue_preparation(
                &tx,
                self.info().id,
                op,
                &snapshot,
                proof,
            )?;
        }
        if let SnapshotOrigin::Restack(proof) = origin {
            let base = parent
                .as_ref()
                .ok_or_else(|| invalid("restack needs a published parent"))?;
            crate::change_sets::restack::record(&tx, op, base, &snapshot, proof)?;
        }
        if let Some((workspace, workspace_base)) = workspace_source {
            let Some(base) = expected else {
                return Err(invalid(
                    "a workspace proposal needs its exact published base",
                ));
            };
            if !crate::project_writable_workspace::still_registered(&tx, workspace, workspace_base)?
            {
                return Err(stale(
                    "writable workspace registration changed during Snapshot preparation",
                ));
            }
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS snapshot_workspace_sources(
                    operation TEXT PRIMARY KEY REFERENCES snapshot_intents(operation),
                    workspace TEXT NOT NULL CHECK(length(workspace)=36)
                ) WITHOUT ROWID, STRICT;",
            )
            .map_err(sql_error)?;
            tx.execute(
                "INSERT INTO snapshot_workspace_sources VALUES(?1,?2)",
                params![op.to_string(), workspace.to_string()],
            )
            .map_err(sql_error)?;
            if workspace_base != base {
                // Supplemental provenance only. The target ref expectation,
                // exact selected pins and qualification are unchanged.
                tx.execute_batch(
                    "CREATE TABLE IF NOT EXISTS snapshot_workspace_bases(
                        operation TEXT PRIMARY KEY REFERENCES snapshot_workspace_sources(operation),
                        base BLOB NOT NULL REFERENCES snapshots(id) CHECK(length(base)=32)
                    ) WITHOUT ROWID, STRICT;",
                )
                .map_err(sql_error)?;
                tx.execute(
                    "INSERT INTO snapshot_workspace_bases VALUES(?1,?2)",
                    params![op.to_string(), &workspace_base.0[..]],
                )
                .map_err(sql_error)?;
            }
        }
        if let Some(target) = revert_of {
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS snapshot_reverts(
                    operation TEXT PRIMARY KEY REFERENCES snapshot_intents(operation),
                    target BLOB NOT NULL REFERENCES snapshots(id) CHECK(length(target)=32)
                ) WITHOUT ROWID, STRICT;",
            )
            .map_err(sql_error)?;
            tx.execute(
                "INSERT INTO snapshot_reverts VALUES(?1,?2)",
                params![op.to_string(), &target.0[..]],
            )
            .map_err(sql_error)?;
        }
        if !revert_components.is_empty() {
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS snapshot_revert_scopes(
                    operation TEXT PRIMARY KEY REFERENCES snapshot_reverts(operation),
                    components TEXT NOT NULL CHECK(length(components) BETWEEN 3 AND 40960)
                ) WITHOUT ROWID, STRICT;",
            )
            .map_err(sql_error)?;
            tx.execute(
                "INSERT INTO snapshot_revert_scopes VALUES(?1,?2)",
                params![
                    op.to_string(),
                    serde_json::to_string(&revert_components).map_err(io::Error::other)?
                ],
            )
            .map_err(sql_error)?;
        }
        if let Some(set) = patch_set {
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS snapshot_patch_sources(
                    operation TEXT PRIMARY KEY REFERENCES snapshot_intents(operation),
                    patch_set BLOB NOT NULL CHECK(length(patch_set)=32),
                    binding BLOB NOT NULL CHECK(length(binding)=32)
                ) WITHOUT ROWID, STRICT;",
            )
            .map_err(sql_error)?;
            let binding = patch_source_snapshot.map_or_else(
                || patch_source_binding(op, snapshot.id, set),
                |source| patch_base_binding(op, snapshot.id, set, source),
            );
            tx.execute(
                "INSERT INTO snapshot_patch_sources VALUES(?1,?2,?3)",
                params![op.to_string(), &set.0[..], &binding.0[..]],
            )
            .map_err(sql_error)?;
            if let Some(source) = patch_source_snapshot {
                tx.execute_batch(
                    "CREATE TABLE IF NOT EXISTS snapshot_patch_bases(
                        operation TEXT PRIMARY KEY REFERENCES snapshot_patch_sources(operation),
                        source BLOB NOT NULL REFERENCES snapshots(id) CHECK(length(source)=32)
                    ) WITHOUT ROWID, STRICT;",
                )
                .map_err(sql_error)?;
                tx.execute(
                    "INSERT INTO snapshot_patch_bases VALUES(?1,?2)",
                    params![op.to_string(), &source.0[..]],
                )
                .map_err(sql_error)?;
            }
        }
        // A crash or uncertain commit may already have made the intent visible.
        // Keep all roots in that case; abort or publication releases them.
        roots.keep = true;
        tx.commit().map_err(sql_error)?;
        Ok(SnapshotIntent {
            operation: op,
            reference: reference.clone(),
            expected,
            phase: SnapshotPhase::Prepared,
            snapshot,
            revert_of,
            revert_components,
            patch_set,
            patch_source_snapshot,
            workspace_origin: workspace_source.map(|(workspace, _)| workspace),
            workspace_base: workspace_source
                .and_then(|(_, base)| (Some(base) != expected).then_some(base)),
        })
    }

    pub fn snapshot_intent(&self, operation: Uuid) -> io::Result<Option<SnapshotIntent>> {
        let mut c = self.connection()?;
        let tx = c.transaction().map_err(sql_error)?;
        read_intent(&tx, operation)
    }

    pub fn snapshot_intents(&self, limit: usize) -> io::Result<Vec<SnapshotIntent>> {
        if limit > 1000 {
            return Err(invalid("Snapshot intent listing limit cannot exceed 1000"));
        }
        let mut c = self.connection()?;
        let tx = c.transaction().map_err(sql_error)?;
        if version(&tx)? < 2 {
            return Ok(Vec::new());
        }
        let ids = {
            let mut q=tx.prepare("SELECT operation FROM snapshot_intents WHERE phase=1 ORDER BY sequence DESC LIMIT ?1").map_err(sql_error)?;
            q.query_map([limit], |r| r.get::<_, String>(0))
                .map_err(sql_error)?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(sql_error)?
        };
        ids.into_iter()
            .map(|id| {
                read_intent(&tx, uuid(&id)?)?.ok_or_else(|| {
                    invalid("Snapshot intent disappeared within its read transaction")
                })
            })
            .collect()
    }

    pub fn resume_snapshot(&self, operation: Uuid) -> io::Result<Snapshot> {
        self.resume_snapshot_with_object_budget(operation, None)
    }

    /// Widen the caller's typed graph admission without changing any pins,
    /// authority policy, or publication ordering of the prepared operation.
    pub fn resume_snapshot_with_object_budget(
        &self,
        operation: Uuid,
        object_budget: Option<usize>,
    ) -> io::Result<Snapshot> {
        self.resume_snapshot_with(
            operation,
            crate::verify::graph_budget(object_budget)?,
            |_, _| {},
        )
    }

    fn resume_snapshot_with(
        &self,
        operation: Uuid,
        object_budget: usize,
        mut cut: impl FnMut(&str, usize),
    ) -> io::Result<Snapshot> {
        let mut db = self.connection()?;
        let snapshot = db.transaction().map_err(sql_error)?;
        let intent = read_intent(&snapshot, operation)?
            .ok_or_else(|| missing("Snapshot intent not found"))?;
        if intent.phase == SnapshotPhase::Aborted {
            return Err(stale("Snapshot intent was aborted"));
        }
        if intent.phase == SnapshotPhase::Published {
            let published = read_snapshot(&snapshot, intent.snapshot.id)?
                .ok_or_else(|| invalid("published Snapshot is missing"))?;
            let local = bindings(&snapshot).ok();
            snapshot.commit().map_err(sql_error)?;
            if let Some(local) = local {
                for pin in &published.pins {
                    if let Ok(repo) = bound_repository(&local, pin.component, pin.repository) {
                        let _ = repo.release_pending_project_pins(self.info().id, operation);
                    }
                }
            }
            return Ok(published);
        }
        if load_current(&snapshot)?.id != intent.snapshot.manifest
            || read_ref(&snapshot, &intent.reference)? != intent.expected
        {
            return Err(stale(
                "Snapshot base ref or manifest changed; no replacement was substituted",
            ));
        }
        let policy = load_manifest(&snapshot, intent.snapshot.manifest)?
            .manifest
            .required_pipeline;
        crate::validation::require(&snapshot, &intent, policy.as_deref())?;
        let locations = bindings(&snapshot)?;
        snapshot.commit().map_err(sql_error)?;
        cut("before-pins", 0);
        let mut held = Vec::new();
        for (i, pin) in intent.snapshot.pins.iter().enumerate() {
            let repo = bound_repository(&locations, pin.component, pin.repository)?;
            repo.retain_project_pin(self.info().id, operation, pin, object_budget)?;
            if !repo.has_project_pin(self.info().id, operation, pin)? {
                return Err(invalid("component pin did not persist"));
            }
            held.push(repo);
            cut("after-pin", i);
        }
        // Pin records are append-only. Recheck them before the Project state
        // transition; no longer holding Repo connections does not unpin them.
        for (repo, pin) in held.iter().zip(&intent.snapshot.pins) {
            if !repo.has_project_pin(self.info().id, operation, pin)? {
                return Err(invalid("component pin disappeared"));
            }
        }
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let durable =
            read_intent(&tx, operation)?.ok_or_else(|| missing("Snapshot intent not found"))?;
        match durable.phase {
            SnapshotPhase::Aborted => return Err(stale("Snapshot intent was aborted")),
            SnapshotPhase::Published => {
                let published = read_snapshot(&tx, durable.snapshot.id)?
                    .ok_or_else(|| invalid("published Snapshot missing"))?;
                tx.commit().map_err(sql_error)?;
                for repo in &held {
                    let _ = repo.release_pending_project_pins(self.info().id, operation);
                }
                return Ok(published);
            }
            SnapshotPhase::Prepared => (),
        }
        if durable.snapshot != intent.snapshot
            || durable.reference != intent.reference
            || durable.expected != intent.expected
            || durable.revert_of != intent.revert_of
            || durable.revert_components != intent.revert_components
            || durable.patch_set != intent.patch_set
            || durable.patch_source_snapshot != intent.patch_source_snapshot
            || durable.workspace_origin != intent.workspace_origin
            || durable.workspace_base != intent.workspace_base
            || load_current(&tx)?.id != intent.snapshot.manifest
            || read_ref(&tx, &intent.reference)? != intent.expected
        {
            return Err(stale(
                "Snapshot expected state changed during pin preparation",
            ));
        }
        let current_locations = bindings(&tx)?;
        if intent
            .snapshot
            .pins
            .iter()
            .any(|pin| current_locations.get(&pin.component) != locations.get(&pin.component))
        {
            return Err(stale(
                "Project component binding changed; retry the exact Snapshot pins",
            ));
        }
        crate::validation::require(&tx, &intent, policy.as_deref())?;
        publish(&tx, &intent)?;
        cut("before-publication", 0);
        tx.commit().map_err(sql_error)?;
        cut("after-publication", 0);
        for repo in &held {
            let _ = repo.release_pending_project_pins(self.info().id, operation);
        }
        #[cfg(unix)]
        crate::project_events::notify(&db, &intent.reference);
        crate::deployment_events::project_ref_committed(self, &intent.reference);
        Ok(intent.snapshot)
    }

    pub fn abort_snapshot(&self, operation: Uuid) -> io::Result<bool> {
        let mut db = self.connection()?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        if version(&tx)? < 2 {
            return Ok(false);
        }
        if tx
            .execute(
                "UPDATE snapshot_intents SET phase=3 WHERE operation=?1 AND phase=1",
                [operation.to_string()],
            )
            .map_err(sql_error)?
            != 1
        {
            return Ok(false);
        }
        crate::change_sets::abort_link(&tx, operation)?;
        let intent = read_intent(&tx, operation)?;
        let local = bindings(&tx)?;
        tx.commit().map_err(sql_error)?;
        for pin in intent.iter().flat_map(|intent| &intent.snapshot.pins) {
            if let Ok(repo) = bound_repository(&local, pin.component, pin.repository) {
                let _ = repo.release_pending_project_pins(self.info().id, operation);
            }
        }
        Ok(true)
    }

    pub fn snapshot_manifest(&self, id: ObjectId) -> io::Result<ManifestVersion> {
        load_manifest(&self.connection()?, id)
    }
}

fn create_schema(c: &Connection) -> io::Result<()> {
    if version(c)? < 2 {
        c.execute_batch(
            "CREATE TABLE snapshots(
                sequence INTEGER PRIMARY KEY, id BLOB NOT NULL UNIQUE CHECK(length(id)=32),
                manifest BLOB NOT NULL REFERENCES manifests(id), parent BLOB REFERENCES snapshots(id),
                content BLOB NOT NULL CHECK(length(content)=32), pin_count INTEGER NOT NULL CHECK(pin_count BETWEEN 0 AND 1024),
                operation TEXT NOT NULL UNIQUE
             ) STRICT;
             CREATE TABLE snapshot_pins(
                snapshot BLOB NOT NULL REFERENCES snapshots(id), component TEXT NOT NULL, repository TEXT NOT NULL,
                commit_id BLOB NOT NULL CHECK(length(commit_id)=32), tree_id BLOB NOT NULL CHECK(length(tree_id)=32),
                PRIMARY KEY(snapshot,component)
             ) WITHOUT ROWID, STRICT;
             CREATE TABLE snapshot_refs(
                name TEXT PRIMARY KEY, id BLOB NOT NULL REFERENCES snapshots(id)
             ) WITHOUT ROWID, STRICT;
             CREATE TABLE snapshot_intents(
                sequence INTEGER PRIMARY KEY, operation TEXT NOT NULL UNIQUE, reference TEXT NOT NULL,
                expected BLOB REFERENCES snapshots(id), manifest BLOB NOT NULL REFERENCES manifests(id),
                id BLOB NOT NULL CHECK(length(id)=32), content BLOB NOT NULL CHECK(length(content)=32),
                phase INTEGER NOT NULL CHECK(phase IN (1,2,3)), pin_count INTEGER NOT NULL CHECK(pin_count BETWEEN 0 AND 1024)
             ) STRICT;
             CREATE TABLE snapshot_intent_pins(
                operation TEXT NOT NULL REFERENCES snapshot_intents(operation), component TEXT NOT NULL, repository TEXT NOT NULL,
                commit_id BLOB NOT NULL CHECK(length(commit_id)=32), tree_id BLOB NOT NULL CHECK(length(tree_id)=32),
                PRIMARY KEY(operation,component)
             ) WITHOUT ROWID, STRICT;
             PRAGMA user_version=2;"
        ).map_err(sql_error)?;
    }
    Ok(())
}

fn list_snapshot_refs(c: &Connection, limit: usize) -> io::Result<Vec<(BranchName, ObjectId)>> {
    if version(c)? < 2 {
        return Ok(Vec::new());
    }
    let mut query = c
        .prepare("SELECT name,id FROM snapshot_refs ORDER BY name LIMIT ?1")
        .map_err(sql_error)?;
    let rows = query
        .query_map([limit], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Vec<u8>>(1)?))
        })
        .map_err(sql_error)?;
    rows.map(|row| {
        let (name, id) = row.map_err(sql_error)?;
        Ok((name.parse().map_err(io::Error::other)?, oid(id)?))
    })
    .collect()
}

fn collect_exchange<const REUSE_MANIFEST: bool>(
    db: &Connection,
    heads: impl IntoIterator<Item = ObjectId>,
) -> io::Result<ExchangeSelection> {
    collect_exchange_through::<REUSE_MANIFEST>(db, heads, None)
}

fn collect_exchange_through<const REUSE_MANIFEST: bool>(
    db: &Connection,
    heads: impl IntoIterator<Item = ObjectId>,
    stop: Option<ObjectId>,
) -> io::Result<ExchangeSelection> {
    let mut seen = BTreeSet::new();
    let mut history = Vec::new();
    let mut manifests = BTreeMap::new();
    let mut pins = 0;
    let mut manifest_bytes = 0;
    for head in heads {
        let start = history.len();
        let mut path = BTreeSet::new();
        let mut next = Some(head);
        while let Some(id) = next {
            if seen.contains(&id) {
                break;
            }
            if !path.insert(id) {
                return Err(invalid(
                    "Project exchange Snapshot ancestry contains a cycle",
                ));
            }
            crate::project_exchange::admit_snapshot_rows(
                seen.len() + path.len(),
                pins,
                manifest_bytes,
            )?;
            let missing_row = || {
                if history.len() == start {
                    missing("Project Snapshot does not exist")
                } else {
                    invalid("Project exchange is missing a Snapshot ancestor")
                }
            };
            let current = if REUSE_MANIFEST {
                let raw = read_snapshot_row(db, id)?.ok_or_else(missing_row)?;
                let manifest =
                    portable_manifest(db, &mut manifests, raw.manifest, &mut manifest_bytes)?;
                verify_snapshot_row(db, id, raw, manifest)?
            } else {
                let current = read_snapshot(db, id)?.ok_or_else(missing_row)?;
                portable_manifest(db, &mut manifests, current.manifest, &mut manifest_bytes)?;
                current
            };
            pins += current.pins.len();
            if pins > 65_536 {
                return Err(invalid("Project exchange exceeds 65536 pins"));
            }
            crate::project_exchange::admit_snapshot_rows(
                seen.len() + path.len(),
                pins,
                manifest_bytes,
            )?;
            next = current.parents.first().copied();
            history.push(current);
            if stop == Some(id) {
                break;
            }
        }
        if stop.is_some_and(|base| !path.contains(&base)) {
            return Err(invalid(
                "Project history baseline is not an ancestor of the selected Snapshot",
            ));
        }
        history[start..].reverse();
        seen.append(&mut path);
    }
    Ok((history, manifests, bindings(db)?))
}

fn portable_manifest<'a>(
    db: &Connection,
    manifests: &'a mut BTreeMap<ObjectId, ManifestVersion>,
    id: ObjectId,
    manifest_bytes: &mut usize,
) -> io::Result<&'a ManifestVersion> {
    use std::collections::btree_map::Entry;
    match manifests.entry(id) {
        Entry::Occupied(entry) => Ok(entry.into_mut()),
        Entry::Vacant(entry) => {
            let manifest = load_manifest(db, id)?;
            *manifest_bytes += manifest.manifest.canonical_toml()?.len();
            if *manifest_bytes > 16 << 20 {
                return Err(invalid("Project exchange exceeds portable manifest budget"));
            }
            Ok(entry.insert(manifest))
        }
    }
}

pub(crate) fn resolve_snapshot(c: &Connection, value: &SnapshotSelector) -> io::Result<Snapshot> {
    let id = snapshot_selection_id(c, value)?;
    read_snapshot(c, id)?.ok_or_else(|| missing("Project Snapshot does not exist"))
}

fn snapshot_selection_id(c: &Connection, value: &SnapshotSelector) -> io::Result<ObjectId> {
    match value {
        SnapshotSelector::Id(id) => Ok(*id),
        SnapshotSelector::Ref(name) => read_ref(c, name)?
            .ok_or_else(|| missing("Project Snapshot ref has no published version")),
        SnapshotSelector::Tracking(name) => tracking::read_tracking(c, name)?
            .map(|ref_| ref_.head)
            .ok_or_else(|| missing("Project tracking name has no fetched Snapshot")),
    }
}

pub(crate) fn read_ref(c: &Connection, name: &BranchName) -> io::Result<Option<ObjectId>> {
    if version(c)? < 2 {
        return Ok(None);
    }
    c.query_row(
        "SELECT id FROM snapshot_refs WHERE name=?1",
        [name.as_str()],
        |r| r.get::<_, Vec<u8>>(0),
    )
    .optional()
    .map_err(sql_error)?
    .map(oid)
    .transpose()
}

struct StoredSnapshot {
    manifest: ObjectId,
    parent: Option<ObjectId>,
    content: ObjectId,
    count: usize,
}

// Each intermediate Snapshot gets one unit even when it declares no
// pins. Charge additional pin work before assembling the row, and reuse
// only a previously verified manifest in this consistent read transaction.
pub(crate) fn verify_snapshot_ancestry(
    c: &Connection,
    parent: &Snapshot,
    target: ObjectId,
    current_manifest: &ManifestVersion,
    mut remaining: usize,
) -> io::Result<()> {
    let mut ancestor = parent.parents.first().copied();
    let mut previous_manifest: Option<ManifestVersion> = None;
    while ancestor != Some(target) {
        let id = ancestor
            .ok_or_else(|| invalid("Snapshot source is not an ancestor of the expected ref"))?;
        let row = read_snapshot_row(c, id)?.ok_or_else(|| invalid("missing Snapshot ancestor"))?;
        remaining = remaining
            .checked_sub(row.count.max(1))
            .ok_or_else(|| invalid("Snapshot ancestry scan exceeds its pin budget"))?;
        let manifest = if row.manifest == current_manifest.id {
            current_manifest
        } else {
            if previous_manifest
                .as_ref()
                .is_none_or(|manifest| manifest.id != row.manifest)
            {
                previous_manifest = Some(load_manifest(c, row.manifest)?);
            }
            previous_manifest
                .as_ref()
                .ok_or_else(|| invalid("missing Snapshot ancestor manifest"))?
        };
        let exact = verify_snapshot_row(c, id, row, manifest)?;
        ancestor = exact.parents.first().copied();
    }
    Ok(())
}

fn read_snapshot_row(c: &Connection, id: ObjectId) -> io::Result<Option<StoredSnapshot>> {
    if version(c)? < 2 {
        return Ok(None);
    }
    let row = c
        .prepare_cached("SELECT manifest,parent,content,pin_count FROM snapshots WHERE id=?1")
        .map_err(sql_error)?
        .query_row([&id.0[..]], |r| {
            Ok((
                r.get::<_, Vec<u8>>(0)?,
                r.get::<_, Option<Vec<u8>>>(1)?,
                r.get::<_, Vec<u8>>(2)?,
                r.get::<_, usize>(3)?,
            ))
        })
        .optional()
        .map_err(sql_error)?;
    let Some((manifest, parent, content, count)) = row else {
        return Ok(None);
    };
    Ok(Some(StoredSnapshot {
        manifest: oid(manifest)?,
        parent: parent.map(oid).transpose()?,
        content: oid(content)?,
        count,
    }))
}

fn verify_snapshot_row(
    c: &Connection,
    id: ObjectId,
    row: StoredSnapshot,
    manifest: &ManifestVersion,
) -> io::Result<Snapshot> {
    if manifest.id != row.manifest {
        return Err(invalid("stored Snapshot manifest identity does not match"));
    }
    let pins = read_pins(
        c,
        "SELECT component,repository,commit_id,tree_id FROM snapshot_pins WHERE snapshot=?1 ORDER BY component",
        &&id.0[..],
        row.count,
    )?;
    let value = Snapshot::assemble(manifest, row.parent.into_iter().collect(), pins)?;
    if value.id != id || value.content != row.content {
        return Err(invalid("stored Snapshot identity does not match"));
    }
    Ok(value)
}

pub(crate) fn read_snapshot(c: &Connection, id: ObjectId) -> io::Result<Option<Snapshot>> {
    let Some(row) = read_snapshot_row(c, id)? else {
        return Ok(None);
    };
    let manifest = load_manifest(c, row.manifest)?;
    Ok(Some(verify_snapshot_row(c, id, row, &manifest)?))
}

pub(crate) fn read_intent(c: &Connection, operation: Uuid) -> io::Result<Option<SnapshotIntent>> {
    if version(c)? < 2 {
        return Ok(None);
    }
    let row=c.query_row(
        "SELECT reference,expected,manifest,id,content,phase,pin_count FROM snapshot_intents WHERE operation=?1",
        [operation.to_string()],|r|Ok((r.get::<_,String>(0)?,r.get::<_,Option<Vec<u8>>>(1)?,r.get::<_,Vec<u8>>(2)?,
            r.get::<_,Vec<u8>>(3)?,r.get::<_,Vec<u8>>(4)?,r.get::<_,u8>(5)?,r.get::<_,usize>(6)?)),
    ).optional().map_err(sql_error)?;
    let Some((reference, expected, manifest, id, content, phase, count)) = row else {
        return Ok(None);
    };
    let expected = expected.map(oid).transpose()?;
    let pins = read_pins(
        c,
        "SELECT component,repository,commit_id,tree_id FROM snapshot_intent_pins WHERE operation=?1 ORDER BY component",
        &operation.to_string(),
        count,
    )?;
    let snapshot = Snapshot::assemble(
        &load_manifest(c, oid(manifest)?)?,
        expected.into_iter().collect(),
        pins,
    )?;
    if snapshot.id != oid(id)? || snapshot.content != oid(content)? {
        return Err(invalid("Snapshot intent identity does not match"));
    }
    let phase = match phase {
        1 => SnapshotPhase::Prepared,
        2 => SnapshotPhase::Published,
        3 => SnapshotPhase::Aborted,
        _ => return Err(invalid("invalid Snapshot operation phase")),
    };
    let has_reverts: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='snapshot_reverts' AND type='table')",
        [], |r| r.get(0),
    ).map_err(sql_error)?;
    let revert_of = if has_reverts {
        c.query_row(
            "SELECT target FROM snapshot_reverts WHERE operation=?1",
            [operation.to_string()],
            |r| r.get::<_, Vec<u8>>(0),
        )
        .optional()
        .map_err(sql_error)?
        .map(oid)
        .transpose()?
    } else {
        None
    };
    let revert_components = if revert_of.is_some() {
        read_revert_scope(c, operation)?
    } else {
        Vec::new()
    };
    if let Some(target) = revert_of {
        let earlier =
            read_snapshot(c, target)?.ok_or_else(|| invalid("missing Snapshot revert target"))?;
        if revert_components.is_empty() {
            if earlier.manifest != snapshot.manifest {
                return Err(invalid(
                    "Snapshot revert target has a different composition",
                ));
            }
            if earlier.pins != snapshot.pins {
                return Err(invalid(
                    "Snapshot revert target does not match the prepared pins",
                ));
            }
        } else {
            let expected =
                expected.ok_or_else(|| invalid("scoped revert is missing its parent"))?;
            let parent = read_snapshot(c, expected)?
                .ok_or_else(|| invalid("missing Snapshot scoped revert parent"))?;
            verify_scoped_revert_pins(&snapshot, &parent, &earlier, &revert_components)?;
        }
    }
    let has_workspace: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='snapshot_workspace_sources' AND type='table')",
        [], |r| r.get(0),
    ).map_err(sql_error)?;
    let workspace_origin = if has_workspace {
        c.query_row(
            "SELECT workspace FROM snapshot_workspace_sources WHERE operation=?1",
            [operation.to_string()],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(sql_error)?
        .map(|value| value.parse::<Uuid>().map_err(io::Error::other))
        .transpose()?
    } else {
        None
    };
    if workspace_origin
        .is_some_and(|workspace| workspace.is_nil() || expected.is_none() || revert_of.is_some())
    {
        return Err(invalid("invalid writable workspace Snapshot provenance"));
    }
    let has_workspace_bases: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='snapshot_workspace_bases' AND type='table')",
        [], |r| r.get(0),
    ).map_err(sql_error)?;
    let workspace_base = if has_workspace_bases {
        c.query_row(
            "SELECT base FROM snapshot_workspace_bases WHERE operation=?1",
            [operation.to_string()],
            |r| r.get::<_, Vec<u8>>(0),
        )
        .optional()
        .map_err(sql_error)?
        .map(oid)
        .transpose()?
    } else {
        None
    };
    if let Some(base) = workspace_base {
        if workspace_origin.is_none()
            || Some(base) == expected
            || read_snapshot(c, base)?.is_none_or(|before| before.manifest != snapshot.manifest)
        {
            return Err(invalid("invalid reconciled workspace base provenance"));
        }
    }
    let (patch_set, patch_source_snapshot) = read_patch_source(c, operation, snapshot.id)?
        .map_or((None, None), |(set, source)| (Some(set), source));
    if patch_set.is_some()
        && (expected.is_none() || revert_of.is_some() || workspace_origin.is_some())
    {
        return Err(invalid("invalid portable patch set Snapshot provenance"));
    }
    if patch_source_snapshot.is_some_and(|source| Some(source) == expected) {
        return Err(invalid(
            "retargeted Project patch has a redundant recorded source",
        ));
    }
    Ok(Some(SnapshotIntent {
        operation,
        reference: reference.parse().map_err(io::Error::other)?,
        expected,
        phase,
        snapshot,
        revert_of,
        revert_components,
        workspace_origin,
        workspace_base,
        patch_set,
        patch_source_snapshot,
    }))
}

fn patch_source_binding(operation: Uuid, snapshot: ObjectId, set: ObjectId) -> ObjectId {
    let mut hash = blake3::Hasher::new();
    hash.update(b"ravel:snapshot-patch-source:v1\0");
    hash.update(operation.as_bytes());
    hash.update(&snapshot.0);
    hash.update(&set.0);
    ObjectId(*hash.finalize().as_bytes())
}

fn read_patch_source(
    c: &Connection,
    operation: Uuid,
    snapshot: ObjectId,
) -> io::Result<Option<(ObjectId, Option<ObjectId>)>> {
    let exists: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='snapshot_patch_sources')",
        [],
        |row| row.get(0),
    ).map_err(sql_error)?;
    if !exists {
        return Ok(None);
    }
    let row = c
        .query_row(
            "SELECT patch_set,binding FROM snapshot_patch_sources WHERE operation=?1",
            [operation.to_string()],
            |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, Vec<u8>>(1)?)),
        )
        .optional()
        .map_err(sql_error)?;
    let Some((set, binding)) = row else {
        return Ok(None);
    };
    let set = oid(set)?;
    let source = read_patch_base(c, operation)?;
    let expected = source.map_or_else(
        || patch_source_binding(operation, snapshot, set),
        |id| patch_base_binding(operation, snapshot, set, id),
    );
    if expected != oid(binding)? {
        return Err(invalid(
            "stored Project patch provenance does not match its exact proposal",
        ));
    }
    Ok(Some((set, source)))
}

fn patch_base_binding(
    operation: Uuid,
    snapshot: ObjectId,
    set: ObjectId,
    source: ObjectId,
) -> ObjectId {
    let mut hash = blake3::Hasher::new();
    hash.update(b"ravel:snapshot-retargeted-patch:v1\0");
    hash.update(&patch_source_binding(operation, snapshot, set).0);
    hash.update(&source.0);
    ObjectId(*hash.finalize().as_bytes())
}

fn read_patch_base(c: &Connection, operation: Uuid) -> io::Result<Option<ObjectId>> {
    let exists: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='snapshot_patch_bases')",
        [],
        |row| row.get(0),
    ).map_err(sql_error)?;
    if !exists {
        return Ok(None);
    }
    c.query_row(
        "SELECT source FROM snapshot_patch_bases WHERE operation=?1",
        [operation.to_string()],
        |row| row.get::<_, Vec<u8>>(0),
    )
    .optional()
    .map_err(sql_error)?
    .map(oid)
    .transpose()
}

fn read_revert_scope(c: &Connection, operation: Uuid) -> io::Result<Vec<Uuid>> {
    let exists: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='snapshot_revert_scopes')",
        [],
        |row| row.get(0),
    ).map_err(sql_error)?;
    if !exists {
        return Ok(Vec::new());
    }
    let Some(encoded): Option<String> = c
        .query_row(
            "SELECT components FROM snapshot_revert_scopes WHERE operation=?1",
            [operation.to_string()],
            |row| row.get(0),
        )
        .optional()
        .map_err(sql_error)?
    else {
        return Ok(Vec::new());
    };
    if encoded.len() > 40960 {
        return Err(invalid("invalid Snapshot scoped revert receipt"));
    }
    let ids: Vec<Uuid> = serde_json::from_str(&encoded).map_err(io::Error::other)?;
    if ids.is_empty() || ids.len() > 1024 || ids.windows(2).any(|p| p[0] >= p[1]) {
        return Err(invalid("invalid Snapshot scoped revert component sequence"));
    }
    Ok(ids)
}

fn verify_scoped_revert_pins(
    prepared: &Snapshot,
    parent: &Snapshot,
    earlier: &Snapshot,
    selected: &[Uuid],
) -> io::Result<()> {
    if prepared.manifest != parent.manifest || prepared.pins.len() != parent.pins.len() {
        return Err(invalid(
            "Snapshot scoped revert does not retain the current composition",
        ));
    }
    let historical: BTreeMap<_, _> = earlier.pins.iter().map(|p| (p.component, p)).collect();
    let mut seen = 0usize;
    let mut changed = false;
    for (pin, current) in prepared.pins.iter().zip(&parent.pins) {
        let included = selected.binary_search(&pin.component).is_ok();
        let expected = if included {
            seen += 1;
            let old = *historical.get(&pin.component).ok_or_else(|| {
                invalid("Snapshot scoped revert is missing a historical component")
            })?;
            if old.repository != current.repository || old.component != current.component {
                return Err(invalid(
                    "Snapshot scoped revert changes the selected repository identity",
                ));
            }
            changed |= current != old;
            old
        } else {
            current
        };
        if pin != expected {
            return Err(invalid(
                "Snapshot scoped revert differs from its exact selected pins",
            ));
        }
    }
    if seen != selected.len() || !changed {
        return Err(invalid(
            "Snapshot scoped revert has no exact changed selection",
        ));
    }
    Ok(())
}

fn read_pins(
    c: &Connection,
    sql: &str,
    key: &dyn rusqlite::ToSql,
    count: usize,
) -> io::Result<Vec<Pin>> {
    if count > 1024 {
        return Err(invalid("Snapshot exceeds pin limit"));
    }
    let mut q = c.prepare_cached(sql).map_err(sql_error)?;
    let mut rows = q.query([key]).map_err(sql_error)?;
    let mut pins = Vec::new();
    while let Some(row) = rows.next().map_err(sql_error)? {
        if pins.len() >= count {
            return Err(invalid("Snapshot contains more pins than declared"));
        }
        pins.push(Pin {
            component: uuid(&row.get::<_, String>(0).map_err(sql_error)?)?,
            repository: uuid(&row.get::<_, String>(1).map_err(sql_error)?)?,
            commit: oid(row.get(2).map_err(sql_error)?)?,
            tree: oid(row.get(3).map_err(sql_error)?)?,
        });
    }
    if pins.len() != count {
        return Err(invalid("Snapshot is missing declared pins"));
    }
    Ok(pins)
}

fn publish(c: &Connection, intent: &SnapshotIntent) -> io::Result<()> {
    let snapshot = &intent.snapshot;
    let created=c.execute(
        "INSERT INTO snapshots(id,manifest,parent,content,pin_count,operation) VALUES(?1,?2,?3,?4,?5,?6) ON CONFLICT(id) DO NOTHING",
        params![&snapshot.id.0[..],&snapshot.manifest.0[..],intent.expected.map(|id|id.0.to_vec()),
            &snapshot.content.0[..],snapshot.pins.len(),intent.operation.to_string()],
    ).map_err(sql_error)?;
    if created == 1 {
        c.execute(
            "INSERT INTO snapshot_pins(snapshot,component,repository,commit_id,tree_id)
             SELECT ?1,component,repository,commit_id,tree_id FROM snapshot_intent_pins WHERE operation=?2",
            params![&snapshot.id.0[..],intent.operation.to_string()],
        ).map_err(sql_error)?;
    }
    if read_snapshot(c, snapshot.id)?.as_ref() != Some(snapshot) {
        return Err(invalid("published Snapshot pins do not match"));
    }
    if created == 0 && tracking::tracking_only(c, snapshot.id)? {
        // The prepared, policy-checked local intent has already persisted its
        // own exact pins. Give this published row that operation's provenance,
        // rather than treating the remote retention receipt as authorization.
        c.execute(
            "UPDATE snapshots SET operation=?2 WHERE id=?1",
            params![&snapshot.id.0[..], intent.operation.to_string()],
        )
        .map_err(sql_error)?;
        c.execute(
            "DELETE FROM snapshot_tracking_only WHERE id=?1",
            [&snapshot.id.0[..]],
        )
        .map_err(sql_error)?;
    }
    #[cfg(unix)]
    crate::project_events::ensure_outbox(c)?;
    c.execute("INSERT INTO snapshot_refs(name,id) VALUES(?1,?2) ON CONFLICT(name) DO UPDATE SET id=excluded.id",
        params![intent.reference.as_str(),&snapshot.id.0[..]]).map_err(sql_error)?;
    if c.execute(
        "UPDATE snapshot_intents SET phase=2 WHERE operation=?1 AND phase=1",
        [intent.operation.to_string()],
    )
    .map_err(sql_error)?
        != 1
    {
        return Err(stale("Snapshot intent changed before publication"));
    }
    crate::change_sets::complete(c, intent.operation, snapshot.id)?;
    Ok(())
}

pub(crate) fn load_manifest(c: &Connection, id: ObjectId) -> io::Result<ManifestVersion> {
    let text: String = c
        .query_row(
            "SELECT contents FROM manifests WHERE id=?1",
            [&id.0[..]],
            |r| r.get(0),
        )
        .map_err(sql_error)?;
    let manifest = Manifest::parse(&text)?;
    if manifest.identity()? != id {
        return Err(invalid("Snapshot manifest is corrupt"));
    }
    Ok(ManifestVersion { id, manifest })
}

fn comparison_at(
    tx: &Connection,
    old: &SnapshotSelector,
    new: &SnapshotSelector,
    include_bindings: bool,
) -> io::Result<crate::project_diff::Comparison> {
    let before = resolve_snapshot(tx, old)?;
    let after = resolve_snapshot(tx, new)?;
    let old_manifest = load_manifest(tx, before.manifest)?;
    let new_manifest = if before.manifest == after.manifest {
        ManifestVersion {
            id: old_manifest.id,
            manifest: old_manifest.manifest.clone(),
        }
    } else {
        load_manifest(tx, after.manifest)?
    };
    Ok(crate::project_diff::Comparison {
        before,
        after,
        old_manifest,
        new_manifest,
        bindings: if include_bindings {
            bindings(tx)?
        } else {
            BTreeMap::new()
        },
    })
}

pub(crate) fn bound_repository(
    locations: &BTreeMap<Uuid, (Uuid, PathBuf)>,
    component: Uuid,
    expected: Uuid,
) -> io::Result<Repository> {
    let Some((bound, path)) = locations.get(&component) else {
        return Err(missing("Snapshot component has no machine-local binding"));
    };
    if *bound != expected {
        return Err(invalid(
            "Snapshot component binding identifies a different repository",
        ));
    }
    let repo = Repository::open(path)?;
    if repo.info().id != expected {
        return Err(invalid(
            "a different repository occupies the Snapshot component binding",
        ));
    }
    Ok(repo)
}

fn oid(bytes: Vec<u8>) -> io::Result<ObjectId> {
    bytes
        .try_into()
        .map(ObjectId)
        .map_err(|_| invalid("invalid Snapshot object identity"))
}
fn uuid(value: &str) -> io::Result<Uuid> {
    Uuid::parse_str(value).map_err(io::Error::other)
}
fn version(c: &Connection) -> io::Result<u32> {
    c.prepare_cached("PRAGMA user_version")
        .map_err(sql_error)?
        .query_row([], |r| r.get(0))
        .map_err(sql_error)
}
fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
fn stale(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::WouldBlock, message)
}
fn missing(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{format::Identity, project::ComponentSpec};
    use std::{fs, path::Path, process::Command};

    fn repository(root: &Path, name: &str) -> Repository {
        let path = root.join(name);
        fs::create_dir(&path).unwrap();
        Repository::initialize(&path).unwrap()
    }

    fn commit(repo: &Repository, content: &[u8]) -> ObjectId {
        fs::write(repo.info().root.join("file"), content).unwrap();
        repo.stage_files(vec!["file".parse().unwrap()]).unwrap();
        repo.commit_staged(
            &"main".parse().unwrap(),
            Identity {
                name: b"A".to_vec(),
                email: b"a@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            content.to_vec(),
        )
        .unwrap()
    }

    fn fixture(root: &Path) -> (Project, Repository, Repository, SnapshotIntent) {
        let app = repository(root, "app");
        let lib = repository(root, "lib");
        commit(&app, b"app one");
        commit(&lib, b"lib one");
        let path = root.join("project");
        fs::create_dir(&path).unwrap();
        let project = Project::initialize(&path, "project").unwrap();
        project
            .add_component(
                &lib,
                ComponentSpec {
                    name: "lib".into(),
                    mount: "lib".into(),
                    role: "library".into(),
                    requires: vec![],
                },
            )
            .unwrap();
        project
            .add_component(
                &app,
                ComponentSpec {
                    name: "app".into(),
                    mount: "app".into(),
                    role: "application".into(),
                    requires: vec!["lib".into()],
                },
            )
            .unwrap();
        let intent = project
            .prepare_snapshot(&"main".parse().unwrap(), None, &BTreeMap::new())
            .unwrap();
        (project, app, lib, intent)
    }

    fn assert_exchange_identical(a: &ExchangeSelection, b: &ExchangeSelection) {
        assert_eq!(a.0, b.0);
        assert_eq!(a.2, b.2);
        assert_eq!(
            a.1.keys().collect::<Vec<_>>(),
            b.1.keys().collect::<Vec<_>>()
        );
        for (id, value) in &a.1 {
            assert_eq!(
                value.manifest.canonical_toml().unwrap(),
                b.1[id].manifest.canonical_toml().unwrap()
            );
        }
    }

    #[test]
    fn archive_manifest_reuse_preserves_exact_snapshot_union_and_different_manifests() {
        let t = tempfile::tempdir().unwrap();
        let (project, _, _, pending) = fixture(t.path());
        let main = "main".parse().unwrap();
        let first = project.resume_snapshot(pending.operation).unwrap().id;
        let next = project
            .prepare_snapshot(&main, Some(first), &BTreeMap::new())
            .unwrap();
        let second = project.resume_snapshot(next.operation).unwrap().id;
        let current = project.manifest().unwrap();
        let mut modified = current.manifest;
        modified.components[0].role = "reviewed".into();
        project.apply_manifest(current.id, modified).unwrap();
        let next = project
            .prepare_snapshot(&main, Some(second), &BTreeMap::new())
            .unwrap();
        let third = project.resume_snapshot(next.operation).unwrap().id;
        let c = project.connection().unwrap();
        let stock = collect_exchange::<false>(&c, [second, third, first]).unwrap();
        let reused = collect_exchange::<true>(&c, [second, third, first]).unwrap();
        assert_exchange_identical(&stock, &reused);
        assert_eq!(reused.0.len(), 3);
        assert_eq!(reused.1.len(), 2);
        // A known manifest does not make a mutated exact pin trustworthy.
        c.execute(
            "UPDATE snapshot_pins SET tree_id=?2 WHERE snapshot=?1",
            params![&second.0[..], &[0xa5u8; 32][..]],
        )
        .unwrap();
        assert!(collect_exchange::<false>(&c, [second, third]).is_err());
        assert!(collect_exchange::<true>(&c, [second, third]).is_err());
    }

    #[test]
    #[ignore = "native SQLite Project metadata timing"]
    fn portable_manifest_read_comparison() {
        use std::{hint::black_box, time::Instant};
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("project");
        fs::create_dir(&path).unwrap();
        let project = Project::initialize(&path, "manifest-benchmark").unwrap();
        for n in 0..8 {
            let name = format!("repo-{n}");
            let repo = repository(t.path(), &name);
            commit(&repo, name.as_bytes());
            project
                .add_component(
                    &repo,
                    ComponentSpec {
                        name: name.clone(),
                        mount: format!("systems/{name}"),
                        role: "source".into(),
                        requires: vec![],
                    },
                )
                .unwrap();
        }
        let branch = "main".parse().unwrap();
        let mut prior = None;
        for unique in [false, true] {
            let side = "bench".parse().unwrap();
            let reference = if unique { &side } else { &branch };
            if unique {
                prior = None;
            }
            for n in 0..160 {
                if unique {
                    let current = project.manifest().unwrap();
                    let mut modified = current.manifest;
                    modified.components[0].role = format!("group-{n:03}");
                    project.apply_manifest(current.id, modified).unwrap();
                }
                let staged = project
                    .prepare_snapshot(reference, prior, &BTreeMap::new())
                    .unwrap();
                prior = Some(project.resume_snapshot(staged.operation).unwrap().id);
            }
            let head = prior.unwrap();
            let c = project.connection().unwrap();
            let expected = collect_exchange::<false>(&c, [head]).unwrap();
            assert_eq!(expected.0.len(), 160);
            assert_eq!(expected.1.len(), if unique { 160 } else { 1 });
            for round in 0..6 {
                let measure = |cached| {
                    let started = Instant::now();
                    let selected = black_box(if cached {
                        collect_exchange::<true>(&c, [head])
                    } else {
                        collect_exchange::<false>(&c, [head])
                    })
                    .unwrap();
                    let us = started.elapsed().as_micros();
                    assert_exchange_identical(&selected, &expected);
                    us
                };
                let (a, b) = if round % 2 == 0 {
                    (measure(false), measure(true))
                } else {
                    let b = measure(true);
                    (measure(false), b)
                };
                println!(
                    "{unique},{round},{},{},{a},{b}",
                    expected.0.len(),
                    expected.1.len()
                );
            }
        }
    }

    #[test]
    fn history_range_verifies_its_baseline_and_interval_but_not_earlier_rows() {
        use crate::project_history::ProjectHistoryFilter;
        let t = tempfile::tempdir().unwrap();
        let (project, app, _, pending) = fixture(t.path());
        let branch = "main".parse().unwrap();
        let first = project.resume_snapshot(pending.operation).unwrap();
        let create = |branch, expected| {
            let prepared = project
                .prepare_snapshot(branch, expected, &BTreeMap::new())
                .unwrap();
            project.resume_snapshot(prepared.operation).unwrap()
        };
        let base = create(&branch, Some(first.id));
        let middle = create(&branch, Some(base.id));
        let head = create(&branch, Some(middle.id));
        commit(&app, b"new off-interval content");
        let divergent = create(&"other".parse().unwrap(), None);
        let query = |since: Option<ObjectId>| {
            let since = since.map(SnapshotSelector::Id);
            project.query_snapshot_history(
                &SnapshotSelector::Id(head.id),
                since.as_ref(),
                ProjectHistoryFilter::All,
                1,
            )
        };
        let check = || {
            let interval = query(Some(base.id)).unwrap();
            assert_eq!(interval.total, 2);
            assert_eq!(interval.rows.len(), 1);
            assert_eq!(interval.rows[0].snapshot, head.id.to_string());
            assert_eq!(
                interval.rows[0].previous.as_deref(),
                Some(middle.id.to_string().as_str())
            );
        };
        check();
        assert_eq!(query(Some(head.id)).unwrap().total, 0);
        assert!(query(Some(divergent.id)).is_err());
        let connection = project.connection().unwrap();
        let damage = |id: ObjectId| {
            connection
                .execute(
                    "UPDATE snapshot_pins SET tree_id=?2 WHERE snapshot=?1",
                    params![&id.0[..], &[0x1fu8; 32][..]],
                )
                .unwrap();
        };
        damage(first.id);
        check();
        assert!(query(None).is_err());
        damage(middle.id);
        assert!(query(Some(base.id)).is_err());
        assert!(query(Some(middle.id)).is_err());
        damage(head.id);
        assert!(query(Some(head.id)).is_err());
    }

    #[test]
    fn bisect_bracket_verifies_both_bounds_and_every_row_only_through_good() {
        let root = tempfile::tempdir().unwrap();
        let (project, app, _, pending) = fixture(root.path());
        let first = project.resume_snapshot(pending.operation).unwrap();
        let main = "main".parse().unwrap();
        let publish = |name, expected| {
            let draft = project
                .prepare_snapshot(name, expected, &BTreeMap::new())
                .unwrap();
            project.resume_snapshot(draft.operation).unwrap()
        };
        let good = publish(&main, Some(first.id));
        let middle = publish(&main, Some(good.id));
        let bad = publish(&main, Some(middle.id));
        commit(&app, b"unrelated root");
        let other = publish(&"other".parse().unwrap(), None);
        let named_tip = SnapshotSelector::Ref(main);
        let check = |from| {
            project
                .bisect_exchange_history(&SnapshotSelector::Id(from), &named_tip)
                .map(|(history, _)| history)
        };
        let exact = || {
            assert_eq!(
                check(good.id)
                    .unwrap()
                    .iter()
                    .map(|row| row.id)
                    .collect::<Vec<_>>(),
                [good.id, middle.id, bad.id]
            )
        };
        assert!(check(other.id).is_err());
        exact();
        let connection = project.connection().unwrap();
        let damage = |id: ObjectId| {
            connection
                .execute(
                    "UPDATE snapshot_pins SET tree_id=?2 WHERE snapshot=?1",
                    params![&id.0[..], &[0x47u8; 32][..]],
                )
                .unwrap();
        };
        damage(first.id);
        exact();
        assert!(check(first.id).is_err());
        damage(middle.id);
        assert!(check(good.id).is_err());
        assert!(check(middle.id).is_err());
        // An undamaged selected bad bound alone remains verifiable; the
        // higher-level bisect command still refuses same-bound searches.
        assert_eq!(check(bad.id).unwrap()[0].id, bad.id);
        damage(bad.id);
        assert!(check(bad.id).is_err());
    }

    #[test]
    fn reused_snapshot_statements_observe_current_rows_and_schema_on_one_connection() {
        let root = tempfile::tempdir().unwrap();
        let (project, _, _, pending) = fixture(root.path());
        let expected = project.resume_snapshot(pending.operation).unwrap();
        let connection = project.connection().unwrap();
        assert_eq!(
            read_snapshot(&connection, expected.id).unwrap(),
            Some(expected.clone())
        );
        assert_eq!(
            read_snapshot(&connection, expected.id).unwrap(),
            Some(expected.clone())
        );

        // The cached statements must not retain values from a previous call.
        let pin = expected.pins[0];
        let update =
            |tree: &[u8]| {
                assert_eq!(
                connection.execute(
                    "UPDATE snapshot_pins SET tree_id=?3 WHERE snapshot=?1 AND component=?2",
                    params![&expected.id.0[..], pin.component.to_string(), tree],
                ).unwrap(),
                1
            );
            };
        update(&[0xd1; 32]);
        assert!(read_snapshot(&connection, expected.id).is_err());
        update(&pin.tree.0);
        assert_eq!(
            read_snapshot(&connection, expected.id).unwrap(),
            Some(expected.clone())
        );

        let current = version(&connection).unwrap();
        connection.pragma_update(None, "user_version", 1).unwrap();
        assert!(read_snapshot(&connection, expected.id).unwrap().is_none());
        connection
            .pragma_update(None, "user_version", current)
            .unwrap();
        assert_eq!(
            read_snapshot(&connection, expected.id).unwrap(),
            Some(expected)
        );
    }

    #[test]
    #[ignore = "warm explicit Project history interval A/B"]
    fn history_interval_holdout() {
        use std::time::Instant;
        let directory = std::env::var_os("RAVEL_HISTORY_INTERVAL_DIR").expect("benchmark parent");
        for (count, since) in [(768, 764), (768, 640), (160, 0), (3, 1)] {
            let t = tempfile::tempdir_in(&directory).unwrap();
            let (project, _, _, pending) = fixture(t.path());
            let branch = "main".parse().unwrap();
            let mut ids = vec![project.resume_snapshot(pending.operation).unwrap().id];
            for _ in 1..count {
                let pending = project
                    .prepare_snapshot(&branch, ids.last().copied(), &BTreeMap::new())
                    .unwrap();
                ids.push(project.resume_snapshot(pending.operation).unwrap().id);
            }
            let c = project.connection().unwrap();
            let target = *ids.last().unwrap();
            let base = ids[since];
            let regular = collect_exchange::<true>(&c, [target]).unwrap();
            let measure = |bounded| {
                let start = Instant::now();
                let observed = if bounded {
                    collect_exchange_through::<true>(&c, [target], Some(base)).unwrap()
                } else {
                    collect_exchange::<true>(&c, [target]).unwrap()
                };
                let elapsed = start.elapsed().as_secs_f64() * 1000.;
                let actual = if bounded {
                    &observed.0
                } else {
                    &observed.0[since..]
                };
                assert_eq!(actual, &regular.0[since..]);
                assert_eq!(observed.2, regular.2);
                elapsed
            };
            measure(false);
            measure(true);
            for round in 0..8 {
                for bounded in if round % 2 == 0 {
                    [false, true]
                } else {
                    [true, false]
                } {
                    println!(
                        "interval,{count},{},{round},{bounded},{:.5}",
                        count - since,
                        measure(bounded)
                    );
                }
            }
        }
    }

    #[test]
    fn exact_snapshot_ancestry_checks_every_row_within_the_edge_bound() {
        let t = tempfile::tempdir().unwrap();
        let (project, _, _, pending) = fixture(t.path());
        let branch = "main".parse().unwrap();
        let first = project.resume_snapshot(pending.operation).unwrap();
        let create = |id| {
            let staged = project
                .prepare_snapshot(&branch, Some(id), &BTreeMap::new())
                .unwrap();
            project.resume_snapshot(staged.operation).unwrap()
        };
        let second = create(first.id);
        let head = create(second.id);
        assert!(project.prove_snapshot_ancestor(&head, head.id, 0).unwrap());
        assert!(!project.prove_snapshot_ancestor(&head, first.id, 1).unwrap());
        assert!(project.prove_snapshot_ancestor(&head, first.id, 2).unwrap());
        assert!(
            !project
                .prove_snapshot_ancestor(&first, head.id, 4096)
                .unwrap()
        );
        let c = project.connection().unwrap();
        c.execute(
            "UPDATE snapshot_pins SET tree_id=?2 WHERE snapshot=?1",
            params![&second.id.0[..], &[0x1fu8; 32][..]],
        )
        .unwrap();
        assert!(project.prove_snapshot_ancestor(&head, first.id, 2).is_err());
    }

    #[test]
    fn exact_revert_ancestry_enforces_the_pin_budget_and_checks_stored_rows() {
        let t = tempfile::tempdir().unwrap();
        let (project, _, _, pending) = fixture(t.path());
        let branch = "main".parse().unwrap();
        let first = project.resume_snapshot(pending.operation).unwrap();
        let create = |id| {
            let intent = project
                .prepare_snapshot(&branch, Some(id), &BTreeMap::new())
                .unwrap();
            project.resume_snapshot(intent.operation).unwrap()
        };
        let second = create(first.id);
        let third = create(second.id);
        let c = project.connection().unwrap();
        let manifest = load_manifest(&c, third.manifest).unwrap();
        let cost = second.pins.len();
        assert!(cost >= 1);
        assert!(verify_snapshot_ancestry(&c, &third, first.id, &manifest, cost).is_ok());
        assert!(
            verify_snapshot_ancestry(&c, &third, first.id, &manifest, cost - 1)
                .unwrap_err()
                .to_string()
                .contains("pin budget")
        );
        c.execute(
            "UPDATE snapshot_pins SET tree_id=?2 WHERE snapshot=?1",
            params![&second.id.0[..], &[0x21u8; 32][..]],
        )
        .unwrap();
        assert!(
            verify_snapshot_ancestry(&c, &third, first.id, &manifest, cost)
                .unwrap_err()
                .to_string()
                .contains("identity does not match")
        );
    }

    #[test]
    #[ignore = "native SQLite Project ancestry timing"]
    fn published_ancestry_comparison() {
        use std::{hint::black_box, time::Instant};
        let folder = std::env::var_os("RAVEL_ANCESTRY_BENCH_DIR").expect("benchmark parent");
        println!("history,shared_manifest,round,old_us,new_us");
        for (history, shared) in [(768, true), (160, false), (2, true)] {
            let t = tempfile::tempdir_in(&folder).unwrap();
            let (project, _, _, pending) = fixture(t.path());
            let main = "main".parse().unwrap();
            let base = project.resume_snapshot(pending.operation).unwrap();
            let mut head = base.clone();
            for n in 1..history {
                if !shared {
                    let current = project.manifest().unwrap();
                    let mut changed = current.manifest;
                    changed.components[0].role = format!("group-{n:03}");
                    project.apply_manifest(current.id, changed).unwrap();
                }
                let draft = project
                    .prepare_snapshot(&main, Some(head.id), &BTreeMap::new())
                    .unwrap();
                head = project.resume_snapshot(draft.operation).unwrap();
            }
            let measure = |new| {
                let started = Instant::now();
                let result = if new {
                    project
                        .prove_snapshot_ancestor(&head, base.id, 4096)
                        .unwrap()
                } else {
                    let mut cursor = head.clone();
                    for _ in 0..4096 {
                        if cursor.id == base.id {
                            break;
                        }
                        let Some(parent) = cursor.parents.first() else {
                            break;
                        };
                        let Some(previous) = project.snapshot(*parent).unwrap() else {
                            break;
                        };
                        cursor = previous;
                    }
                    cursor.id == base.id
                };
                let time = started.elapsed().as_micros();
                assert!(black_box(result));
                time
            };
            let _ = measure(true);
            let _ = measure(false);
            for n in 0..8 {
                let (a, b) = if n % 2 == 0 {
                    (measure(false), measure(true))
                } else {
                    let candidate = measure(true);
                    (measure(false), candidate)
                };
                println!("{history},{shared},{n},{a},{b}");
            }
        }
    }

    #[test]
    fn snapshot_cut_child() {
        let Some(path) = std::env::var_os("RAVEL_TEST_SNAPSHOT_ROOT") else {
            return;
        };
        let op = std::env::var("RAVEL_TEST_SNAPSHOT_OPERATION")
            .unwrap()
            .parse()
            .unwrap();
        let tag = std::env::var("RAVEL_TEST_SNAPSHOT_CUT").unwrap();
        let pos: usize = std::env::var("RAVEL_TEST_SNAPSHOT_POS")
            .unwrap()
            .parse()
            .unwrap();
        Project::open(Path::new(&path))
            .unwrap()
            .resume_snapshot_with(
                op,
                crate::verify::graph_budget(None).unwrap(),
                |boundary, index| {
                    if boundary == tag && index == pos {
                        std::process::exit(72);
                    }
                },
            )
            .unwrap();
        panic!("requested Snapshot cut did not occur");
    }

    #[test]
    fn snapshot_process_exits_recover_exact_prepared_commits_without_advancing_repos() {
        for (tag, pos) in [
            ("before-pins", 0),
            ("after-pin", 0),
            ("after-pin", 1),
            ("before-publication", 0),
            ("after-publication", 0),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let (project, app, lib, intent) = fixture(temp.path());
            let out = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "snapshots::tests::snapshot_cut_child"])
                .env("RAVEL_TEST_SNAPSHOT_ROOT", &project.info().root)
                .env(
                    "RAVEL_TEST_SNAPSHOT_OPERATION",
                    intent.operation.to_string(),
                )
                .env("RAVEL_TEST_SNAPSHOT_CUT", tag)
                .env("RAVEL_TEST_SNAPSHOT_POS", pos.to_string())
                .output()
                .unwrap();
            assert_eq!(
                out.status.code(),
                Some(72),
                "{tag}: {} {}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            let project = Project::open(&project.info().root).unwrap();
            let expected = if tag == "after-publication" {
                Some(intent.snapshot.id)
            } else {
                None
            };
            assert_eq!(
                project.snapshot_ref(&"main".parse().unwrap()).unwrap(),
                expected
            );
            assert_eq!(
                project.snapshot(intent.snapshot.id).unwrap().is_some(),
                expected.is_some()
            );
            let next = commit(&lib, b"lib advanced after preparation");
            let resumed = project.resume_snapshot(intent.operation).unwrap();
            assert_eq!(resumed, intent.snapshot);
            assert_eq!(project.resume_snapshot(intent.operation).unwrap(), resumed);
            let library_pin = resumed
                .pins
                .iter()
                .find(|pin| pin.repository == lib.info().id)
                .unwrap();
            assert_ne!(library_pin.commit, next);
            assert_eq!(
                lib.read_branch(&"main".parse().unwrap()).unwrap(),
                Some(next)
            );
            assert_eq!(app.verify(true).unwrap().project_pins, 1);
            assert_eq!(lib.verify(true).unwrap().project_pins, 1);
        }
    }

    #[test]
    fn competing_snapshot_publications_reject_a_stale_base_and_bindings_are_exact() {
        let temp = tempfile::tempdir().unwrap();
        let (p, app, lib, first) = fixture(temp.path());
        let second = p
            .prepare_snapshot(&"main".parse().unwrap(), None, &BTreeMap::new())
            .unwrap();
        let newpath = temp.path().join("moved");
        fs::rename(&lib.info().root, &newpath).unwrap();
        assert!(p.resume_snapshot(first.operation).is_err());
        fs::create_dir(&lib.info().root).unwrap();
        let other = Repository::initialize(&lib.info().root).unwrap();
        assert!(p.resume_snapshot(first.operation).is_err());
        assert_eq!(p.snapshot_ref(&"main".parse().unwrap()).unwrap(), None);
        assert!(p.bind_component("lib", &other).is_err());
        p.bind_component("lib", &Repository::open(&newpath).unwrap())
            .unwrap();
        assert_eq!(p.resume_snapshot(first.operation).unwrap(), first.snapshot);
        assert!(p.resume_snapshot(second.operation).is_err());
        assert!(p.abort_snapshot(second.operation).unwrap());
        assert!(p.resume_snapshot(second.operation).is_err());
        assert_eq!(app.verify(true).unwrap().project_pins, 1);
    }
}
