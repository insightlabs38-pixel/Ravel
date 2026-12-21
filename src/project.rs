//! Project membership is local and many-to-many. Portable manifests are
//! versioned in the Project database; absolute machine bindings are separate.
use crate::{
    object::ObjectId,
    project_manifest::{Component, Manifest},
    repository::{Repository, database, sql_error},
};
use fs2::FileExt;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io,
    path::{Path, PathBuf},
};
use uuid::Uuid;

pub const METADATA: &str = ".ravel-project";
const READY: &[u8] = b"RAVEL-PROJECT 1\n";

#[derive(Debug, Serialize)]
pub struct ProjectInfo {
    pub id: Uuid,
    pub root: PathBuf,
}

/// Previously verified identity of a Project opened solely as a local cache source.
#[cfg(unix)]
pub struct ReadOnlyProjectIdentity(ProjectInfo);

#[cfg(unix)]
impl ReadOnlyProjectIdentity {
    pub fn id(&self) -> Uuid {
        self.0.id
    }

    pub(crate) fn root(&self) -> &Path {
        &self.0.root
    }
}

#[derive(Debug)]
pub struct Project {
    info: ProjectInfo,
}

#[derive(Debug)]
pub struct ManifestVersion {
    pub id: ObjectId,
    pub manifest: Manifest,
}

#[derive(Debug)]
pub struct ComponentSpec {
    pub name: String,
    pub mount: String,
    pub role: String,
    pub requires: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BindingState {
    Available,
    Unbound,
    Missing,
    IdentityMismatch,
    Inaccessible,
}

#[derive(Debug, Serialize)]
pub struct ComponentStatus {
    pub component: Component,
    pub local_root: Option<PathBuf>,
    pub state: BindingState,
    pub detail: Option<String>,
}

struct InitLock(File);
impl Drop for InitLock {
    fn drop(&mut self) {
        let _ = FileExt::unlock(&self.0);
    }
}

impl Project {
    pub fn initialize(root: &Path, name: &str) -> io::Result<Self> {
        Self::initialize_as(root, name, None)
    }

