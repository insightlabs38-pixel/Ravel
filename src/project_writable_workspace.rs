//! Independently writable component checkouts pinned to a published Snapshot.
//! The Project catalogue and the new filesystem root are explicitly reconciled.
use crate::{
    project::Project,
    project_workspace::WorkspaceView,
    repository::{Repository, sql_error},
    snapshot_identity::Snapshot,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
};
use uuid::Uuid;

const META: &str = ".ravel-workspace";
const CLAIM: &str = "claim.json";
const READY: &str = "READY";

#[derive(Debug, Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkspaceClaim {
    project: Uuid,
    operation: Uuid,
    name: String,
    snapshot: String,
    members: BTreeMap<String, Uuid>,
}

#[derive(Debug, Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadyMembers {
    pools: BTreeMap<String, Uuid>,
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
#[derive(Debug, Serialize)]
pub struct WritableWorkspace {
    pub id: Uuid,
    pub name: String,
    pub snapshot: String,
    pub root: PathBuf,
    pub components: BTreeMap<String, PathBuf>,
}

pub(crate) fn pending_name(db: &Connection, name: &str) -> io::Result<bool> {
    if !table_exists(db, "project_workspace_provisions")? {
        return Ok(false);
    }
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM project_workspace_provisions WHERE name=?1)",
        [name],
        |row| row.get(0),
    )
    .map_err(sql_error)
}

pub(crate) fn registered_root(db: &Connection, id: Uuid) -> io::Result<Option<PathBuf>> {
    if !table_exists(db, "project_workspace_roots")? {
        return Ok(None);
    }
    db.query_row(
        "SELECT root FROM project_workspace_roots WHERE id=?1",
        [id.to_string()],
        |row| row.get::<_, String>(0),
    )
    .optional()
    .map_err(sql_error)
    .map(|p| p.map(PathBuf::from))
}

pub(crate) fn move_pending(db: &Connection, id: Uuid) -> io::Result<bool> {
    if !table_exists(db, "project_workspace_moves")? {
        return Ok(false);
    }
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM project_workspace_moves WHERE id=?1)",
        [id.to_string()],
        |r| r.get(0),
    )
    .map_err(sql_error)
}

pub(crate) fn still_registered(
    db: &Connection,
    id: Uuid,
    snapshot: crate::object::ObjectId,
) -> io::Result<bool> {
    if !table_exists(db, "project_workspace_roots")? || move_pending(db, id)? {
        return Ok(false);
    }
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM project_workspaces w JOIN project_workspace_roots r USING(id)
             WHERE w.id=?1 AND w.snapshot=?2)",
        params![id.to_string(), &snapshot.0[..]],
        |row| row.get(0),
    )
    .map_err(sql_error)
}

