//! A named Project workspace coordinates independently managed component
//! working copies. Selecting a view never switches a repository branch.
use crate::{
    materialize::VerifiedExport,
    object::ObjectId,
    path::{PathScope, RepoPath},
    project::{Project, bindings},
    project_manifest::Component,
    repository::{Repository, sql_error},
    snapshot_identity::Snapshot,
    snapshots::{SnapshotSelector, bound_repository},
    status::PathStatus,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
};
use uuid::Uuid;

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub use crate::project_writable_workspace::{
    WorkspaceProposalComponent, WorkspaceProposalDisposition, WorkspaceProposalPlan,
    WorkspaceProposalScope, WritableWorkspace,
};
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod lfs;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub use lfs::ProjectLfsExport;

#[derive(Debug)]
pub struct WorkspaceView {
    pub id: Uuid,
    pub name: String,
    pub snapshot: ObjectId,
    pub active: bool,
}
#[derive(Debug)]
pub struct WorkspacePage {
    pub workspaces: Vec<WorkspaceView>,
    pub next_after: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct WorkspaceComponent {
    pub name: String,
    pub mount: String,
    pub pinned: String,
    pub head: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head_relation: Option<crate::graph::HeadRelation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ancestry_issue: Option<String>,
    pub paths: Vec<PathStatus>,
    pub issue: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checkout: Option<std::path::PathBuf>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub pinned_only: bool,
}
#[derive(Debug, Serialize)]
pub struct ScopedWorkspaceStatus {
    pub selected_prefixes: usize,
    pub components: Vec<WorkspaceComponent>,
}

#[derive(Debug, Serialize)]
pub struct ProjectMaterialization {
    pub snapshot: String,
    pub content: String,
    pub components: usize,
    pub files: usize,
}
#[derive(Debug, Serialize)]
pub struct SparseProjectMaterialization {
    pub snapshot: String,
    pub source_content: String,
    pub components: Vec<MaterializedComponent>,
    pub files: usize,
}
#[derive(Debug, Serialize)]
pub struct MaterializedComponent {
    pub id: Uuid,
    pub name: String,
    pub mount: String,
    pub commit: String,
}
pub(crate) fn select_components(
    manifest: &crate::project_manifest::Manifest,
    picks: &[String],
    dependencies: bool,
) -> io::Result<BTreeSet<Uuid>> {
    if picks.is_empty() || picks.len() > 1024 {
        return Err(invalid("selection needs 1–1024 component selectors"));
    }
    let by_id: BTreeMap<_, _> = manifest.components.iter().map(|c| (c.id, c)).collect();
    let by_name: BTreeMap<_, _> = manifest
        .components
        .iter()
        .map(|c| (c.name.as_str(), c))
        .collect();
    let mut selected = BTreeSet::new();
    for pick in picks {
        let named = by_name.get(pick.as_str()).copied();
        let identified = pick
            .parse::<Uuid>()
            .ok()
            .and_then(|id| by_id.get(&id).copied());
        if named
            .zip(identified)
            .is_some_and(|(name, id)| name.id != id.id)
        {
            return Err(invalid(
                "component selector ambiguously matches a name and an ID",
            ));
        }
        let component = named
            .or(identified)
            .ok_or_else(|| missing("selected component is not in the pinned manifest"))?;
        if !selected.insert(component.id) {
            return Err(invalid("selection repeats the same component"));
        }
    }
    if dependencies {
        let mut pending: Vec<_> = selected.iter().copied().collect();
        while let Some(id) = pending.pop() {
            let component = by_id
                .get(&id)
                .ok_or_else(|| missing("pinned component dependency is missing"))?;
            for dependency in &component.requires {
                if selected.insert(*dependency) {
                    pending.push(*dependency);
                }
            }
        }
    }
    Ok(selected)
}

impl Project {
    pub fn create_workspace(
        &self,
        name: &str,
        source: &SnapshotSelector,
    ) -> io::Result<WorkspaceView> {
        if !crate::project_manifest::valid_name(name) {
            return Err(invalid("invalid Project workspace name"));
        }
        let snapshot = self.resolve_snapshot(source)?;
        let mut c = self.connection()?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        ensure_schema(&tx)?;
        if crate::project_writable_workspace::pending_name(&tx, name)? {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "workspace name is reserved for a writable checkout",
            ));
        }
        let id = Uuid::new_v4();
        if tx
            .execute(
                "INSERT INTO project_workspaces VALUES(?1,?2,?3) ON CONFLICT DO NOTHING",
                params![id.to_string(), name, &snapshot.id.0[..]],
            )
            .map_err(sql_error)?
            != 1
        {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Project workspace already exists",
            ));
        }
        tx.commit().map_err(sql_error)?;
        Ok(WorkspaceView {
            id,
            name: name.into(),
            snapshot: snapshot.id,
            active: false,
        })
    }
    pub fn workspace(&self, name: Option<&str>) -> io::Result<WorkspaceView> {
        read_view(&self.connection()?, name)
    }
    pub fn workspaces(&self) -> io::Result<Vec<WorkspaceView>> {
        let page = self.workspace_page(None, 1000)?;
        if page.next_after.is_some() {
            return Err(invalid(
                "Project workspace listing exceeds its limit; use --limit and --after",
            ));
        }
        Ok(page.workspaces)
    }

    /// Seek strictly after a name in the catalog's case-insensitive order.
    /// Each page is coherent; separate calls do not freeze a mutable catalog.
    pub fn workspace_page(&self, after: Option<&str>, limit: u16) -> io::Result<WorkspacePage> {
        if !(1..=1000).contains(&limit) {
            return Err(invalid("Project workspace page limit must be 1–1000"));
        }
        if after.is_some_and(|name| !crate::project_manifest::valid_name(name)) {
            return Err(invalid("invalid Project workspace cursor"));
        }
        let mut c = self.connection()?;
        let tx = c.transaction().map_err(sql_error)?;
        if version(&tx)? < 4 {
            return Ok(WorkspacePage {
                workspaces: Vec::new(),
                next_after: None,
            });
        }
        let sql = if after.is_some() {
            "SELECT w.id,w.name,w.snapshot,
                     EXISTS(SELECT 1 FROM active_project_workspace a WHERE a.id=w.id)
                 FROM project_workspaces w WHERE w.name > ?2
                 ORDER BY w.name LIMIT ?1"
        } else {
            "SELECT w.id,w.name,w.snapshot,
                     EXISTS(SELECT 1 FROM active_project_workspace a WHERE a.id=w.id)
                 FROM project_workspaces w ORDER BY w.name LIMIT ?1"
        };
        let mut q = tx.prepare(sql).map_err(sql_error)?;
        let count = i64::from(limit) + 1;
        let rows = match after {
            Some(name) => q.query(params![count, name]),
            None => q.query([count]),
        }
        .map_err(sql_error)?;
        let (mut rows, mut workspaces) = (rows, Vec::new());
        let mut next_after = None;
        while let Some(row) = rows.next().map_err(sql_error)? {
            if workspaces.len() == usize::from(limit) {
                next_after = workspaces
                    .last()
                    .map(|view: &WorkspaceView| view.name.clone());
                break;
            }
            workspaces.push(decode_view(view_row(row).map_err(sql_error)?)?);
        }
        Ok(WorkspacePage {
            workspaces,
            next_after,
        })
    }
    pub fn select_workspace(&self, name: &str) -> io::Result<WorkspaceView> {
        let mut c = self.connection()?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let mut view = read_view(&tx, Some(name))?;
        tx.execute("INSERT INTO active_project_workspace VALUES(1,?1) ON CONFLICT(singleton) DO UPDATE SET id=excluded.id",
            [view.id.to_string()]).map_err(sql_error)?;
        tx.commit().map_err(sql_error)?;
        view.active = true;
        Ok(view)
    }
    pub fn repin_workspace(
        &self,
        name: &str,
        expected: ObjectId,
        source: &SnapshotSelector,
    ) -> io::Result<WorkspaceView> {
        let snapshot = self.resolve_snapshot(source)?;
        let mut c = self.connection()?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let mut view = read_view(&tx, Some(name))?;
        if crate::project_writable_workspace::registered_root(&tx, view.id)?.is_some() {
            return Err(invalid(
                "an independent writable workspace cannot be repinned in place",
            ));
        }
        if tx
            .execute(
                "UPDATE project_workspaces SET snapshot=?1 WHERE id=?2 AND snapshot=?3",
                params![&snapshot.id.0[..], view.id.to_string(), &expected.0[..]],
            )
            .map_err(sql_error)?
            != 1
        {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "workspace Snapshot selection changed",
            ));
        }
        tx.commit().map_err(sql_error)?;
        view.snapshot = snapshot.id;
        Ok(view)
    }
    pub fn close_workspace(&self, name: &str) -> io::Result<()> {
        let mut c = self.connection()?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let view = read_view(&tx, Some(name))?;
        if crate::project_writable_workspace::move_pending(&tx, view.id)? {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "finish or cancel the writable workspace move before closing",
            ));
        }
        tx.execute(
            "DELETE FROM active_project_workspace WHERE id=?1",
            [view.id.to_string()],
        )
        .map_err(sql_error)?;
        tx.execute(
            "DELETE FROM project_workspaces WHERE id=?1",
            [view.id.to_string()],
        )
        .map_err(sql_error)?;
        tx.commit().map_err(sql_error)
    }
    pub fn workspace_view_status(
        &self,
        view: &WorkspaceView,
    ) -> io::Result<Vec<WorkspaceComponent>> {
        self.workspace_view_status_at(view, None)
    }

    /// Observe only the working and staged state under these literal mounted paths.
    pub fn workspace_view_status_under(
        &self,
        view: &WorkspaceView,
        paths: &[RepoPath],
    ) -> io::Result<ScopedWorkspaceStatus> {
        let scope = PathScope::new(paths, "workspace status needs 1–32 literal selected paths")?;
        self.scoped_workspace_status(view, &scope)
    }

    /// Bound and normalize a bulk list before opening any selected owner.
    pub fn workspace_view_status_manifest(
        &self,
        view: &WorkspaceView,
        input: impl io::BufRead,
        path_byte_budget: u64,
    ) -> io::Result<ScopedWorkspaceStatus> {
        let scope = PathScope::from_manifest(input, path_byte_budget)?;
        self.scoped_workspace_status(view, &scope)
    }

    fn scoped_workspace_status(
        &self,
        view: &WorkspaceView,
        scope: &PathScope,
    ) -> io::Result<ScopedWorkspaceStatus> {
        Ok(ScopedWorkspaceStatus {
            selected_prefixes: scope.roots().len(),
            components: self.workspace_view_status_at(view, Some(scope))?,
        })
    }

    fn workspace_view_status_at(
        &self,
        view: &WorkspaceView,
        scope: Option<&PathScope>,
    ) -> io::Result<Vec<WorkspaceComponent>> {
        let snapshot = self.resolve_snapshot(&SnapshotSelector::Id(view.snapshot))?;
        let root =
            crate::project_writable_workspace::registered_root(&self.connection()?, view.id)?;
        let physical = root
            .map(|root| {
                crate::project_writable_workspace::WritableBindings::open(
                    self, view, &snapshot, root,
                )
            })
            .transpose()?;
        self.workspace_status_with(&snapshot, physical.as_ref(), scope)
    }

    pub fn workspace_status(&self, snapshot: &Snapshot) -> io::Result<Vec<WorkspaceComponent>> {
        self.workspace_status_with(snapshot, None, None)
    }

    fn workspace_status_with(
        &self,
        snapshot: &Snapshot,
        physical: Option<&crate::project_writable_workspace::WritableBindings>,
        scope: Option<&PathScope>,
    ) -> io::Result<Vec<WorkspaceComponent>> {
        let manifest = self.snapshot_manifest(snapshot.manifest)?.manifest;
        let local = bindings(&self.connection()?)?;
        let mut result = Vec::new();
        for pin in &snapshot.pins {
            let c = manifest
                .components
                .iter()
                .find(|c| c.id == pin.component)
                .ok_or_else(|| invalid("missing Snapshot component"))?;
            let relative = if let Some(scope) = scope.filter(|s| !s.contains(&c.mount)) {
                let prefix = format!("{}/", c.mount);
                let selected = scope
                    .descendants(&c.mount)
                    .map(|path| {
                        path.as_str()
                            .strip_prefix(&prefix)
                            .ok_or_else(|| invalid("mounted status path lost its exact owner"))?
                            .parse::<RepoPath>()
                            .map_err(io::Error::other)
                    })
                    .collect::<io::Result<Vec<_>>>()?;
                if selected.is_empty() {
                    continue;
                }
                Some(PathScope::normalize(selected))
            } else {
                None
            };
            let mut row = WorkspaceComponent {
                name: c.name.clone(),
                mount: c.mount.clone(),
                pinned: pin.commit.to_string(),
                head: None,
                head_relation: None,
                ancestry_issue: None,
                paths: Vec::new(),
                issue: None,
                checkout: None,
                pinned_only: physical.is_some_and(|view| !view.contains(&c.name)),
            };
            if row.pinned_only {
                result.push(row);
                continue;
            }
            let state = (|| {
                let repo = if let Some(physical) = physical {
                    let repo = physical.repository(&c.name, pin.repository)?;
                    row.checkout = Some(repo.info().root.clone());
                    repo
                } else {
                    bound_repository(&local, pin.component, pin.repository)?
                };
                let (head, paths) = repo.observe_workspace_scope(true, relative.as_ref())?;
                row.head = head.map(|id| id.to_string());
                row.paths = paths;
                match repo.head_relation(pin.commit, head) {
                    Ok(relation) => row.head_relation = Some(relation),
                    Err(error) => row.ancestry_issue = Some(error.to_string()),
                }
                Ok::<_, io::Error>(())
            })();
            if let Err(e) = state {
                row.issue = Some(e.to_string());
            }
            result.push(row);
        }
        result.sort_by(|a, b| a.mount.cmp(&b.mount));
        Ok(result)
    }
    pub fn materialize_snapshot(
        &self,
        source: &SnapshotSelector,
        into: &Path,
    ) -> io::Result<ProjectMaterialization> {
        let snapshot = self.resolve_snapshot(source)?;
        self.materialize_exact(&snapshot, into)
    }
    /// Export an explicit subset of one published source, never a live checkout.
    pub fn materialize_components(
        &self,
        source: &SnapshotSelector,
        picks: &[String],
        dependencies: bool,
        into: &Path,
    ) -> io::Result<SparseProjectMaterialization> {
        let snapshot = self.resolve_snapshot(source)?;
        let manifest = self.snapshot_manifest(snapshot.manifest)?.manifest;
        let selected = select_components(&manifest, picks, dependencies)?;
        let by_id: BTreeMap<_, _> = manifest.components.iter().map(|c| (c.id, c)).collect();
        let mut included = Vec::with_capacity(selected.len());
        for pin in &snapshot.pins {
            if selected.contains(&pin.component) {
                let component = by_id
                    .get(&pin.component)
                    .ok_or_else(|| missing("pinned component is missing from manifest"))?;
                included.push(MaterializedComponent {
                    id: pin.component,
                    name: component.name.clone(),
                    mount: component.mount.clone(),
                    commit: pin.commit.to_string(),
                });
            }
        }
        if included.len() != selected.len() {
            return Err(invalid("sparse export selection has an unpinned component"));
        }
        included.sort_unstable_by(|a, b| a.mount.cmp(&b.mount));
        let actual = self.materialize_with(&snapshot, into, Some(&selected))?;
        Ok(SparseProjectMaterialization {
            snapshot: actual.snapshot,
            source_content: actual.content,
            components: included,
            files: actual.files,
        })
    }

    /// Export exact paths from an immutable Project Snapshot, without opening
    /// unrelated component owners or consulting the current worktrees.
    pub fn materialize_paths(
        &self,
        source: &SnapshotSelector,
        paths: &[crate::path::RepoPath],
        into: &Path,
    ) -> io::Result<crate::project_exchange::WorkspaceExport> {
        self.materialize_paths_with_policy(source, paths, into, false, false)
    }

    /// Preserve checked local links whose targets are in the same owner's selection.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    pub fn materialize_paths_with_safe_links(
        &self,
        source: &SnapshotSelector,
        paths: &[crate::path::RepoPath],
        into: &Path,
    ) -> io::Result<crate::project_exchange::WorkspaceExport> {
        self.materialize_paths_with_policy(source, paths, into, false, true)
    }

    /// Export an exact bulk list of mounted paths, without using argv
    /// size or opening an owner outside the manifest's selected mounts.
    pub fn materialize_path_manifest(
        &self,
        source: &SnapshotSelector,
        manifest: &Path,
        path_byte_budget: u64,
        into: &Path,
    ) -> io::Result<crate::project_exchange::WorkspaceExport> {
        let paths =
            crate::project_exchange::read_workspace_path_manifest(manifest, path_byte_budget)?;
        self.materialize_paths_with_policy(source, &paths, into, true, false)
    }

    /// Preserve checked links in a bounded mounted-path manifest.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    pub fn materialize_path_manifest_with_safe_links(
        &self,
        source: &SnapshotSelector,
        manifest: &Path,
        path_byte_budget: u64,
        into: &Path,
    ) -> io::Result<crate::project_exchange::WorkspaceExport> {
        let paths =
            crate::project_exchange::read_workspace_path_manifest(manifest, path_byte_budget)?;
        self.materialize_paths_with_policy(source, &paths, into, true, true)
    }

    fn materialize_paths_with_policy(
        &self,
        source: &SnapshotSelector,
        paths: &[crate::path::RepoPath],
        into: &Path,
        path_manifest: bool,
        safe_links: bool,
    ) -> io::Result<crate::project_exchange::WorkspaceExport> {
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        let _ = safe_links;
        use crate::project_exchange::{
            export_banked_component_profile, export_banked_workspace,
            select_local_workspace_manifest, select_local_workspace_paths,
        };

        let destination_parent = into
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .canonicalize()?;
        if destination_parent.starts_with(self.info().root.join(crate::project::METADATA)) {
            return Err(invalid(
                "workspace export cannot write into Project metadata",
            ));
        }
        let snapshot = self.resolve_snapshot(source)?;
        let manifest = self.snapshot_manifest(snapshot.manifest)?;
        let selected = if path_manifest {
            select_local_workspace_manifest(&snapshot, &manifest, paths)?
        } else {
            select_local_workspace_paths(&snapshot, &manifest, paths)?
        };
        let local = bindings(&self.connection()?)?;
        let owners = selected
            .owners()
            .map(|(id, repository)| {
                let repo = bound_repository(&local, id, repository)?;
                if destination_parent.starts_with(repo.info().root.join(".ravel"))
                    || destination_parent.starts_with(repo.pool().root())
                {
                    return Err(invalid(
                        "workspace export cannot write into selected owner metadata",
                    ));
                }
                Ok((id, repo))
            })
            .collect::<io::Result<BTreeMap<_, _>>>()?;
        export_banked_workspace(selected, into, |component, paths, stage| {
            let (id, _) = component.owner_identity();
            let repo = owners
                .get(&id)
                .ok_or_else(|| invalid("workspace export lost a verified owner"))?;
            #[cfg(any(target_os = "linux", target_os = "macos", windows))]
            if safe_links {
                let (commit, tree) = component.exact_pin();
                let verified =
                    repo.materialize_pinned_links(commit, tree, paths, path_manifest, stage)?;
                let mut receipt = component.path_receipt(verified.tree);
                receipt.checked_links = Some(verified.links);
                return Ok(receipt);
            }
            export_banked_component_profile(
                component,
                paths,
                stage,
                false,
                path_manifest,
                |id, kind| repo.pool().get_metadata(id, kind),
                |id, out| repo.pool().copy_blob(id, out),
            )
        })
    }

    pub fn materialize_proposal(
        &self,
        operation: Uuid,
        into: &Path,
    ) -> io::Result<ProjectMaterialization> {
        let intent = self
            .snapshot_intent(operation)?
            .ok_or_else(|| missing("Snapshot proposal does not exist"))?;
        if intent.phase != crate::snapshots::SnapshotPhase::Prepared {
            return Err(invalid("Snapshot proposal is not prepared"));
        }
        self.materialize_exact(&intent.snapshot, into)
    }
    /// The caller may supply a verified detached composition, not a ref
    /// publication. Verify each pin again before staging the plain output.
    pub(crate) fn materialize_exact(
        &self,
        snapshot: &Snapshot,
        into: &Path,
    ) -> io::Result<ProjectMaterialization> {
        self.materialize_with(snapshot, into, None)
    }

    fn materialize_with(
        &self,
        snapshot: &Snapshot,
        into: &Path,
        chosen: Option<&BTreeSet<Uuid>>,
    ) -> io::Result<ProjectMaterialization> {
        self.materialize_with_hooks(snapshot, into, chosen, || {}, || {})
    }

    fn materialize_with_hooks(
        &self,
        snapshot: &Snapshot,
        into: &Path,
        chosen: Option<&BTreeSet<Uuid>>,
        before_copy: impl FnOnce(),
        before_publish: impl FnOnce(),
    ) -> io::Result<ProjectMaterialization> {
        let manifest = self.snapshot_manifest(snapshot.manifest)?.manifest;
        let local = bindings(&self.connection()?)?;
        let mut ready: Vec<(Component, Repository, VerifiedExport)> = Vec::new();
        for pin in &snapshot.pins {
            if chosen.is_some_and(|components| !components.contains(&pin.component)) {
                continue;
            }
            let component = manifest
                .components
                .iter()
                .find(|c| c.id == pin.component)
                .ok_or_else(|| invalid("missing Snapshot component"))?;
            let repo = bound_repository(&local, pin.component, pin.repository)?;
            let verified = repo.verify_export_pin(pin.commit, pin.tree)?;
            ready.push((component.clone(), repo, verified));
        }
        let components = ready.len();
        let files = crate::bundle::restore_new(
            into,
            |stage| {
                // On supported hosts the outer stage is private and
                // already guarded by the final no-replace rename.
                #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
                crate::io::publish_new(
                    &stage.join(".ravel-project"),
                    b"Ravel Project materialization in progress.\n",
                )?;
                before_copy();
                let root = cap_std::fs::Dir::open_ambient_dir(stage, cap_std::ambient_authority())?;
                let mut files = 0usize;
                for (component, repo, verified) in ready {
                    let mount = stage.join(&component.mount);
                    if let Some((prefix, _)) = component.mount.rsplit_once('/') {
                        let mut parent = root.try_clone()?;
                        for part in prefix.split('/') {
                            match parent.create_dir(part) {
                                Ok(()) => {
                                    // Persist each newly created mount-parent edge.
                                    #[cfg(unix)]
                                    parent.open(".")?.into_std().sync_all()?;
                                }
                                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
                                Err(e) => return Err(e),
                            }
                            parent = crate::restore::open_directory(parent, part)?;
                        }
                    }
                    files += repo.materialize_verified(&verified, &mount)?.files;
                    crate::bundle::restore_cut("local-project-after-component");
                }
                #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
                root.remove_file(".ravel-project")?;
                #[cfg(unix)]
                root.open(".")?.into_std().sync_all()?;
                Ok(files)
            },
            before_publish,
        )?;
        Ok(ProjectMaterialization {
            snapshot: snapshot.id.to_string(),
            content: snapshot.content.to_string(),
            components,
            files,
        })
    }
}
pub(crate) fn read_view(c: &Connection, name: Option<&str>) -> io::Result<WorkspaceView> {
    if version(c)? < 4 {
        return Err(missing("Project workspace does not exist"));
    }
    let (sql,args):(&str,Vec<&str>)=match name{
        Some(name)=>("SELECT w.id,w.name,w.snapshot,EXISTS(SELECT 1 FROM active_project_workspace a WHERE a.id=w.id)
            FROM project_workspaces w WHERE name=?1",vec![name]),
        None=>("SELECT w.id,w.name,w.snapshot,1 FROM project_workspaces w JOIN active_project_workspace a ON a.id=w.id",vec![]),
    };
    let row = c
        .query_row(sql, rusqlite::params_from_iter(args), view_row)
        .optional()
        .map_err(sql_error)?
        .ok_or_else(|| missing("Project workspace does not exist or none is selected"))?;
    decode_view(row)
}

type ViewRow = (String, String, Vec<u8>, bool);

fn view_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ViewRow> {
    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
}

fn decode_view((id, name, snapshot, active): ViewRow) -> io::Result<WorkspaceView> {
    Ok(WorkspaceView {
        id: id.parse().map_err(io::Error::other)?,
        name,
        snapshot: ObjectId(
            snapshot
                .try_into()
                .map_err(|_| invalid("invalid workspace Snapshot"))?,
        ),
        active,
    })
}
pub(crate) fn ensure_schema(c: &Connection) -> io::Result<()> {
    if version(c)? < 4 {
        // Do not skip version three: linked Change Sets rely on that schema.
        crate::change_sets::create_schema(c)?;
        c.execute_batch("CREATE TABLE project_workspaces(id TEXT PRIMARY KEY,name TEXT NOT NULL COLLATE NOCASE UNIQUE,
            snapshot BLOB NOT NULL REFERENCES snapshots(id)) WITHOUT ROWID, STRICT;
            CREATE TABLE active_project_workspace(singleton INTEGER PRIMARY KEY CHECK(singleton=1),id TEXT NOT NULL REFERENCES project_workspaces(id)) STRICT;
            PRAGMA user_version=4;").map_err(sql_error)?;
    }
    Ok(())
}
fn version(c: &Connection) -> io::Result<u32> {
    c.query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(sql_error)
}
fn invalid(s: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, s)
}
fn missing(s: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, s)
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos", windows)))]
mod materialization_tests {
    use super::*;
    use crate::{format::Identity, object::blob_id};
    use std::fs;