    pub(crate) fn initialize_as(
        root: &Path,
        name: &str,
        restored: Option<Uuid>,
    ) -> io::Result<Self> {
        if !crate::project_manifest::valid_name(name) {
            return Err(invalid("invalid Project name"));
        }
        let root = fs::canonicalize(root)?;
        let metadata = root.join(METADATA);
        let lock_path = metadata.join("init.lock");
        match fs::create_dir(&metadata) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                ordinary_directory(&metadata)?;
                if !ordinary_file(&lock_path)? {
                    return Err(invalid(
                        "existing Project directory is not a Ravel initialization",
                    ));
                }
            }
            Err(e) => return Err(e),
        }
        ordinary_file(&lock_path)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)?;
        FileExt::try_lock_exclusive(&lock)?;
        let _guard = InitLock(lock);
        let ready = metadata.join("READY");
        if ordinary_file(&ready)? {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Project already initialized",
            ));
        }
        let restoring = metadata.join("RESTORE");
        if let Some(id) = restored {
            // Only the importer can publish this destination. Ordinary
            // interrupted init must never turn unverified restore data ready.
            crate::io::publish_new(&restoring, id.to_string().as_bytes())?;
        } else if fs::symlink_metadata(&restoring).is_ok() {
            return Err(invalid(
                "Project destination contains an unfinished restore",
            ));
        }
        let mut db = database(&metadata, true)?;
        db.pragma_update(None, "journal_mode", "WAL")
            .map_err(sql_error)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let version = version(&tx)?;
        let id = match version {
            0 => {
                tx.execute_batch(
                    "CREATE TABLE manifests(id BLOB PRIMARY KEY CHECK(length(id)=32), contents TEXT NOT NULL) WITHOUT ROWID, STRICT;
                     CREATE TABLE project(singleton INTEGER PRIMARY KEY CHECK(singleton=1), uuid TEXT NOT NULL,
                         manifest BLOB NOT NULL REFERENCES manifests(id)) STRICT;
                     CREATE TABLE component_identity(id TEXT PRIMARY KEY, repository TEXT NOT NULL) WITHOUT ROWID, STRICT;
                     CREATE TABLE bindings(component TEXT PRIMARY KEY REFERENCES component_identity(id), repository TEXT NOT NULL, root TEXT NOT NULL) WITHOUT ROWID, STRICT;
                     PRAGMA user_version=1;"
                ).map_err(sql_error)?;
                let id = restored.unwrap_or_else(Uuid::new_v4);
                let manifest = Manifest {
                    schema: 1,
                    required_pipeline: None,
                    id,
                    name: name.to_owned(),
                    components: Vec::new(),
                };
                let digest = insert_manifest(&tx, &manifest)?;
                tx.execute(
                    "INSERT INTO project VALUES(1,?1,?2)",
                    params![id.to_string(), &digest.0[..]],
                )
                .map_err(sql_error)?;
                id
            }
            1..=5 => {
                let existing = load_current(&tx)?;
                if existing.manifest.name != name {
                    return Err(invalid(
                        "interrupted Project initialisation has a different name",
                    ));
                }
                existing.manifest.id
            }
            _ => return Err(invalid("unknown Project database version")),
        };
        if restored.is_some_and(|expected| expected != id) {
            return Err(invalid(
                "interrupted Project restore has a different identity",
            ));
        }
        tx.commit().map_err(sql_error)?;
        let project = Self {
            info: ProjectInfo { id, root },
        };
        if restored.is_none() {
            // Keep the original init lock until the ready marker is durable.
            project.mark_ready()?;
        }
        Ok(project)
    }

    pub(crate) fn mark_ready(&self) -> io::Result<()> {
        crate::io::publish_new(&self.info.root.join(METADATA).join("READY"), READY)?;
        #[cfg(unix)]
        File::open(&self.info.root)?.sync_all()?;
        Ok(())
    }

    pub fn open(root: &Path) -> io::Result<Self> {
        Self::load_info(root, |metadata| database(metadata, false)).map(|info| Self { info })
    }

    /// Open Project metadata without requesting a writable database handle.
    pub fn open_read_only(root: &Path) -> io::Result<Self> {
        Self::load_info(root, crate::repository::database_read_only).map(|info| Self { info })
    }

    /// Identify a local Project source without opening its database for writes.
    #[cfg(unix)]
    pub fn read_only_identity(root: &Path) -> io::Result<ReadOnlyProjectIdentity> {
        Self::load_info(root, crate::repository::database_read_only).map(ReadOnlyProjectIdentity)
    }

    fn load_info(
        root: &Path,
        open: impl FnOnce(&Path) -> io::Result<Connection>,
    ) -> io::Result<ProjectInfo> {
        let root = fs::canonicalize(root)?;
        let metadata = root.join(METADATA);
        ordinary_directory(&metadata)?;
        let ready = metadata.join("READY");
        if !ordinary_file(&ready)?
            || crate::io::read_bounded(File::open(&ready)?, READY.len() as u64)? != READY
        {
            return Err(invalid(
                "Project is not initialized or its marker is invalid",
            ));
        }
        let db = open(&metadata)?;
        if !matches!(version(&db)?, 1..=5) {
            return Err(invalid("unknown Project database version"));
        }
        let id = load_current(&db)?.manifest.id;
        Ok(ProjectInfo { id, root })
    }

    pub fn info(&self) -> &ProjectInfo {
        &self.info
    }

    pub fn manifest(&self) -> io::Result<ManifestVersion> {
        load_current(&self.connection()?)
    }

    pub fn apply_manifest(
        &self,
        expected: ObjectId,
        mut desired: Manifest,
    ) -> io::Result<ManifestVersion> {
        desired.normalize()?;
        #[cfg(windows)]
        let _writer = crate::repository::lock_metadata_writer(&self.info.root.join(METADATA))?;
        let mut db = self.connection()?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let old = load_current(&tx)?;
        if old.id != expected {
            return Err(stale("Project manifest changed before apply"));
        }
        if old.manifest.id != desired.id {
            return Err(invalid("manifest belongs to a different Project"));
        }
        // Bindings of removed members remain available to historical Snapshots.
        // They are not displayed as active membership or used for new pins.
        let digest = advance_manifest(&tx, &desired)?;
        tx.commit().map_err(sql_error)?;
        Ok(ManifestVersion {
            id: digest,
            manifest: desired,
        })
    }

    pub fn add_component(&self, repo: &Repository, spec: ComponentSpec) -> io::Result<Component> {
        #[cfg(windows)]
        let _writer = crate::repository::lock_metadata_writer(&self.info.root.join(METADATA))?;
        let mut db = self.connection()?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let mut manifest = load_current(&tx)?.manifest;
        let requires = spec
            .requires
            .iter()
            .map(|name| {
                manifest
                    .components
                    .iter()
                    .find(|c| c.name == *name)
                    .map(|c| c.id)
                    .ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::NotFound,
                            format!("unknown dependency component {name}"),
                        )
                    })
            })
            .collect::<io::Result<_>>()?;
        let component = Component {
            id: Uuid::new_v4(),
            repository: repo.info().id,
            name: spec.name,
            mount: spec.mount,
            role: spec.role,
            requires,
            pipeline: None,
            deployment: None,
        };
        manifest.components.push(component.clone());
        manifest.normalize()?;
        advance_manifest(&tx, &manifest)?;
        write_binding(&tx, &component, repo)?;
        tx.commit().map_err(sql_error)?;
        Ok(component)
    }

    pub fn remove_component(&self, name: &str) -> io::Result<Component> {
        #[cfg(windows)]
        let _writer = crate::repository::lock_metadata_writer(&self.info.root.join(METADATA))?;
        let mut db = self.connection()?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let mut manifest = load_current(&tx)?.manifest;
        let pos = manifest
            .components
            .iter()
            .position(|c| c.name == name)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "component does not exist"))?;
        let removed = manifest.components.remove(pos);
        if manifest
            .components
            .iter()
            .any(|c| c.requires.contains(&removed.id))
        {
            return Err(stale("other components still depend on this component"));
        }
        advance_manifest(&tx, &manifest)?;
        tx.commit().map_err(sql_error)?;
        Ok(removed)
    }

    pub fn bind_component(&self, name: &str, repo: &Repository) -> io::Result<()> {
        #[cfg(windows)]
        let _writer = crate::repository::lock_metadata_writer(&self.info.root.join(METADATA))?;
        let mut db = self.connection()?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let manifest = load_current(&tx)?.manifest;
        let component = manifest
            .components
            .iter()
            .find(|c| c.name == name)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "component does not exist"))?;
        write_binding(&tx, component, repo)?;
        tx.commit().map_err(sql_error)
    }

    pub fn components(&self) -> io::Result<Vec<ComponentStatus>> {
        let mut db = self.connection()?;
        let tx = db.transaction().map_err(sql_error)?;
        let manifest = load_current(&tx)?.manifest;
        let bound = bindings(&tx)?;
        tx.commit().map_err(sql_error)?;
        let mut result = Vec::new();
        for component in manifest.components {
            let binding = bound.get(&component.id);
            let (local_root, state, detail) = match binding {
                None => (None, BindingState::Unbound, None),
                Some((expected, path)) if expected != &component.repository => (
                    Some(path.clone()),
                    BindingState::IdentityMismatch,
                    Some("binding does not match its declared repository".into()),
                ),
                Some((_, path)) => match Repository::open(path) {
                    Ok(repo) if repo.info().id == component.repository => {
                        (Some(path.clone()), BindingState::Available, None)
                    }
                    Ok(_) => (
                        Some(path.clone()),
                        BindingState::IdentityMismatch,
                        Some("A different repository occupies this binding".into()),
                    ),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => (
                        Some(path.clone()),
                        BindingState::Missing,
                        Some(e.to_string()),
                    ),
                    Err(e) => (
                        Some(path.clone()),
                        BindingState::Inaccessible,
                        Some(e.to_string()),
                    ),
                },
            };
            result.push(ComponentStatus {
                component,
                local_root,
                state,
                detail,
            });
        }
        result.sort_by(|a, b| a.component.name.cmp(&b.component.name));
        Ok(result)
    }

    pub(crate) fn connection(&self) -> io::Result<Connection> {
        checked_connection(database(&self.info.root.join(METADATA), false)?)
    }

    pub(crate) fn connection_read_only(&self) -> io::Result<Connection> {
        checked_connection(crate::repository::database_read_only(
            &self.info.root.join(METADATA),
        )?)
    }
}