/// Which independent writable checkout heads to carry into a proposal.
/// No selectors means all provisioned checkout heads, not owner branches.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
#[derive(Clone, Copy, Default)]
pub struct WorkspaceProposalScope<'a> {
    pub components: &'a [String],
    pub include_dependencies: bool,
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceProposalDisposition {
    NotSelected,
    PinnedOnly,
    Unchanged,
    UpstreamOnly,
    AlreadyPublished,
    Carry,
    Conflict,
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
#[derive(Debug, Serialize)]
pub struct WorkspaceProposalComponent {
    pub component: Uuid,
    pub name: String,
    pub mount: String,
    pub base_commit: String,
    pub published_commit: String,
    pub checkout_commit: Option<String>,
    pub checkout_tree: Option<String>,
    /// Mounted paths changed by the checkout relative to its exact base;
    /// None means that this checkout was not inspected for paths.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changed_paths: Option<Vec<String>>,
    pub disposition: WorkspaceProposalDisposition,
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
#[derive(Debug, Serialize)]
pub struct WorkspaceProposalPlan {
    pub project: Uuid,
    pub workspace: Uuid,
    pub workspace_name: String,
    pub reference: String,
    pub base_snapshot: String,
    pub published_snapshot: String,
    pub manifest: String,
    pub carried_components: usize,
    pub conflicts: usize,
    pub path_comparison: bool,
    pub payloads_verified: bool,
    pub publication_eligible: bool,
    pub components: Vec<WorkspaceProposalComponent>,
}

pub(crate) struct WritableBindings {
    root: PathBuf,
    claim: WorkspaceClaim,
    ready: ReadyMembers,
}

impl WritableBindings {
    pub(crate) fn open(
        project: &Project,
        view: &WorkspaceView,
        snapshot: &Snapshot,
        root: PathBuf,
    ) -> io::Result<Self> {
        let selection = workspace_selection(&project.connection()?, view.id)?;
        let claim = claim_for(project, view.id, &view.name, snapshot, selection.as_ref())?;
        let ready = inspect_root(&root, &claim)?;
        Ok(Self { root, claim, ready })
    }

    pub(crate) fn contains(&self, name: &str) -> bool {
        self.claim.members.contains_key(name)
    }

    pub(crate) fn repository(&self, name: &str, expected: Uuid) -> io::Result<Repository> {
        if self.claim.members.get(name) != Some(&expected) {
            return Err(invalid(
                "workspace component binding differs from its pinned Project",
            ));
        }
        let member = self.root.join(name);
        ordinary_directory(&member)?;
        let repo = Repository::open(&member)?;
        if repo.info().id != expected || self.ready.pools.get(name) != Some(&repo.info().pool_id) {
            return Err(invalid(
                "writable workspace component identity or pool changed",
            ));
        }
        Ok(repo)
    }
}

fn claim_for(
    project: &Project,
    operation: Uuid,
    name: &str,
    snapshot: &Snapshot,
    selection: Option<&BTreeSet<Uuid>>,
) -> io::Result<WorkspaceClaim> {
    let manifest = project.snapshot_manifest(snapshot.manifest)?.manifest;
    let by_id: BTreeMap<_, _> = manifest.components.iter().map(|c| (c.id, c)).collect();
    let mut members = BTreeMap::new();
    for pin in &snapshot.pins {
        if selection.is_some_and(|ids| !ids.contains(&pin.component)) {
            continue;
        }
        let component = by_id
            .get(&pin.component)
            .ok_or_else(|| invalid("workspace pin has no manifest component"))?;
        if !crate::project_manifest::valid_name(&component.name)
            || component.repository != pin.repository
            || members
                .insert(component.name.clone(), pin.repository)
                .is_some()
        {
            return Err(invalid("workspace component binding is not canonical"));
        }
    }
    if selection.is_some_and(|ids| ids.len() != members.len()) {
        return Err(invalid(
            "workspace selection is not part of its pinned Snapshot",
        ));
    }
    Ok(WorkspaceClaim {
        project: project.info().id,
        operation,
        name: name.to_owned(),
        snapshot: snapshot.id.to_string(),
        members,
    })
}

fn workspace_selection(db: &Connection, id: Uuid) -> io::Result<Option<BTreeSet<Uuid>>> {
    if !table_exists(db, "project_workspace_selections")? {
        return Ok(None);
    }
    let encoded: Option<String> = db
        .query_row(
            "SELECT components FROM project_workspace_selections WHERE id=?1",
            [id.to_string()],
            |row| row.get(0),
        )
        .optional()
        .map_err(sql_error)?;
    encoded
        .map(|text| {
            if text.len() > 65536 {
                return Err(invalid("writable workspace selection exceeds its bound"));
            }
            let selected: BTreeSet<Uuid> = serde_json::from_str(&text).map_err(io::Error::other)?;
            if selected.is_empty()
                || selected.len() > 1024
                || selected.contains(&Uuid::nil())
                || serde_json::to_string(&selected).map_err(io::Error::other)? != text
            {
                return Err(invalid("writable workspace selection is not canonical"));
            }
            Ok(selected)
        })
        .transpose()
}

fn inspect_claim(root: &Path, expected: &WorkspaceClaim) -> io::Result<()> {
    ordinary_directory(root)?;
    ordinary_directory(&root.join(META))?;
    let claim: WorkspaceClaim = read_record(&root.join(META).join(CLAIM))?;
    if claim != *expected {
        return Err(invalid(
            "workspace root is owned by a different provisioning claim",
        ));
    }
    Ok(())
}

fn inspect_root(root: &Path, expected: &WorkspaceClaim) -> io::Result<ReadyMembers> {
    inspect_claim(root, expected)?;
    let ready: ReadyMembers = read_record(&root.join(META).join(READY))?;
    if ready.pools.keys().ne(expected.members.keys()) || ready.pools.values().any(Uuid::is_nil) {
        return Err(invalid(
            "workspace readiness marker does not cover the exact component set",
        ));
    }
    Ok(ready)
}

fn read_record<T: serde::de::DeserializeOwned>(path: &Path) -> io::Result<T> {
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(invalid(
            "workspace administrative entry is not an ordinary file",
        ));
    }
    serde_json::from_slice(&crate::io::read_bounded(fs::File::open(path)?, 1 << 20)?)
        .map_err(io::Error::other)
}

fn ordinary_directory(path: &Path) -> io::Result<()> {
    if !fs::symlink_metadata(path)?.is_dir() {
        return Err(invalid(
            "writable workspace path is not an ordinary directory",
        ));
    }
    Ok(())
}

fn table_exists(db: &Connection, name: &str) -> io::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1)",
        [name],
        |row| row.get(0),
    )
    .map_err(sql_error)
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod provision {
    mod relocation;
    use super::*;
    use crate::{
        bundle,
        local_remote::materialize_verified_workspace_member,
        object::ObjectId,
        project::bindings,
        refs::BranchName,
        snapshot_identity::Pin,
        snapshots::{SnapshotSelector, bound_repository},
    };
    use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
    #[cfg(unix)]
    use cap_std::fs::OpenOptionsExt;
    use cap_std::{
        ambient_authority,
        fs::{Dir, OpenOptions},
    };
    use rusqlite::TransactionBehavior;

    #[derive(Eq, PartialEq)]
    struct Intent {
        id: Uuid,
        name: String,
        snapshot: ObjectId,
        root: PathBuf,
        selection: Option<BTreeSet<Uuid>>,
    }

    struct PlannedProposal {
        proof: WorkspaceProposalPlan,
        manifest: ObjectId,
        edits: Vec<(String, Repository, Pin, ObjectId)>,
        competing: Vec<CompetingComponent>,
    }

    struct CompetingComponent {
        name: String,
        mount: String,
        checkout: Repository,
        base: Pin,
        published: ObjectId,
        candidate: ObjectId,
    }

    impl Project {
        /// Reserve a name and provision a fresh independent checkout for each pinned component.
        pub fn provision_workspace(
            &self,
            name: &str,
            source: &SnapshotSelector,
            into: &Path,
        ) -> io::Result<WritableWorkspace> {
            self.provision_components(name, source, into, &[], false)
        }

        /// Provision only selected writable checkouts; other Snapshot pins remain logical.
        pub fn provision_components(
            &self,
            name: &str,
            source: &SnapshotSelector,
            into: &Path,
            components: &[String],
            dependencies: bool,
        ) -> io::Result<WritableWorkspace> {
            let snapshot = self.resolve_snapshot(source)?;
            let selection = if components.is_empty() && !dependencies {
                None
            } else {
                let manifest = self.snapshot_manifest(snapshot.manifest)?.manifest;
                Some(crate::project_workspace::select_components(
                    &manifest,
                    components,
                    dependencies,
                )?)
            };
            let root = translate_destination(into)?;
            if root.starts_with(&self.info().root) {
                return Err(invalid(
                    "writable workspace must not be inside its owning Project",
                ));
            }
            let locations = bindings(&self.connection()?)?;
            // Compare every known physical owner location, without opening omitted repositories.
            if locations.values().any(|(_, owner)| root.starts_with(owner)) {
                return Err(invalid(
                    "writable workspace must not be inside a bound source repository",
                ));
            }
            for pin in &snapshot.pins {
                if selection
                    .as_ref()
                    .is_some_and(|ids| !ids.contains(&pin.component))
                {
                    continue;
                }
                let repo = bound_repository(&locations, pin.component, pin.repository)?;
                if root.starts_with(&repo.info().root) {
                    return Err(invalid(
                        "writable workspace must not be inside a bound source repository",
                    ));
                }
            }
            self.reserve_workspace_selected(name, snapshot.id, &root, selection)?;
            self.resume_workspace(name)
        }

        /// Prepare exact committed component heads from the isolated checkout
        /// without moving either the main repository refs or the Project ref.
        pub fn propose_workspace(
            &self,
            name: &str,
            reference: &BranchName,
            expected: ObjectId,
        ) -> io::Result<crate::snapshots::SnapshotIntent> {
            self.propose_workspace_from(name, reference, expected, expected)
        }

        /// Carry committed changes from an independently named, exact older
        /// view onto a descendant Project tip. Never infer same-owner merges.
        pub fn propose_workspace_from(
            &self,
            name: &str,
            reference: &BranchName,
            expected: ObjectId,
            workspace_base: ObjectId,
        ) -> io::Result<crate::snapshots::SnapshotIntent> {
            self.propose_workspace_scoped(
                name,
                reference,
                expected,
                workspace_base,
                WorkspaceProposalScope::default(),
            )
        }

        /// Carry only the explicitly selected committed checkout heads.
        /// Other component pins come from the exact expected Project tip.
        pub fn propose_workspace_scoped(
            &self,
            name: &str,
            reference: &BranchName,
            expected: ObjectId,
            workspace_base: ObjectId,
            scope: WorkspaceProposalScope<'_>,
        ) -> io::Result<crate::snapshots::SnapshotIntent> {
            self.propose_workspace_scoped_with_merge(
                name,
                reference,
                expected,
                workspace_base,
                scope,
                None,
            )
        }

        /// Explicitly permit native merges of diverged selected component heads.
        /// These merges update no component branch or worktree. An error can
        /// leave verified, unreferenced objects, but never a partial proposal.
        pub fn propose_workspace_scoped_with_merge(
            &self,
            name: &str,
            reference: &BranchName,
            expected: ObjectId,
            workspace_base: ObjectId,
            scope: WorkspaceProposalScope<'_>,
            merge_author: Option<crate::format::Identity>,
        ) -> io::Result<crate::snapshots::SnapshotIntent> {
            if merge_author.as_ref().is_some_and(|author| {
                workspace_base == expected || author.name.is_empty() || author.email.is_empty()
            }) {
                return Err(invalid(
                    "component merge requires an older workspace base and author identity",
                ));
            }
            let view = self.workspace(Some(name))?;
            let _lock = owner_lock(self, view.id)?;
            let plan = self.observe_workspace_proposal(
                &view,
                reference,
                expected,
                workspace_base,
                scope,
                false,
            )?;
            if plan.proof.conflicts != 0 && merge_author.is_none() {
                let colliding = plan
                    .proof
                    .components
                    .iter()
                    .filter(|row| row.disposition == WorkspaceProposalDisposition::Conflict)
                    .map(|row| {
                        format!(
                            "{} (workspace {}, published {}, base {})",
                            row.name,
                            row.checkout_commit
                                .as_deref()
                                .expect("observed head for a conflict"),
                            row.published_commit,
                            row.base_commit
                        )
                    })
                    .collect::<Vec<_>>();
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    format!(
                        "workspace and published Snapshot changed the same component: {}; reconcile those component histories explicitly",
                        colliding.join("; ")
                    ),
                ));
            }
            let local = bindings(&self.connection()?)?;
            let mut overrides = BTreeMap::new();
            // Keep any guarded-pool read leases alive until the Snapshot
            // preparation installs the corresponding durable retention roots.
            let mut owner_pools = Vec::new();
            if let Some(author) = merge_author {
                for item in plan.competing {
                    let owner =
                        bound_repository(&local, item.base.component, item.base.repository)?;
                    let result = (|| {
                        owner.verify_commit_closure(item.published)?;
                        if owner.commit_merge_bases(item.base.commit, item.published)?
                            != [item.base.commit]
                        {
                            return Err(conflict("published component is not a descendant of the workspace component base"));
                        }
                        bundle::copy_local_objects(
                            &item.checkout,
                            &owner,
                            item.candidate,
                            Some(item.base.commit),
                        )?;
                        owner.merge_workspace_heads(item.published, item.candidate, author.clone())
                    })()
                    .map_err(|error: io::Error| {
                        io::Error::new(
                            error.kind(),
                            format!("cannot merge component {} at {}: {error}", item.name, item.mount),
                        )
                    })?;
                    if result != item.published {
                        overrides.insert(item.name, crate::selector::Revision::Commit(result));
                        owner_pools.push(owner);
                    }
                }
            }
            if plan.edits.is_empty() && overrides.is_empty() {
                return Err(conflict(
                    "workspace has no committed component changes to propose",
                ));
            }
            for (name, checkout, pin, commit) in plan.edits {
                let owner = bound_repository(&local, pin.component, pin.repository)?;
                bundle::copy_local_objects(&checkout, &owner, commit, Some(pin.commit))?;
                overrides.insert(name, crate::selector::Revision::Commit(commit));
                owner_pools.push(owner);
            }
            let intent = self.prepare_snapshot_from_writable_workspace(
                reference,
                expected,
                &overrides,
                view.id,
                plan.manifest,
                workspace_base,
            );
            drop(owner_pools);
            intent
        }

        /// Inspect the same scoped heads as proposal preparation without
        /// moving refs, creating an intent, or copying objects to owner pools.
        pub fn plan_workspace_proposal(
            &self,
            name: &str,
            reference: &BranchName,
            expected: ObjectId,
            workspace_base: ObjectId,
            scope: WorkspaceProposalScope<'_>,
        ) -> io::Result<WorkspaceProposalPlan> {
            self.plan_workspace_proposal_profile(
                name,
                reference,
                expected,
                workspace_base,
                scope,
                false,
            )
        }

        pub fn plan_workspace_proposal_profile(
            &self,
            name: &str,
            reference: &BranchName,
            expected: ObjectId,
            workspace_base: ObjectId,
            scope: WorkspaceProposalScope<'_>,
            paths: bool,
        ) -> io::Result<WorkspaceProposalPlan> {
            let view = self.workspace(Some(name))?;
            if registered_root(&self.connection()?, view.id)?.is_none() {
                return Err(invalid("workspace has no independent writable checkouts"));
            }
            let _lock = observation_lock(self, view.id)?;
            self.observe_workspace_proposal(
                &view,
                reference,
                expected,
                workspace_base,
                scope,
                paths,
            )
            .map(|plan| plan.proof)
        }

        fn observe_workspace_proposal(
            &self,
            view: &WorkspaceView,
            reference: &BranchName,
            expected: ObjectId,
            workspace_base: ObjectId,
            scope: WorkspaceProposalScope<'_>,
            paths: bool,
        ) -> io::Result<PlannedProposal> {
            use WorkspaceProposalDisposition::*;
            if scope.components.is_empty() && scope.include_dependencies {
                return Err(invalid(
                    "workspace proposal dependencies require selected components",
                ));
            }
            if view.snapshot != workspace_base {
                return Err(conflict(
                    "writable workspace is not at the exact selected base",
                ));
            }
            if self.snapshot_ref(reference)? != Some(expected) {
                return Err(conflict(
                    "Project ref does not match the exact expected tip",
                ));
            }
            let base = self.resolve_snapshot(&SnapshotSelector::Id(workspace_base))?;
            let published = if workspace_base == expected {
                base.clone()
            } else {
                let tip = self.resolve_snapshot(&SnapshotSelector::Id(expected))?;
                if !self.prove_snapshot_ancestor(&tip, workspace_base, 4096)? {
                    return Err(conflict(
                        "expected Project tip is not a verified descendant of the workspace base",
                    ));
                }
                tip
            };
            let manifest = self.manifest()?;
            if manifest.id != base.manifest || manifest.id != published.manifest {
                return Err(conflict(
                    "Project composition changed since workspace provisioning",
                ));
            }
            let selected = if scope.components.is_empty() {
                None
            } else {
                Some(crate::project_workspace::select_components(
                    &manifest.manifest,
                    scope.components,
                    scope.include_dependencies,
                )?)
            };
            let db = self.connection()?;
            if move_pending(&db, view.id)? {
                return Err(conflict(
                    "finish or cancel the writable workspace move before proposing",
                ));
            }
            let root = registered_root(&db, view.id)?
                .ok_or_else(|| invalid("workspace has no independent writable checkouts"))?;
            let physical = WritableBindings::open(self, view, &base, root)?;
            let by_id: BTreeMap<_, _> = manifest
                .manifest
                .components
                .iter()
                .map(|component| (component.id, component))
                .collect();
            if let Some(ids) = &selected {
                // Check the entire selection before resolving any mutable
                // checkout path or copying its objects to an owner pool.
                for id in ids {
                    let component = by_id.get(id).ok_or_else(|| {
                        invalid("selected workspace component is absent from the exact manifest")
                    })?;
                    if !physical.contains(&component.name) {
                        return Err(io::Error::new(
                            io::ErrorKind::NotFound,
                            format!(
                                "workspace component {} has no writable checkout",
                                component.name
                            ),
                        ));
                    }
                }
            }
            let published_pins: BTreeMap<_, _> = published
                .pins
                .iter()
                .map(|pin| (pin.component, pin))
                .collect();
            let mut edits = Vec::new();
            let mut competing = Vec::new();
            let mut rows = Vec::new();
            let mut conflicts = 0;
            let mut tree_budget = 2_000_000usize;
            let mut path_budget = 32usize << 20;
            for pin in &base.pins {
                let component = by_id
                    .get(&pin.component)
                    .ok_or_else(|| invalid("workspace component is no longer in the manifest"))?;
                let incoming = published_pins.get(&pin.component).ok_or_else(|| {
                    invalid("published Snapshot is missing a workspace component")
                })?;
                let mut row = WorkspaceProposalComponent {
                    component: pin.component,
                    name: component.name.clone(),
                    mount: component.mount.clone(),
                    base_commit: pin.commit.to_string(),
                    published_commit: incoming.commit.to_string(),
                    checkout_commit: None,
                    checkout_tree: None,
                    changed_paths: None,
                    disposition: NotSelected,
                };
                row.disposition = if selected
                    .as_ref()
                    .is_some_and(|ids| !ids.contains(&pin.component))
                {
                    NotSelected
                } else if !physical.contains(&component.name) {
                    PinnedOnly
                } else {
                    let checkout = physical.repository(&component.name, pin.repository)?;
                    let revision =
                        checkout.inspect_revision(&crate::selector::Revision::Current)?;
                    row.checkout_commit = Some(revision.id.to_string());
                    row.checkout_tree = Some(revision.commit.root.to_string());
                    if paths {
                        let (old, new) = crate::tree_review::changed_tree_files(
                            &checkout,
                            pin.tree,
                            revision.commit.root,
                            &mut tree_budget,
                        )?;
                        let changed = old.keys().chain(new.keys()).collect::<BTreeSet<_>>();
                        let mut mounted = Vec::new();
                        for path in changed {
                            if old.get(path) == new.get(path) {
                                continue;
                            }
                            let full: crate::path::RepoPath =
                                format!("{}/{}", component.mount, path.as_str())
                                    .parse()
                                    .map_err(io::Error::other)?;
                            path_budget = path_budget
                                .checked_sub(full.as_str().len() + 16)
                                .ok_or_else(|| {
                                    invalid(
                                        "workspace proposal path report exceeds its byte budget",
                                    )
                                })?;
                            mounted.push(full.as_str().to_owned());
                        }
                        row.changed_paths = Some(mounted);
                    }
                    if revision.id == pin.commit {
                        if incoming.commit == pin.commit {
                            Unchanged
                        } else {
                            UpstreamOnly
                        }
                    } else if revision.id == incoming.commit {
                        AlreadyPublished
                    } else if workspace_base != expected && incoming.commit != pin.commit {
                        competing.push(CompetingComponent {
                            name: component.name.clone(),
                            mount: component.mount.clone(),
                            checkout,
                            base: *pin,
                            published: incoming.commit,
                            candidate: revision.id,
                        });
                        conflicts += 1;
                        Conflict
                    } else {
                        edits.push((component.name.clone(), checkout, *pin, revision.id));
                        Carry
                    }
                };
                rows.push(row);
            }
            let latest = self.workspace(Some(&view.name))?;
            if latest.id != view.id
                || latest.snapshot != view.snapshot
                || self.snapshot_ref(reference)? != Some(expected)
                || self.manifest()?.id != manifest.id
            {
                return Err(conflict(
                    "workspace or published Project changed during proposal observation",
                ));
            }
            let proof = WorkspaceProposalPlan {
                project: self.info().id,
                workspace: view.id,
                workspace_name: view.name.clone(),
                reference: reference.as_str().to_owned(),
                base_snapshot: workspace_base.to_string(),
                published_snapshot: expected.to_string(),
                manifest: manifest.id.to_string(),
                carried_components: edits.len(),
                conflicts,
                path_comparison: paths,
                payloads_verified: false,
                publication_eligible: false,
                components: rows,
            };
            Ok(PlannedProposal {
                proof,
                manifest: manifest.id,
                edits,
                competing,
            })
        }

        pub fn resume_workspace(&self, name: &str) -> io::Result<WritableWorkspace> {
            self.resume_workspace_with(name, |_, _| {})
        }

        #[cfg(test)]
        pub(super) fn reserve_workspace(
            &self,
            name: &str,
            snapshot: ObjectId,
            root: &Path,
        ) -> io::Result<()> {
            self.reserve_workspace_selected(name, snapshot, root, None)
        }

        pub(super) fn reserve_workspace_selected(
            &self,
            name: &str,
            snapshot: ObjectId,
            root: &Path,
            selection: Option<BTreeSet<Uuid>>,
        ) -> io::Result<()> {
            if !crate::project_manifest::valid_name(name) {
                return Err(invalid("invalid writable workspace name"));
            }
            let path = root
                .to_str()
                .ok_or_else(|| invalid("workspace destination must be valid UTF-8"))?;
            let mut db = self.connection()?;
            let tx = db
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(sql_error)?;
            crate::project_workspace::ensure_schema(&tx)?;
            ensure_schema(&tx)?;
            if let Some(intent) = read_intent(&tx, name)? {
                if intent.snapshot == snapshot
                    && intent.root == root
                    && intent.selection == selection
                {
                    return Ok(());
                }
                return Err(conflict(
                    "workspace name already has a different provisioning claim",
                ));
            }
            match crate::project_workspace::read_view(&tx, Some(name)) {
                Ok(view) => {
                    if view.snapshot == snapshot
                        && registered_root(&tx, view.id)?.as_deref() == Some(root)
                        && workspace_selection(&tx, view.id)? == selection
                    {
                        return Ok(());
                    }
                    return Err(conflict("workspace name is already registered"));
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                Err(error) => return Err(error),
            }
            if relocation::target_reserved(&tx, path)? {
                return Err(conflict(
                    "workspace destination is reserved by a pending move",
                ));
            }
            match fs::symlink_metadata(root) {
                Ok(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        "workspace destination already exists",
                    ));
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                Err(error) => return Err(error),
            }
            let id = Uuid::new_v4();
            if tx.execute(
                "INSERT INTO project_workspace_provisions(id,name,snapshot,root) VALUES(?1,?2,?3,?4)
                 ON CONFLICT DO NOTHING",
                params![id.to_string(), name, &snapshot.0[..], path],
            ).map_err(sql_error)? != 1 {
                return Err(conflict("workspace destination is already reserved"));
            }
            if let Some(selection) = selection {
                tx.execute(
                    "INSERT INTO project_workspace_selections VALUES(?1,?2)",
                    params![
                        id.to_string(),
                        serde_json::to_string(&selection).map_err(io::Error::other)?
                    ],
                )
                .map_err(sql_error)?;
            }
            tx.commit().map_err(sql_error)
        }

        pub(super) fn resume_workspace_with(
            &self,
            name: &str,
            mut cut: impl FnMut(&str, usize),
        ) -> io::Result<WritableWorkspace> {
            let mut db = self.connection()?;
            if !table_exists(&db, "project_workspace_provisions")? {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "no writable workspace provisioning claim",
                ));
            }
            let Some(intent) = read_intent(&db, name)? else {
                let view = crate::project_workspace::read_view(&db, Some(name))?;
                let root = registered_root(&db, view.id)?
                    .ok_or_else(|| invalid("workspace is a view, not a writable checkout"))?;
                let snapshot = self.resolve_snapshot(&SnapshotSelector::Id(view.snapshot))?;
                let selection = workspace_selection(&db, view.id)?;
                let claim = claim_for(self, view.id, &view.name, &snapshot, selection.as_ref())?;
                inspect_root(&root, &claim)?;
                return Ok(receipt(&claim, root));
            };
            let _lock = owner_lock(self, intent.id)?;
            let current = read_intent(&db, name)?
                .ok_or_else(|| conflict("workspace claim was completed concurrently"))?;
            if current != intent {
                return Err(conflict("workspace claim changed before provisioning"));
            }
            let snapshot = self.resolve_snapshot(&SnapshotSelector::Id(intent.snapshot))?;
            let claim = claim_for(
                self,
                intent.id,
                &intent.name,
                &snapshot,
                intent.selection.as_ref(),
            )?;
            let parent = intent
                .root
                .parent()
                .ok_or_else(|| invalid("workspace has no destination parent"))?;
            let stage = parent.join(format!(".ravel-workspace-{}", intent.id));
            match fs::symlink_metadata(&intent.root) {
                Ok(_) => {
                    inspect_root(&intent.root, &claim)?;
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    provision_stage(self, &stage, &claim, &snapshot, &mut cut)?;
                    cut("before-root", 0);
                    crate::io::move_directory_new(&stage, &intent.root)?;
                    flush(parent)?;
                    cut("after-root", 0);
                }
                Err(error) => return Err(error),
            }

            let physical = inspect_root(&intent.root, &claim)?;
            let verified = WritableBindings {
                root: intent.root.clone(),
                claim: claim.clone(),
                ready: physical,
            };
            for (name, id) in &claim.members {
                verified.repository(name, *id)?;
            }
            let tx = db
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(sql_error)?;
            let current =
                read_intent(&tx, name)?.ok_or_else(|| conflict("workspace claim disappeared"))?;
            if current != intent {
                return Err(conflict("workspace claim changed before registration"));
            }
            tx.execute(
                "INSERT INTO project_workspaces(id,name,snapshot) VALUES(?1,?2,?3)",
                params![intent.id.to_string(), intent.name, &intent.snapshot.0[..]],
            )
            .map_err(sql_error)?;
            tx.execute(
                "INSERT INTO project_workspace_roots(id,root) VALUES(?1,?2)",
                params![
                    intent.id.to_string(),
                    intent
                        .root
                        .to_str()
                        .ok_or_else(|| invalid("invalid workspace root"))?
                ],
            )
            .map_err(sql_error)?;
            tx.execute(
                "DELETE FROM project_workspace_provisions WHERE id=?1",
                [intent.id.to_string()],
            )
            .map_err(sql_error)?;
            tx.commit().map_err(sql_error)?;
            Ok(receipt(&claim, intent.root))
        }
    }

    fn workspace_owner_file(project: &Project, id: Uuid, create: bool) -> io::Result<fs::File> {
        let meta = project.info().root.join(crate::project::METADATA);
        let lock_dir = Dir::open_ambient_dir(&meta, ambient_authority())?;
        let mut options = OpenOptions::new();
        options
            .read(true)
            .write(create)
            .create(create)
            .follow(FollowSymlinks::No);
        #[cfg(unix)]
        options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
        let owner = lock_dir
            .open_with(format!("workspace-{id}.lock"), &options)?
            .into_std();
        if !owner.metadata()?.is_file() {
            return Err(invalid("workspace owner lock is not a regular file"));
        }
        Ok(owner)
    }

    fn owner_lock(project: &Project, id: Uuid) -> io::Result<fs::File> {
        let owner = workspace_owner_file(project, id, true)?;
        fs2::FileExt::try_lock_exclusive(&owner)?;
        Ok(owner)
    }

    fn observation_lock(project: &Project, id: Uuid) -> io::Result<fs::File> {
        let owner = workspace_owner_file(project, id, false)?;
        fs2::FileExt::try_lock_shared(&owner)?;
        Ok(owner)
    }

    fn provision_stage(
        project: &Project,
        stage: &Path,
        claim: &WorkspaceClaim,
        snapshot: &Snapshot,
        cut: &mut impl FnMut(&str, usize),
    ) -> io::Result<()> {
        match fs::symlink_metadata(stage) {
            Ok(_) => inspect_claim(stage, claim)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let parent = stage
                    .parent()
                    .ok_or_else(|| invalid("workspace staging parent missing"))?;
                let temp = tempfile::Builder::new()
                    .prefix(".ravel-stage-seed-")
                    .tempdir_in(parent)?;
                let dir = temp.path().join("workspace");
                fs::create_dir(&dir)?;
                fs::create_dir(dir.join(META))?;
                crate::io::publish_new(
                    &dir.join(META).join(CLAIM),
                    &serde_json::to_vec(claim).map_err(io::Error::other)?,
                )?;
                flush(&dir)?;
                crate::io::move_directory_new(&dir, stage)?;
                flush(parent)?;
            }
            Err(error) => return Err(error),
        }
        match fs::symlink_metadata(stage.join(META).join(READY)) {
            Ok(_) => {
                let ready = inspect_root(stage, claim)?;
                let bound = WritableBindings {
                    root: stage.to_path_buf(),
                    claim: claim.clone(),
                    ready,
                };
                let manifest = project.snapshot_manifest(snapshot.manifest)?.manifest;
                let by_id: BTreeMap<_, _> = manifest.components.iter().map(|c| (c.id, c)).collect();
                for pin in &snapshot.pins {
                    let component = by_id
                        .get(&pin.component)
                        .ok_or_else(|| invalid("workspace component lookup failed"))?;
                    if !bound.contains(&component.name) {
                        continue;
                    }
                    let repo = bound.repository(&component.name, pin.repository)?;
                    verify_staged(&repo, pin)?;
                }
                return Ok(());
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
        let local = bindings(&project.connection()?)?;
        let manifest = project.snapshot_manifest(snapshot.manifest)?.manifest;
        let by_id: BTreeMap<_, _> = manifest.components.iter().map(|c| (c.id, c)).collect();
        let mut ready = ReadyMembers {
            pools: BTreeMap::new(),
        };
        for pin in &snapshot.pins {
            let component = by_id
                .get(&pin.component)
                .ok_or_else(|| invalid("workspace component lookup failed"))?;
            if !claim.members.contains_key(&component.name) {
                continue;
            }
            let target = stage.join(&component.name);
            match fs::symlink_metadata(&target) {
                Ok(_) => ordinary_directory(&target)?,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    let original = bound_repository(&local, pin.component, pin.repository)?;
                    provision_member(&original, pin, stage, &target)?;
                }
                Err(error) => return Err(error),
            }
            let staged = Repository::open(&target)?;
            verify_staged(&staged, pin)?;
            ready
                .pools
                .insert(component.name.clone(), staged.info().pool_id);
            cut("after-member", ready.pools.len() - 1);
        }
        crate::io::publish_new(
            &stage.join(META).join(READY),
            &serde_json::to_vec(&ready).map_err(io::Error::other)?,
        )?;
        flush(stage)
    }

    fn verify_staged(repo: &Repository, pin: &Pin) -> io::Result<()> {
        let main = "main".parse().map_err(io::Error::other)?;
        if repo.info().id != pin.repository
            || repo.read_branch(&main)? != Some(pin.commit)
            || repo.current_branch()? != main
            || !repo.status(&main, true)?.is_empty()
        {
            return Err(invalid(
                "staged workspace component differs from its exact clean pin",
            ));
        }
        repo.verify_commit_closure(pin.commit)
    }

    fn provision_member(
        source: &Repository,
        pin: &Pin,
        stage: &Path,
        target: &Path,
    ) -> io::Result<()> {
        let scratch = tempfile::Builder::new()
            .prefix("member-")
            .tempdir_in(stage.join(META))?;
        let native = scratch.path().join("native");
        fs::create_dir(&native)?;
        let main: BranchName = "main".parse().map_err(io::Error::other)?;
        let staged = Repository::initialize_restored(&native, pin.repository, |repo| {
            bundle::copy_provisional_clone_objects(source, repo, pin.commit)?;
            bundle::publish(repo, &main, None, pin.commit)
        })?;
        let root = scratch.path().join("checkout");
        materialize_verified_workspace_member(staged, pin.commit, &root)?;
        crate::io::move_directory_new(&root, target)?;
        flush(stage)
    }

    fn ensure_schema(db: &Connection) -> io::Result<()> {
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS project_workspace_provisions(
                id TEXT PRIMARY KEY, name TEXT NOT NULL COLLATE NOCASE UNIQUE,
                snapshot BLOB NOT NULL REFERENCES snapshots(id), root TEXT NOT NULL UNIQUE
            ) WITHOUT ROWID, STRICT;
            CREATE TABLE IF NOT EXISTS project_workspace_roots(
                id TEXT PRIMARY KEY REFERENCES project_workspaces(id) ON DELETE CASCADE,
                root TEXT NOT NULL UNIQUE
            ) WITHOUT ROWID, STRICT;
            CREATE TABLE IF NOT EXISTS project_workspace_selections(
                id TEXT PRIMARY KEY, components TEXT NOT NULL CHECK(length(components) BETWEEN 1 AND 65536)
            ) WITHOUT ROWID, STRICT;
            CREATE TRIGGER IF NOT EXISTS forget_closed_workspace_selection
            AFTER DELETE ON project_workspaces BEGIN
                DELETE FROM project_workspace_selections WHERE id=OLD.id;
            END;",
        )
        .map_err(sql_error)
    }

    fn read_intent(db: &Connection, name: &str) -> io::Result<Option<Intent>> {
        db.query_row(
            "SELECT id,name,snapshot,root FROM project_workspace_provisions WHERE name=?1",
            [name],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Vec<u8>>(2)?,
                    row.get::<_, String>(3)?,
                ))
            },
        )
        .optional()
        .map_err(sql_error)?
        .map(|(id, name, snapshot, root)| {
            let id = id.parse().map_err(io::Error::other)?;
            Ok(Intent {
                id,
                name,
                snapshot: ObjectId(
                    snapshot
                        .try_into()
                        .map_err(|_| invalid("invalid workspace intent snapshot"))?,
                ),
                root: PathBuf::from(root),
                selection: workspace_selection(db, id)?,
            })
        })
        .transpose()
    }

    fn receipt(claim: &WorkspaceClaim, root: PathBuf) -> WritableWorkspace {
        WritableWorkspace {
            id: claim.operation,
            name: claim.name.clone(),
            snapshot: claim.snapshot.clone(),
            components: claim
                .members
                .keys()
                .map(|name| (name.clone(), root.join(name)))
                .collect(),
            root,
        }
    }

    fn translate_destination(path: &Path) -> io::Result<PathBuf> {
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let base = path
            .file_name()
            .ok_or_else(|| invalid("writable workspace requires a new directory name"))?;
        #[cfg(windows)]
        if base
            .to_str()
            .and_then(|name| name.parse::<crate::path::RepoPath>().ok())
            .is_none()
        {
            return Err(invalid(
                "workspace destination leaf is not portable on Windows",
            ));
        }
        Ok(fs::canonicalize(parent)?.join(base))
    }

    #[cfg(unix)]
    fn flush(path: &Path) -> io::Result<()> {
        fs::File::open(path)?.sync_all()
    }

    // The regular owner/ready files are still synced. Windows uses the
    // native write-through no-replacement move, not a directory-fsync claim.
    #[cfg(windows)]
    fn flush(_path: &Path) -> io::Result<()> {
        Ok(())
    }

    fn conflict(message: &'static str) -> io::Error {
        io::Error::new(io::ErrorKind::WouldBlock, message)
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos", windows)))]
mod tests {
    use super::*;
    use crate::{
        format::Identity, project::ComponentSpec, refs::BranchName, snapshots::SnapshotSelector,
    };
    use std::process::Command;

    struct Fixture {
        temp: tempfile::TempDir,
        project: Project,
        app: Repository,
        lib: Repository,
        snapshot: Snapshot,
    }

    fn directory(root: &Path, name: &str) -> PathBuf {
        let path = root.join(name);
        fs::create_dir(&path).unwrap();
        path
    }

    fn commit(repo: &Repository, bytes: &[u8]) -> crate::object::ObjectId {
        fs::write(repo.info().root.join("file"), bytes).unwrap();
        repo.stage_files(vec!["file".parse().unwrap()]).unwrap();
        repo.commit_staged(
            &"main".parse().unwrap(),
            Identity {
                name: b"Fixture".to_vec(),
                email: b"fixture@example.test".to_vec(),
                seconds: 1984,
                offset_minutes: 0,
            },
            b"writable workspace fixture".to_vec(),
        )
        .unwrap()
    }

    impl Fixture {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let app = Repository::initialize(&directory(temp.path(), "source-app")).unwrap();
            let lib = Repository::initialize(&directory(temp.path(), "source-lib")).unwrap();
            let project =
                Project::initialize(&directory(temp.path(), "project"), "workspace").unwrap();
            for (name, mount, repo, bytes) in [
                ("app", "extension/app", &app, b"pinned app".as_slice()),
                (
                    "lib",
                    "dependencies/lib",
                    &lib,
                    b"pinned library".as_slice(),
                ),
            ] {
                commit(repo, bytes);
                project
                    .add_component(
                        repo,
                        ComponentSpec {
                            name: name.to_owned(),
                            mount: mount.to_owned(),
                            role: "source".to_owned(),
                            requires: vec![],
                        },
                    )
                    .unwrap();
            }
            let pending = project
                .prepare_snapshot(&"main".parse().unwrap(), None, &BTreeMap::new())
                .unwrap();
            let snapshot = project.resume_snapshot(pending.operation).unwrap();
            Self {
                temp,
                project,
                app,
                lib,
                snapshot,
            }
        }
        fn provision(&self, name: &str) -> WritableWorkspace {
            self.project
                .provision_workspace(
                    name,
                    &SnapshotSelector::Id(self.snapshot.id),
                    &self.temp.path().join(name),
                )
                .unwrap()
        }
    }

    #[test]
    fn writable_workspace_move_cut_child() {
        let Some(root) = std::env::var_os("RAVEL_WORKSPACE_MOVE_TEST_PROJECT") else {
            return;
        };
        let target = std::env::var_os("RAVEL_WORKSPACE_MOVE_TEST_TARGET").unwrap();
        let point = std::env::var("RAVEL_WORKSPACE_MOVE_TEST_POINT").unwrap();
        let project = Project::open(Path::new(&root)).unwrap();
        project
            .move_workspace_with("selected", Path::new(&target), |at| {
                if at == point {
                    std::process::exit(if at == "before-root" { 82 } else { 83 });
                }
            })
            .unwrap();
        panic!("did not reach isolated workspace move cut");
    }

    #[test]
    fn workspace_move_preserves_partial_ownership_and_recovers_both_directory_boundaries() {
        let f = Fixture::new();
        let old = f.temp.path().join("old-checkout");
        let new = f.temp.path().join("moved-checkout");
        let original = f
            .project
            .provision_components(
                "selected",
                &SnapshotSelector::Id(f.snapshot.id),
                &old,
                &["app".into()],
                false,
            )
            .unwrap();
        assert!(!old.join("lib").exists());
        let main: BranchName = "main".parse().unwrap();
        let owner_tip = f.app.read_branch(&main).unwrap();
        let checkout = Repository::open(&old.join("app")).unwrap();
        let pool = checkout.info().pool_id;
        let contributed = commit(&checkout, b"exact moved workspace contribution");
        fs::write(
            old.join("app/file"),
            b"uncommitted after exact contribution",
        )
        .unwrap();
        fs::write(old.join("app/staged"), b"staged separately").unwrap();
        checkout
            .stage_files(vec!["staged".parse().unwrap()])
            .unwrap();
        let staged = checkout.staged_entries().unwrap();
        drop(checkout);

        let cut = |at| {
            Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "project_writable_workspace::tests::writable_workspace_move_cut_child",
                ])
                .env("RAVEL_WORKSPACE_MOVE_TEST_PROJECT", &f.project.info().root)
                .env("RAVEL_WORKSPACE_MOVE_TEST_TARGET", &new)
                .env("RAVEL_WORKSPACE_MOVE_TEST_POINT", at)
                .status()
                .unwrap()
        };

        assert_eq!(cut("before-root").code(), Some(82));
        assert!(old.exists());
        assert!(!new.exists());
        fs::create_dir(&new).unwrap();
        fs::write(new.join("other"), b"competing occupant").unwrap();
        assert!(f.project.move_writable_workspace("selected", &new).is_err());
        assert!(f.project.close_workspace("selected").is_err());
        assert!(
            f.project
                .propose_workspace("selected", &main, f.snapshot.id)
                .is_err()
        );
        assert_eq!(fs::read(new.join("other")).unwrap(), b"competing occupant");
        f.project
            .cancel_writable_workspace_move("selected")
            .unwrap();
        assert!(old.exists());
        assert_eq!(fs::read(new.join("other")).unwrap(), b"competing occupant");
        fs::remove_file(new.join("other")).unwrap();
        fs::remove_dir(&new).unwrap();

        assert_eq!(cut("after-root").code(), Some(83));
        assert!(!old.exists());
        assert!(new.exists());
        assert!(
            f.project
                .cancel_writable_workspace_move("selected")
                .is_err()
        );
        assert!(f.project.close_workspace("selected").is_err());
        let relocated = f.project.move_writable_workspace("selected", &new).unwrap();
        assert_eq!(relocated.id, original.id);
        assert_eq!(relocated.snapshot, original.snapshot);
        assert_eq!(relocated.components.len(), 1);
        assert!(!new.join("lib").exists());
        assert_eq!(
            f.project
                .move_writable_workspace("selected", &new)
                .unwrap()
                .id,
            original.id
        );
        let checkout = Repository::open(&new.join("app")).unwrap();
        assert_eq!(checkout.info().pool_id, pool);
        assert_eq!(checkout.staged_entries().unwrap(), staged);
        assert_eq!(
            fs::read(new.join("app/file")).unwrap(),
            b"uncommitted after exact contribution"
        );
        let pending = f
            .project
            .propose_workspace("selected", &main, f.snapshot.id)
            .unwrap();
        assert_eq!(pending.workspace_origin, Some(original.id));
        assert!(
            pending
                .snapshot
                .pins
                .iter()
                .any(|p| p.repository == f.app.info().id && p.commit == contributed)
        );
        assert_eq!(f.app.read_branch(&main).unwrap(), owner_tip);
        assert_eq!(f.project.snapshot_ref(&main).unwrap(), Some(f.snapshot.id));
    }

    #[test]
    fn provisioned_independent_native_workspaces_never_move_original_or_peer_refs() {
        let f = Fixture::new();
        let left = f.provision("alpha");
        let right = f.provision("beta");
        let main: BranchName = "main".parse().unwrap();
        let main_pin = f.app.read_branch(&main).unwrap();
        let app_left = Repository::open(&left.components["app"]).unwrap();
        let app_right = Repository::open(&right.components["app"]).unwrap();
        assert_eq!(app_left.info().id, f.app.info().id);
        assert_eq!(app_right.info().id, f.app.info().id);
        assert_ne!(app_left.info().pool_id, app_right.info().pool_id);
        assert_ne!(app_left.info().pool_id, f.app.info().pool_id);
        assert_eq!(app_right.read_branch(&main).unwrap(), main_pin);
        let left_tip = commit(&app_left, b"the independent left commit");
        fs::write(app_left.info().root.join("file"), b"left-only dirty bytes").unwrap();
        assert_eq!(f.app.read_branch(&main).unwrap(), main_pin);
        assert_eq!(app_right.read_branch(&main).unwrap(), main_pin);
        assert_eq!(
            fs::read(app_right.info().root.join("file")).unwrap(),
            b"pinned app"
        );
        assert_eq!(
            fs::read(f.lib.info().root.join("file")).unwrap(),
            b"pinned library"
        );
        assert_eq!(
            fs::read(right.components["lib"].join("file")).unwrap(),
            b"pinned library"
        );
        let a = f.project.workspace(Some("alpha")).unwrap();
        let b = f.project.workspace(Some("beta")).unwrap();
        let status = f.project.workspace_view_status(&a).unwrap();
        let local = status.iter().find(|c| c.name == "app").unwrap();
        assert_eq!(local.head.as_deref(), Some(left_tip.to_string().as_str()));
        assert_eq!(local.checkout.as_ref(), Some(&left.components["app"]));
        assert!(!local.paths.is_empty());
        assert!(
            f.project
                .workspace_view_status(&b)
                .unwrap()
                .iter()
                .all(|c| c.paths.is_empty())
        );
        assert!(
            f.project
                .repin_workspace("alpha", f.snapshot.id, &SnapshotSelector::Id(f.snapshot.id))
                .is_err()
        );
        f.project.close_workspace("alpha").unwrap();
        assert!(f.project.workspace(Some("alpha")).is_err());
        assert_eq!(
            fs::read(left.components["app"].join("file")).unwrap(),
            b"left-only dirty bytes"
        );
        assert_eq!(app_left.read_branch(&main).unwrap(), Some(left_tip));
        app_left.verify(true).unwrap();
        app_right.verify(true).unwrap();
    }

    #[test]
    fn local_writable_workspace_cut_child() {
        let Some(root) = std::env::var_os("RAVEL_WORKSPACE_CUT_PROJECT") else {
            return;
        };
        let boundary = std::env::var("RAVEL_WORKSPACE_CUT_PHASE").unwrap();
        let project = Project::open(Path::new(&root)).unwrap();
        project
            .resume_workspace_with("cut", |phase, n| {
                if boundary == phase && n == 0 {
                    std::process::exit(91);
                }
            })
            .unwrap();
        panic!("workspace provisioning cut did not occur");
    }

    #[test]
    fn interrupted_linked_workspace_preserves_exact_typed_member_offline() {
        let f = Fixture::new();
        let original = &f.app.info().root;
        fs::create_dir(original.join("notes")).unwrap();
        fs::write(
            original.join("notes/pinned"),
            b"exact linked Project contents",
        )
        .unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("notes/pinned", original.join("file-link")).unwrap();
            std::os::unix::fs::symlink("notes", original.join("folder-link")).unwrap();
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::{symlink_dir, symlink_file};
            if let Err(error) = symlink_file("notes\\pinned", original.join("file-link"))
                .and_then(|()| symlink_dir("notes", original.join("folder-link")))
            {
                if error.raw_os_error() == Some(1314)
                    && std::env::var_os("RAVEL_REQUIRE_WINDOWS_LINKS").is_none()
                {
                    return;
                }
                panic!("native linked writable workspace fixture needs link permission: {error}");
            }
        }
        let main: BranchName = "main".parse().unwrap();
        f.app
            .stage_files_and_links(
                ["file-link", "folder-link", "notes/pinned"]
                    .map(|path| path.parse().unwrap())
                    .to_vec(),
            )
            .unwrap();
        let tip = f
            .app
            .commit_staged(
                &main,
                Identity {
                    name: b"Fixture".to_vec(),
                    email: b"fixture@example.test".to_vec(),
                    seconds: 2000,
                    offset_minutes: 0,
                },
                b"exact linked member".to_vec(),
            )
            .unwrap();
        let pending = f
            .project
            .prepare_snapshot(
                &main,
                Some(f.snapshot.id),
                &BTreeMap::from([("app".into(), crate::selector::Revision::Commit(tip))]),
            )
            .unwrap();
        let snapshot = f.project.resume_snapshot(pending.operation).unwrap();
        let selected = BTreeSet::from([snapshot
            .pins
            .iter()
            .find(|p| p.repository == f.app.info().id)
            .unwrap()
            .component]);
        let into = f.temp.path().join("linked-worktree");
        f.project
            .reserve_workspace_selected("cut", snapshot.id, &into, Some(selected))
            .unwrap();
        fs::write(original.join("notes/pinned"), b"dirty owner content").unwrap();
        let child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "project_writable_workspace::tests::local_writable_workspace_cut_child",
            ])
            .env("RAVEL_WORKSPACE_CUT_PROJECT", &f.project.info().root)
            .env("RAVEL_WORKSPACE_CUT_PHASE", "after-member")
            .output()
            .unwrap();
        assert_eq!(child.status.code(), Some(91), "{child:?}");
        assert!(!into.exists() && f.project.workspace(Some("cut")).is_err());
        let stage = fs::read_dir(f.temp.path())
            .unwrap()
            .map(Result::unwrap)
            .find(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(".ravel-workspace-")
            })
            .unwrap()
            .path();
        let pool = Repository::open(&stage.join("app")).unwrap().info().pool_id;
        let original = original.clone();
        let library = f.lib.info().root.clone();
        drop(f.app);
        drop(f.lib);
        fs::rename(original, f.temp.path().join("app-offline")).unwrap();
        fs::rename(library, f.temp.path().join("lib-offline")).unwrap();

        let resumed = f.project.resume_workspace("cut").unwrap();
        assert_eq!(resumed.snapshot, snapshot.id.to_string());
        assert_eq!(resumed.components.len(), 1);
        let checked = &resumed.components["app"];
        let repo = Repository::open(checked).unwrap();
        assert_eq!(repo.info().pool_id, pool);
        for name in ["file-link", "folder-link"] {
            assert!(checked.join(name).symlink_metadata().unwrap().is_symlink());
        }
        assert_eq!(
            fs::read(checked.join("file-link")).unwrap(),
            b"exact linked Project contents"
        );
        assert_eq!(
            fs::read(checked.join("folder-link/pinned")).unwrap(),
            b"exact linked Project contents"
        );
        assert_eq!(repo.read_branch(&main).unwrap(), Some(tip));
        assert!(repo.status(&main, true).unwrap().is_empty());
        assert_eq!(f.project.resume_workspace("cut").unwrap().id, resumed.id);
        assert_eq!(
            fs::read(f.temp.path().join("app-offline/notes/pinned")).unwrap(),
            b"dirty owner content"
        );
    }

    #[test]
    fn interrupted_workspace_reuses_private_members_and_preserves_published_local_edits() {
        for boundary in ["after-member", "after-root"] {
            let f = Fixture::new();
            let into = f.temp.path().join("new-worktrees");
            f.project
                .reserve_workspace("cut", f.snapshot.id, &into)
                .unwrap();
            let out = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "project_writable_workspace::tests::local_writable_workspace_cut_child",
                ])
                .env("RAVEL_WORKSPACE_CUT_PROJECT", &f.project.info().root)
                .env("RAVEL_WORKSPACE_CUT_PHASE", boundary)
                .status()
                .unwrap();
            assert_eq!(out.code(), Some(91), "{boundary}");
            assert!(f.project.workspace(Some("cut")).is_err());
            assert!(
                f.project
                    .create_workspace("cut", &SnapshotSelector::Id(f.snapshot.id))
                    .is_err()
            );
            let found_pool = if boundary == "after-member" {
                assert!(!into.exists());
                let stage = fs::read_dir(f.temp.path())
                    .unwrap()
                    .map(Result::unwrap)
                    .find(|e| {
                        e.file_name()
                            .to_string_lossy()
                            .starts_with(".ravel-workspace-")
                    })
                    .unwrap();
                let name = ["app", "lib"]
                    .into_iter()
                    .find(|name| stage.path().join(name).exists())
                    .unwrap();
                let pool = Repository::open(&stage.path().join(name))
                    .unwrap()
                    .info()
                    .pool_id;
                Some((name, pool))
            } else {
                assert!(into.join(META).join(READY).is_file());
                fs::write(
                    into.join("app/file"),
                    b"user edits after checkout publication",
                )
                .unwrap();
                None
            };
            let result = f.project.resume_workspace("cut").unwrap();
            assert_eq!(result.snapshot, f.snapshot.id.to_string());
            if let Some((name, pool)) = found_pool {
                assert_eq!(
                    Repository::open(&result.components[name])
                        .unwrap()
                        .info()
                        .pool_id,
                    pool
                );
            } else {
                assert_eq!(
                    fs::read(result.components["app"].join("file")).unwrap(),
                    b"user edits after checkout publication"
                );
            }
            let same = f.project.resume_workspace("cut").unwrap();
            assert_eq!(same.id, result.id);
            assert_eq!(same.root, into);
        }
    }

    #[test]
    fn a_competing_workspace_destination_is_not_replaced() {
        let f = Fixture::new();
        let into = f.temp.path().join("occupied");
        f.project
            .reserve_workspace("racing", f.snapshot.id, &into)
            .unwrap();
        let error = f
            .project
            .resume_workspace_with("racing", |phase, _| {
                if phase == "before-root" {
                    fs::create_dir(&into).unwrap();
                    fs::write(into.join("keep"), b"competing owner bytes").unwrap();
                }
            })
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(
            fs::read(into.join("keep")).unwrap(),
            b"competing owner bytes"
        );
        assert!(f.project.workspace(Some("racing")).is_err());
        assert!(f.project.resume_workspace("racing").is_err());
        assert!(!into.join(META).exists());
    }
    #[test]
    fn independent_checkout_commits_prepare_exact_snapshot_without_moving_owner_refs() {
        let f = Fixture::new();
        let writable = f.provision("proposal");
        let main: BranchName = "main".parse().unwrap();
        let base = f.snapshot.id;
        let app = Repository::open(&writable.components["app"]).unwrap();
        let lib = Repository::open(&writable.components["lib"]).unwrap();
        let owner_app = f.app.read_branch(&main).unwrap();
        let owner_lib = f.lib.read_branch(&main).unwrap();
        assert!(
            f.project
                .propose_workspace("proposal", &main, base)
                .is_err()
        );
        assert!(f.project.snapshot_intents(20).unwrap().is_empty());

        let candidate_app = commit(&app, b"committed workspace application");
        let candidate_lib = commit(&lib, b"committed workspace library");
        fs::write(
            app.info().root.join("file"),
            b"dirty checkout edit excluded from proposed pin",
        )
        .unwrap();
        app.stage_files(vec!["file".parse().unwrap()]).unwrap();
        let plan = f
            .project
            .plan_workspace_proposal(
                "proposal",
                &main,
                base,
                base,
                WorkspaceProposalScope::default(),
            )
            .unwrap();
        assert_eq!(plan.workspace, writable.id);
        assert_eq!(plan.carried_components, 2);
        assert_eq!(plan.conflicts, 0);
        assert!(!plan.publication_eligible);
        assert!(
            plan.components
                .iter()
                .all(|row| row.disposition == WorkspaceProposalDisposition::Carry)
        );
        let app_row = plan
            .components
            .iter()
            .find(|row| row.name == "app")
            .unwrap();
        assert_eq!(app_row.checkout_commit, Some(candidate_app.to_string()));
        assert_eq!(app_row.mount, "extension/app");
        assert!(f.project.snapshot_intents(20).unwrap().is_empty());
        assert!(
            f.app
                .inspect_revision(&crate::selector::Revision::Commit(candidate_app))
                .is_err()
        );
        assert!(
            f.lib
                .inspect_revision(&crate::selector::Revision::Commit(candidate_lib))
                .is_err()
        );
        assert_eq!(app.staged_entries().unwrap().len(), 1);
        let intent = f
            .project
            .propose_workspace("proposal", &main, base)
            .unwrap();
        assert_eq!(intent.workspace_origin, Some(writable.id));
        assert_eq!(f.project.snapshot_ref(&main).unwrap(), Some(base));
        assert_eq!(intent.snapshot.parents, vec![base]);
        assert!(
            intent
                .snapshot
                .pins
                .iter()
                .any(|pin| pin.repository == f.app.info().id && pin.commit == candidate_app)
        );
        assert!(
            intent
                .snapshot
                .pins
                .iter()
                .any(|pin| pin.repository == f.lib.info().id && pin.commit == candidate_lib)
        );
        assert_eq!(f.app.read_branch(&main).unwrap(), owner_app);
        assert_eq!(f.lib.read_branch(&main).unwrap(), owner_lib);
        assert_eq!(
            fs::read(f.app.info().root.join("file")).unwrap(),
            b"pinned app"
        );
        assert_eq!(
            fs::read(app.info().root.join("file")).unwrap(),
            b"dirty checkout edit excluded from proposed pin"
        );

        f.project.close_workspace("proposal").unwrap();
        let p = Project::open(&f.project.info().root).unwrap();
        assert_eq!(
            p.snapshot_intent(intent.operation)
                .unwrap()
                .unwrap()
                .workspace_origin,
            Some(writable.id)
        );
        let accepted = p.resume_snapshot(intent.operation).unwrap();
        let view = f.temp.path().join("committed-proposal");
        p.materialize_snapshot(&SnapshotSelector::Id(accepted.id), &view)
            .unwrap();
        assert_eq!(
            fs::read(view.join("extension/app/file")).unwrap(),
            b"committed workspace application"
        );
        assert_eq!(
            fs::read(view.join("dependencies/lib/file")).unwrap(),
            b"committed workspace library"
        );
        assert_eq!(f.app.read_branch(&main).unwrap(), owner_app);
        assert_eq!(f.lib.read_branch(&main).unwrap(), owner_lib);
    }

    #[test]
    fn scoped_proposal_ignores_unselected_writable_checkouts_without_copying_their_commits() {
        let f = Fixture::new();
        let workspace = f.provision("same-checkouts");
        let main: BranchName = "main".parse().unwrap();
        let base = f.snapshot.id;
        let app = Repository::open(&workspace.components["app"]).unwrap();
        let lib = Repository::open(&workspace.components["lib"]).unwrap();
        let owner_lib = f.lib.read_branch(&main).unwrap().unwrap();
        let app_edit = commit(&app, b"application candidate only");
        let lib_edit = commit(
            &lib,
            b"independent library candidate kept out of this proposal",
        );
        fs::write(lib.info().root.join("file"), b"dirty library state").unwrap();
        let offline_lib = f.temp.path().join("offline-independent-lib");
        fs::rename(&workspace.components["lib"], &offline_lib).unwrap();

        let run = |choices: &[&str]| {
            let components: Vec<_> = choices.iter().map(|s| (*s).to_owned()).collect();
            f.project.propose_workspace_scoped(
                "same-checkouts",
                &main,
                base,
                base,
                WorkspaceProposalScope {
                    components: &components,
                    include_dependencies: false,
                },
            )
        };
        assert!(run(&["missing"]).is_err());
        assert!(run(&["app", "app"]).is_err());
        assert!(run(&["lib"]).is_err());
        assert!(f.project.snapshot_intents(50).unwrap().is_empty());
        let plan = f
            .project
            .plan_workspace_proposal(
                "same-checkouts",
                &main,
                base,
                base,
                WorkspaceProposalScope {
                    components: &["app".into()],
                    include_dependencies: false,
                },
            )
            .unwrap();
        let skipped = plan
            .components
            .iter()
            .find(|row| row.name == "lib")
            .unwrap();
        assert_eq!(
            skipped.disposition,
            WorkspaceProposalDisposition::NotSelected
        );
        assert!(skipped.checkout_commit.is_none());
        assert_eq!(plan.carried_components, 1);
        assert!(f.project.snapshot_intents(50).unwrap().is_empty());
        let intent = run(&["app"]).unwrap();
        assert_eq!(intent.workspace_origin, Some(workspace.id));
        assert_eq!(f.project.snapshot_ref(&main).unwrap(), Some(base));
        let pins: BTreeMap<_, _> = intent
            .snapshot
            .pins
            .iter()
            .map(|pin| (pin.repository, pin.commit))
            .collect();
        assert_eq!(pins[&app.info().id], app_edit);
        assert_eq!(pins[&lib.info().id], owner_lib);
        assert!(
            f.lib
                .inspect_revision(&crate::selector::Revision::Commit(lib_edit))
                .is_err()
        );
        assert_eq!(f.lib.read_branch(&main).unwrap(), Some(owner_lib));
        assert_eq!(
            fs::read(offline_lib.join("file")).unwrap(),
            b"dirty library state"
        );
        f.project.resume_snapshot(intent.operation).unwrap();
        let selected = f.temp.path().join("selected-workspace-proposal");
        f.project
            .materialize_snapshot(&SnapshotSelector::Id(intent.snapshot.id), &selected)
            .unwrap();
        assert_eq!(
            fs::read(selected.join("extension/app/file")).unwrap(),
            b"application candidate only"
        );
        assert_eq!(
            fs::read(selected.join("dependencies/lib/file")).unwrap(),
            b"pinned library"
        );
    }

    #[test]
    fn detached_workspace_merge_keeps_both_exact_parents_and_excludes_uncommitted_bytes() {
        let f = Fixture::new();
        let work = f.provision("detached-merge");
        let main: BranchName = "main".parse().unwrap();
        let app = Repository::open(&work.components["app"]).unwrap();
        let checkout = commit(&app, b"local committed content");
        fs::write(app.info().root.join("file"), b"local dirty content").unwrap();
        let owner_root = &f.app.info().root;
        fs::write(owner_root.join("incoming"), b"published content").unwrap();
        f.app
            .stage_files(vec!["incoming".parse().unwrap()])
            .unwrap();
        let author = Identity {
            name: b"Fixture".to_vec(),
            email: b"fixture@example.test".to_vec(),
            seconds: 1984,
            offset_minutes: 0,
        };
        let published = f
            .app
            .commit_staged(&main, author.clone(), b"upstream".to_vec())
            .unwrap();
        let upstream = f
            .project
            .prepare_snapshot(
                &main,
                Some(f.snapshot.id),
                &BTreeMap::from([("app".into(), crate::selector::Revision::Commit(published))]),
            )
            .unwrap();
        f.project.resume_snapshot(upstream.operation).unwrap();
        fs::write(owner_root.join("incoming"), b"owner dirty content").unwrap();

        assert!(
            f.project
                .propose_workspace_from(
                    "detached-merge",
                    &main,
                    upstream.snapshot.id,
                    f.snapshot.id
                )
                .is_err()
        );
        assert!(f.project.snapshot_intents(20).unwrap().is_empty());
        let intent = f
            .project
            .propose_workspace_scoped_with_merge(
                "detached-merge",
                &main,
                upstream.snapshot.id,
                f.snapshot.id,
                WorkspaceProposalScope::default(),
                Some(author),
            )
            .unwrap();
        let target = intent
            .snapshot
            .pins
            .iter()
            .find(|p| p.repository == f.app.info().id)
            .unwrap()
            .commit;
        assert_eq!(
            crate::history::load_commit(&f.app, target).unwrap().parents,
            [published, checkout]
        );
        assert_eq!(
            f.project.snapshot_ref(&main).unwrap(),
            Some(upstream.snapshot.id)
        );
        assert_eq!(f.app.read_branch(&main).unwrap(), Some(published));
        assert_eq!(app.read_branch(&main).unwrap(), Some(checkout));
        assert_eq!(
            fs::read(owner_root.join("incoming")).unwrap(),
            b"owner dirty content"
        );
        assert_eq!(
            fs::read(app.info().root.join("file")).unwrap(),
            b"local dirty content"
        );

        let snapshot = f.project.resume_snapshot(intent.operation).unwrap();
        let out = f.temp.path().join("detached-materialization");
        f.project
            .materialize_snapshot(&SnapshotSelector::Id(snapshot.id), &out)
            .unwrap();
        assert_eq!(
            fs::read(out.join("extension/app/file")).unwrap(),
            b"local committed content"
        );
        assert_eq!(
            fs::read(out.join("extension/app/incoming")).unwrap(),
            b"published content"
        );
        assert_eq!(
            fs::read(out.join("dependencies/lib/file")).unwrap(),
            b"pinned library"
        );
    }

    #[test]
    fn detached_workspace_merge_refuses_conflicts_without_an_intent_or_moving_refs() {
        let f = Fixture::new();
        let work = f.provision("conflicted-merge");
        let main: BranchName = "main".parse().unwrap();
        let checkout = Repository::open(&work.components["app"]).unwrap();
        let candidate = commit(&checkout, b"local competing content");
        let published = commit(&f.app, b"published competing content");
        let upstream = f
            .project
            .prepare_snapshot(
                &main,
                Some(f.snapshot.id),
                &BTreeMap::from([("app".into(), crate::selector::Revision::Commit(published))]),
            )
            .unwrap();
        f.project.resume_snapshot(upstream.operation).unwrap();
        let error = f
            .project
            .propose_workspace_scoped_with_merge(
                "conflicted-merge",
                &main,
                upstream.snapshot.id,
                f.snapshot.id,
                WorkspaceProposalScope::default(),
                Some(
                    crate::history::load_commit(&f.app, published)
                        .unwrap()
                        .author,
                ),
            )
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        assert!(error.to_string().contains("app at extension/app"));
        assert!(error.to_string().contains("first: file"));
        assert!(f.project.snapshot_intents(20).unwrap().is_empty());
        assert_eq!(
            f.project.snapshot_ref(&main).unwrap(),
            Some(upstream.snapshot.id)
        );
        assert_eq!(checkout.read_branch(&main).unwrap(), Some(candidate));
        assert_eq!(f.app.read_branch(&main).unwrap(), Some(published));
        assert_eq!(
            fs::read(checkout.info().root.join("file")).unwrap(),
            b"local competing content"
        );
        assert_eq!(
            fs::read(f.app.info().root.join("file")).unwrap(),
            b"published competing content"
        );
    }

    #[test]
    fn scoped_reconcile_preserves_newer_published_pins_for_omitted_components() {
        let f = Fixture::new();
        let writable = f.provision("before-upstream");
        let main: BranchName = "main".parse().unwrap();
        let app = Repository::open(&writable.components["app"]).unwrap();
        let lib = Repository::open(&writable.components["lib"]).unwrap();
        let app_edit = commit(&app, b"independent application candidate");
        let lib_edit = commit(&lib, b"divergent local library candidate");
        let newer = commit(&f.lib, b"upstream library published separately");
        let advertised = f
            .project
            .prepare_snapshot(
                &main,
                Some(f.snapshot.id),
                &BTreeMap::from([("lib".into(), crate::selector::Revision::Commit(newer))]),
            )
            .unwrap();
        let tip = f.project.resume_snapshot(advertised.operation).unwrap();
        let plan = f
            .project
            .plan_workspace_proposal(
                "before-upstream",
                &main,
                tip.id,
                f.snapshot.id,
                WorkspaceProposalScope::default(),
            )
            .unwrap();
        assert_eq!(plan.carried_components, 1);
        assert_eq!(plan.conflicts, 1);
        let collision = plan
            .components
            .iter()
            .find(|row| row.name == "lib")
            .unwrap();
        assert_eq!(
            collision.disposition,
            WorkspaceProposalDisposition::Conflict
        );
        assert_eq!(collision.checkout_commit, Some(lib_edit.to_string()));
        assert_eq!(collision.published_commit, newer.to_string());
        assert_eq!(f.project.snapshot_ref(&main).unwrap(), Some(tip.id));
        assert!(
            f.app
                .inspect_revision(&crate::selector::Revision::Commit(app_edit))
                .is_err()
        );
        let all = f
            .project
            .propose_workspace_from("before-upstream", &main, tip.id, f.snapshot.id);
        assert!(
            all.unwrap_err()
                .to_string()
                .contains("changed the same component")
        );
        let scoped = f
            .project
            .propose_workspace_scoped(
                "before-upstream",
                &main,
                tip.id,
                f.snapshot.id,
                WorkspaceProposalScope {
                    // Resolve an exact UUID as well as the commonly used name.
                    components: &[f
                        .snapshot
                        .pins
                        .iter()
                        .find(|pin| pin.repository == app.info().id)
                        .unwrap()
                        .component
                        .to_string()],
                    include_dependencies: false,
                },
            )
            .unwrap();
        assert_eq!(scoped.snapshot.parents, vec![tip.id]);
        let pins: BTreeMap<_, _> = scoped
            .snapshot
            .pins
            .iter()
            .map(|pin| (pin.repository, pin.commit))
            .collect();
        assert_eq!(pins[&app.info().id], app_edit);
        assert_eq!(pins[&lib.info().id], newer);
        assert_ne!(pins[&lib.info().id], lib_edit);
        assert_eq!(f.project.snapshot_ref(&main).unwrap(), Some(tip.id));
        assert_eq!(lib.read_branch(&main).unwrap(), Some(lib_edit));
    }

    #[test]
    fn changing_project_composition_refuses_workspace_proposal_without_advancing_authority() {
        let f = Fixture::new();
        let writable = f.provision("retained");
        let app = Repository::open(&writable.components["app"]).unwrap();
        commit(&app, b"ready workspace app");
        f.project.remove_component("lib").unwrap();
        let main: BranchName = "main".parse().unwrap();
        let error = f
            .project
            .propose_workspace("retained", &main, f.snapshot.id)
            .unwrap_err();
        assert!(error.to_string().contains("composition"));
        assert_eq!(f.project.snapshot_ref(&main).unwrap(), Some(f.snapshot.id));
        assert!(f.project.snapshot_intents(20).unwrap().is_empty());
    }
    #[test]
    fn partial_writable_workspace_keeps_omitted_pins_and_never_opens_omitted_sources() {
        let f = Fixture::new();
        let branch = "main".parse().unwrap();
        let omitted = f
            .snapshot
            .pins
            .iter()
            .find(|p| p.repository == f.lib.info().id)
            .unwrap()
            .commit;
        let offline = f.temp.path().join("offline-library");
        fs::rename(&f.lib.info().root, &offline).unwrap();
        let into = f.temp.path().join("selective-checkout");
        let source = SnapshotSelector::Id(f.snapshot.id);
        let picked = f
            .project
            .provision_components("selected", &source, &into, &["app".into()], false)
            .unwrap();
        assert_eq!(
            picked
                .components
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["app"]
        );
        assert!(!into.join("lib").exists());
        let view = f.project.workspace(Some("selected")).unwrap();
        let rows = f.project.workspace_view_status(&view).unwrap();
        let lib = rows.iter().find(|c| c.name == "lib").unwrap();
        assert!(lib.pinned_only && lib.issue.is_none() && lib.checkout.is_none());
        assert_eq!(lib.pinned, omitted.to_string());
        assert!(
            f.project
                .provision_components("selected", &source, &into, &["lib".into()], false)
                .is_err()
        );
        fs::rename(offline, &f.lib.info().root).unwrap();

        let app = Repository::open(&picked.components["app"]).unwrap();
        let tip = commit(&app, b"independent candidate");
        let another = commit(&f.lib, b"new omitted library ref");
        assert_ne!(another, omitted);
        let intent = f
            .project
            .propose_workspace("selected", &branch, f.snapshot.id)
            .unwrap();
        assert_eq!(intent.workspace_origin, Some(picked.id));
        assert!(
            intent
                .snapshot
                .pins
                .iter()
                .any(|p| p.repository == f.app.info().id && p.commit == tip)
        );
        assert!(
            intent
                .snapshot
                .pins
                .iter()
                .any(|p| p.repository == f.lib.info().id && p.commit == omitted)
        );
        assert_eq!(
            f.project.snapshot_ref(&branch).unwrap(),
            Some(f.snapshot.id)
        );
        f.project.close_workspace("selected").unwrap();
        assert!(
            workspace_selection(&f.project.connection().unwrap(), picked.id)
                .unwrap()
                .is_none()
        );
        assert!(into.join("app/file").is_file());
    }

    #[test]
    fn interrupted_partial_workspace_cannot_widen_the_registered_checkout() {
        for phase in ["after-member", "after-root"] {
            let f = Fixture::new();
            let selection = BTreeSet::from([f
                .snapshot
                .pins
                .iter()
                .find(|p| p.repository == f.app.info().id)
                .unwrap()
                .component]);
            let into = f.temp.path().join("sparse-cut");
            f.project
                .reserve_workspace_selected("cut", f.snapshot.id, &into, Some(selection))
                .unwrap();
            let status = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "project_writable_workspace::tests::local_writable_workspace_cut_child",
                ])
                .env("RAVEL_WORKSPACE_CUT_PROJECT", &f.project.info().root)
                .env("RAVEL_WORKSPACE_CUT_PHASE", phase)
                .status()
                .unwrap();
            assert_eq!(status.code(), Some(91), "{phase}");
            assert!(f.project.workspace(Some("cut")).is_err());
            if phase == "after-root" {
                fs::write(into.join("app/file"), b"saved work after final move").unwrap();
            }
            let restored = f.project.resume_workspace("cut").unwrap();
            assert_eq!(restored.components.len(), 1);
            assert!(restored.components.contains_key("app"));
            assert!(!into.join("lib").exists());
            assert_eq!(f.project.resume_workspace("cut").unwrap().id, restored.id);
            if phase == "after-root" {
                assert_eq!(
                    fs::read(into.join("app/file")).unwrap(),
                    b"saved work after final move"
                );
            }
        }
    }

    #[test]
    fn a_late_empty_directory_is_never_replaced_by_the_workspace() {
        let f = Fixture::new();
        let into = f.temp.path().join("late competing Ω");
        f.project
            .reserve_workspace("late", f.snapshot.id, &into)
            .unwrap();
        let mut late_created = false;
        let raced = f.project.resume_workspace_with("late", |phase, _| {
            if phase == "before-root" {
                fs::create_dir(&into).unwrap();
                late_created = true;
            }
        });
        assert!(late_created);
        assert!(raced.is_err());
        assert_eq!(fs::read_dir(&into).unwrap().count(), 0);
        assert!(f.project.workspace(Some("late")).is_err());
        fs::remove_dir(&into).unwrap();
        let recovered = f.project.resume_workspace("late").unwrap();
        assert_eq!(recovered.root, into);
        assert_eq!(
            fs::read(recovered.components["app"].join("file")).unwrap(),
            b"pinned app"
        );
    }
}