    fn project(root: &Path) -> (Project, Snapshot, std::path::PathBuf) {
        let owner = root.join("project");
        fs::create_dir(&owner).unwrap();
        let project = Project::initialize(&owner, "atomic-view").unwrap();
        let mut lib_record = None;
        for (name, mount, bytes) in [
            ("app", "modules/product/app", b"exact app".as_slice()),
            ("lib", "modules/shared/lib", b"exact lib".as_slice()),
        ] {
            let source = root.join(name);
            fs::create_dir(&source).unwrap();
            let repo = Repository::initialize(&source).unwrap();
            fs::write(source.join("f"), bytes).unwrap();
            repo.stage_files(vec!["f".parse().unwrap()]).unwrap();
            repo.commit_staged(
                &"main".parse().unwrap(),
                Identity {
                    name: b"Test".to_vec(),
                    email: b"test@example.test".to_vec(),
                    seconds: 1,
                    offset_minutes: 0,
                },
                bytes.to_vec(),
            )
            .unwrap();
            project
                .add_component(
                    &repo,
                    crate::project::ComponentSpec {
                        name: name.into(),
                        mount: mount.into(),
                        role: "source".into(),
                        requires: if name == "lib" {
                            vec!["app".into()]
                        } else {
                            vec![]
                        },
                    },
                )
                .unwrap();
            if name == "lib" {
                let id = blob_id(bytes).to_string();
                lib_record = Some(
                    source
                        .join(".ravel/pool/objects")
                        .join(&id[..2])
                        .join(&id[2..]),
                );
            }
            // Materialization must ignore later changes in the current worktree.
            fs::write(source.join("f"), b"dirty").unwrap();
        }
        let pending = project
            .prepare_snapshot(&"main".parse().unwrap(), None, &BTreeMap::new())
            .unwrap();
        let snapshot = project.resume_snapshot(pending.operation).unwrap();
        (project, snapshot, lib_record.unwrap())
    }