fn checked_connection(c: Connection) -> io::Result<Connection> {
    if !matches!(version(&c)?, 1..=5) {
        return Err(invalid("unknown Project database version"));
    }
    Ok(c)
}

pub(crate) fn load_current(c: &Connection) -> io::Result<ManifestVersion> {
    let (project,bytes,contents):(String,Vec<u8>,String)=c.query_row(
        "SELECT project.uuid,manifests.id,manifests.contents FROM project JOIN manifests ON project.manifest=manifests.id WHERE singleton=1",
        [],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?))
    ).map_err(sql_error)?;
    let id = ObjectId(
        bytes
            .try_into()
            .map_err(|_| invalid("invalid manifest identity"))?,
    );
    let manifest = Manifest::parse(&contents)?;
    if parse_uuid(&project)? != manifest.id || manifest.identity()? != id {
        return Err(invalid("stored Project manifest identity does not match"));
    }
    Ok(ManifestVersion { id, manifest })
}

pub(crate) fn bindings(c: &Connection) -> io::Result<BTreeMap<Uuid, (Uuid, PathBuf)>> {
    let mut stmt = c
        .prepare("SELECT component,repository,root FROM bindings")
        .map_err(sql_error)?;
    let mut rows = stmt.query([]).map_err(sql_error)?;
    let mut result = BTreeMap::new();
    while let Some(row) = rows.next().map_err(sql_error)? {
        if result.len() >= 16_384 {
            return Err(invalid("Project local binding history exceeds its limit"));
        }
        let component = row.get::<_, String>(0).map_err(sql_error)?;
        let repo = row.get::<_, String>(1).map_err(sql_error)?;
        let path = PathBuf::from(row.get::<_, String>(2).map_err(sql_error)?);
        if !path.is_absolute() {
            return Err(invalid("Project local binding has a relative path"));
        }
        result.insert(parse_uuid(&component)?, (parse_uuid(&repo)?, path));
    }
    Ok(result)
}

