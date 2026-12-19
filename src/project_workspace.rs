//! A named Project workspace coordinates independently managed component
//! working copies. Selecting a view never switches a repository branch.
use crate::{
    materialize::VerifiedExport,
    object::ObjectId,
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
    fs, io,
    path::Path,
};
use uuid::Uuid;

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub use crate::project_writable_workspace::WritableWorkspace;

#[derive(Debug)]
pub struct WorkspaceView {
    pub id: Uuid,
    pub name: String,
    pub snapshot: ObjectId,
    pub active: bool,
}
#[derive(Debug, Serialize)]
pub struct WorkspaceComponent {
    pub name: String,
    pub mount: String,
    pub pinned: String,
    pub head: Option<String>,
    pub paths: Vec<PathStatus>,
    pub issue: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checkout: Option<std::path::PathBuf>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub pinned_only: bool,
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
        let component = by_name
            .get(pick.as_str())
            .copied()
            .or_else(|| {
                pick.parse::<Uuid>()
                    .ok()
                    .and_then(|id| by_id.get(&id).copied())
            })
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
        let mut c = self.connection()?;
        let tx = c.transaction().map_err(sql_error)?;
        if version(&tx)? < 4 {
            return Ok(Vec::new());
        }
        let mut q = tx
            .prepare("SELECT name FROM project_workspaces ORDER BY name LIMIT 1001")
            .map_err(sql_error)?;
        let names = q
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(sql_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sql_error)?;
        if names.len() > 1000 {
            return Err(invalid("Project workspace listing exceeds its limit"));
        }
        names
            .iter()
            .map(|name| read_view(&tx, Some(name)))
            .collect()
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
        self.workspace_status_with(&snapshot, physical.as_ref())
    }

    pub fn workspace_status(&self, snapshot: &Snapshot) -> io::Result<Vec<WorkspaceComponent>> {
        self.workspace_status_with(snapshot, None)
    }

    fn workspace_status_with(
        &self,
        snapshot: &Snapshot,
        physical: Option<&crate::project_writable_workspace::WritableBindings>,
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
            let mut row = WorkspaceComponent {
                name: c.name.clone(),
                mount: c.mount.clone(),
                pinned: pin.commit.to_string(),
                head: None,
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
                let (head, paths) = repo.observe_workspace(true)?;
                row.head = head.map(|id| id.to_string());
                row.paths = paths;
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
    fn materialize_exact(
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
        fs::create_dir(into)?;
        let marker = into.join(".ravel-project");
        crate::io::publish_new(&marker, b"Ravel Project materialization in progress.\n")?;
        let mut files = 0usize;
        let components = ready.len();
        for (component, repo, verified) in ready {
            let mount = into.join(&component.mount);
            let cap = cap_std::fs::Dir::open_ambient_dir(into, cap_std::ambient_authority())?;
            if let Some((prefix, _)) = component.mount.rsplit_once('/') {
                let mut parent = cap;
                for part in prefix.split('/') {
                    match parent.create_dir(part) {
                        Ok(()) => (),
                        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
                        Err(e) => return Err(e),
                    }
                    parent = crate::restore::open_directory(parent, part)?;
                }
            }
            files += repo.materialize_verified(&verified, &mount)?.files;
        }
        fs::remove_file(marker)?;
        #[cfg(unix)]
        fs::File::open(into)?.sync_all()?;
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
    let (id, name, snapshot, active) = c
        .query_row(sql, rusqlite::params_from_iter(args), |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get(1)?,
                r.get::<_, Vec<u8>>(2)?,
                r.get(3)?,
            ))
        })
        .optional()
        .map_err(sql_error)?
        .ok_or_else(|| missing("Project workspace does not exist or none is selected"))?;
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