    #[test]
    fn local_project_materialization_cleans_failure_and_never_overwrites_late_occupant() {
        let temp = tempfile::tempdir().unwrap();
        let (project, snapshot, lib_record) = project(temp.path());
        let expected = fs::read(&lib_record).unwrap();
        let mut corrupt = expected.clone();
        *corrupt.last_mut().unwrap() ^= 1;
        let dest = temp.path().join("result");
        assert!(
            project
                .materialize_with_hooks(
                    &snapshot,
                    &dest,
                    None,
                    || fs::write(&lib_record, &corrupt).unwrap(),
                    || panic!("corrupt staging reached publication"),
                )
                .is_err()
        );
        assert!(!dest.exists());
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 3);
        fs::write(lib_record, expected).unwrap();

        let error = project
            .materialize_with_hooks(
                &snapshot,
                &dest,
                None,
                || {},
                || fs::create_dir(&dest).unwrap(),
            )
            .unwrap_err();
        #[cfg(unix)]
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        #[cfg(windows)]
        let _ = error;
        assert_eq!(fs::read_dir(&dest).unwrap().count(), 0);
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 4);
        fs::remove_dir(&dest).unwrap();

        let selected = project
            .materialize_components(
                &SnapshotSelector::Id(snapshot.id),
                &["lib".into()],
                true,
                &dest,
            )
            .unwrap();
        assert_eq!(selected.files, 2);
        assert_eq!(selected.snapshot, snapshot.id.to_string());
        assert_eq!(
            fs::read(dest.join("modules/product/app/f")).unwrap(),
            b"exact app"
        );
        assert_eq!(
            fs::read(dest.join("modules/shared/lib/f")).unwrap(),
            b"exact lib"
        );
        assert!(!dest.join(".ravel-project").exists());
    }

    #[test]
    fn local_project_materialization_process_cut_child() {
        let Some(root) = std::env::var_os("RAVEL_TEST_LOCAL_PROJECT_MATERIALIZE") else {
            return;
        };
        let root = Path::new(&root);
        Project::open(&root.join("project"))
            .unwrap()
            .materialize_snapshot(&"main".parse().unwrap(), &root.join("result"))
            .unwrap();
    }

    #[test]
    fn local_project_materialization_preserves_published_view_after_real_cuts() {
        for point in ["local-project-after-component", "before-directory"] {
            let temp = tempfile::tempdir().unwrap();
            let (project, snapshot, _) = project(temp.path());
            let dest = temp.path().join("result");
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "project_workspace::materialization_tests::local_project_materialization_process_cut_child",
                ])
                .env("RAVEL_TEST_LOCAL_PROJECT_MATERIALIZE", temp.path())
                .env("RAVEL_TEST_BUNDLE_CUT", point)
                .output()
                .unwrap();
            assert_eq!(output.status.code(), Some(81), "{:?}", output);
            assert!(!dest.exists());
            let result = project
                .materialize_snapshot(&SnapshotSelector::Id(snapshot.id), &dest)
                .unwrap();
            assert_eq!(result.files, 2);
            assert_eq!(
                fs::read(dest.join("modules/product/app/f")).unwrap(),
                b"exact app"
            );
            assert_eq!(
                fs::read(dest.join("modules/shared/lib/f")).unwrap(),
                b"exact lib"
            );
        }
    }
}