pub(crate) fn write_binding(
    tx: &Transaction<'_>,
    c: &Component,
    repo: &Repository,
) -> io::Result<()> {
    write_binding_at(tx, c, repo, &repo.info().root)
}

pub(crate) fn write_exchange_binding(
    tx: &Transaction<'_>,
    c: &Component,
    repo: &Repository,
    staged_project: &Path,
    final_project: &Path,
) -> io::Result<()> {
    let layout = PathBuf::from(METADATA)
        .join("repositories")
        .join(repo.info().id.to_string());
    if repo.info().root != staged_project.join(&layout) || !final_project.is_absolute() {
        return Err(invalid(
            "restored component is outside its exact staged layout",
        ));
    }
    write_binding_at(tx, c, repo, &final_project.join(layout))
}

fn write_binding_at(
    tx: &Transaction<'_>,
    c: &Component,
    repo: &Repository,
    path: &Path,
) -> io::Result<()> {
    if c.repository != repo.info().id {
        return Err(invalid(
            "selected repository UUID does not match the component",
        ));
    }
    let location = path
        .to_str()
        .ok_or_else(|| invalid("local repository path is not UTF-8"))?;
    tx.execute(
        "INSERT INTO bindings(component,repository,root) VALUES(?1,?2,?3)
         ON CONFLICT(component) DO UPDATE SET repository=excluded.repository,root=excluded.root",
        params![c.id.to_string(), c.repository.to_string(), location],
    )
    .map_err(sql_error)?;
    Ok(())
}

fn insert_manifest(tx: &Transaction<'_>, m: &Manifest) -> io::Result<ObjectId> {
    let digest = m.identity()?;
    let text = m.canonical_toml()?;
    tx.execute(
        "INSERT INTO manifests(id,contents) VALUES(?1,?2) ON CONFLICT DO NOTHING",
        params![&digest.0[..], text],
    )
    .map_err(sql_error)?;
    let found: Option<String> = tx
        .query_row(
            "SELECT contents FROM manifests WHERE id=?1",
            [&digest.0[..]],
            |row| row.get(0),
        )
        .optional()
        .map_err(sql_error)?;
    if found.as_deref() != Some(&text) {
        return Err(invalid("manifest identity collision or stored corruption"));
    }
    Ok(digest)
}

pub(crate) fn register_manifest(tx: &Transaction<'_>, m: &Manifest) -> io::Result<ObjectId> {
    for c in &m.components {
        tx.execute(
            "INSERT INTO component_identity(id,repository) VALUES(?1,?2) ON CONFLICT DO NOTHING",
            params![c.id.to_string(), c.repository.to_string()],
        )
        .map_err(sql_error)?;
        let established: String = tx
            .query_row(
                "SELECT repository FROM component_identity WHERE id=?1",
                [c.id.to_string()],
                |r| r.get(0),
            )
            .map_err(sql_error)?;
        if parse_uuid(&established)? != c.repository {
            return Err(invalid(
                "component identity cannot be reassigned to another repository",
            ));
        }
    }
    insert_manifest(tx, m)
}

pub(crate) fn advance_manifest(tx: &Transaction<'_>, m: &Manifest) -> io::Result<ObjectId> {
    let id = register_manifest(tx, m)?;
    tx.execute(
        "UPDATE project SET manifest=?1 WHERE singleton=1",
        [&id.0[..]],
    )
    .map_err(sql_error)?;
    Ok(id)
}

fn version(c: &Connection) -> io::Result<u32> {
    c.query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(sql_error)
}
fn ordinary_directory(path: &Path) -> io::Result<()> {
    if !fs::symlink_metadata(path)?.is_dir() {
        return Err(invalid("Project metadata is not an ordinary directory"));
    }
    Ok(())
}
fn ordinary_file(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() => Ok(true),
        Ok(_) => Err(invalid(
            "Project metadata contains a nonregular administrative file",
        )),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}
fn parse_uuid(value: &str) -> io::Result<Uuid> {
    Uuid::parse_str(value).map_err(io::Error::other)
}
fn stale(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::WouldBlock, message)
}
fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
