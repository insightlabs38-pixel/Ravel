//! Verified filesystem Project archives with independent named ref authority.
//! The containing remote directory's filesystem permissions own the trust boundary.
use crate::{
    bundle::MAX_BYTES,
    object::{ObjectId, blob_id},
    pool::{LoosePool, copy_hashed},
    project::Project,
    project_exchange::{
        BankWorkspaceScope, ComponentPathExport, ComponentProjection, MAX_HEADER,
        ProjectExchangeReceipt, export_banked_component_paths, restore_banked_component,
        restore_bound_project_bank, restore_bound_snapshot_file, select_banked_component,
    },
    refs::BranchName,
    repository::{database, sql_error},
    snapshots::SnapshotSelector,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use std::{
    fs::{self, File},
    io::{self, Seek},
    path::{Path, PathBuf},
};
use uuid::Uuid;

const STORE: &str = "projects-v1";
// The payload limit is lower than the complete file limit: record framing,
// repository rows, and the previously bounded Project manifest are additional.
const MAX_ARCHIVE: u64 = MAX_BYTES + (128 << 20);
const MAX_REFS_PER_PROJECT: usize = 256;

pub(crate) struct LocalProjectStore {
    root: PathBuf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Head {
    snapshot: ObjectId,
    archive: ObjectId,
    generation: Uuid,
    storage: Storage,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Storage {
    WholeArchive = 1,
    ObjectBank = 2,
}

#[derive(Serialize)]
pub struct LocalProjectRef {
    pub branch: String,
    pub snapshot: String,
}

impl LocalProjectStore {
    pub(crate) fn open(remote: &Path) -> Self {
        Self {
            root: remote.join(STORE),
        }
    }

    pub(crate) fn push(
        &self,
        project: &Project,
        source: &SnapshotSelector,
        branch: &BranchName,
        expected: Option<ObjectId>,
    ) -> io::Result<ProjectExchangeReceipt> {
        self.push_with_byte_budget(project, source, branch, expected, None)
    }

    pub(crate) fn push_with_byte_budget(
        &self,
        project: &Project,
        source: &SnapshotSelector,
        branch: &BranchName,
        expected: Option<ObjectId>,
        byte_budget: Option<u64>,
    ) -> io::Result<ProjectExchangeReceipt> {
        self.push_bounded_with(project, source, branch, expected, byte_budget, || {})
    }

    #[cfg(test)]
    fn push_with(
        &self,
        project: &Project,
        source: &SnapshotSelector,
        branch: &BranchName,
        expected: Option<ObjectId>,
        before_publish: impl FnOnce(),
    ) -> io::Result<ProjectExchangeReceipt> {
        self.push_bounded_with(project, source, branch, expected, None, before_publish)
    }

    fn push_bounded_with(
        &self,
        project: &Project,
        source: &SnapshotSelector,
        branch: &BranchName,
        expected: Option<ObjectId>,
        byte_budget: Option<u64>,
        before_publish: impl FnOnce(),
    ) -> io::Result<ProjectExchangeReceipt> {
        let mut db = self.initialize()?;
        let project_id = project.info().id;
        let old = read_head(&db, project_id, branch)?;
        if old.map(|head| head.snapshot) != expected {
            return Err(stale(
                "filesystem Project ref does not match expected Snapshot",
            ));
        }
        let target = project.resolve_snapshot(source)?.id;
        if let Some(base) = expected.filter(|base| *base != target) {
            let (history, _, _) = project.exchange_selection(&SnapshotSelector::Id(target))?;
            if !history.iter().any(|snap| snap.id == base) {
                return Err(stale(
                    "filesystem Project push requires exact fast-forward ancestry",
                ));
            }
        }

        let bank = self.bank(true)?;
        let headers = self.root.join("object-headers");
        ensure_directory(&headers)?;
        let (header, receipt) = project.populate_remote_object_bank(target, &bank, byte_budget)?;
        if receipt.project != project_id || receipt.snapshot != target.to_string() {
            return Err(invalid(
                "Project bank receipt differs from pinned selection",
            ));
        }
        let digest = blob_id(&header);
        let key = headers.join(digest.to_string());
        if let Some(same) = old.filter(|head| head.snapshot == target) {
            match same.storage {
                Storage::WholeArchive => {
                    // A v1 ref can migrate without changing its exact Snapshot.
                    verify_archive(
                        &self.root.join("archives").join(same.archive.to_string()),
                        same.archive,
                    )?;
                }
                Storage::ObjectBank if same.archive != digest => {
                    return Err(invalid(
                        "retained Project bank header differs from pinned Snapshot",
                    ));
                }
                Storage::ObjectBank => {
                    if read_header(&key, same.archive)? != header {
                        return Err(invalid(
                            "retained Project bank header differs from exact output",
                        ));
                    }
                }
            }
        }
        match crate::io::publish_new(&key, &header) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                if read_header(&key, digest)? != header {
                    return Err(invalid("Project bank header differs from exact output"));
                }
                sync_directory(&headers)?;
            }
            Err(error) => return Err(error),
        }
        sync_directory(&self.root)?;
        before_publish();
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        if read_head(&tx, project_id, branch)? != old {
            return Err(stale("filesystem Project ref changed before publication"));
        }
        if old.is_none() {
            let count = tx
                .query_row(
                    "SELECT count(*) FROM project_refs WHERE project=?1",
                    [project_id.as_bytes().as_slice()],
                    |row| row.get::<_, usize>(0),
                )
                .map_err(sql_error)?;
            if count >= MAX_REFS_PER_PROJECT {
                return Err(invalid("filesystem Project ref count exceeds limit"));
            }
        }
        if old.is_none_or(|head| (head.snapshot, head.storage) != (target, Storage::ObjectBank)) {
            tx.execute(
                "INSERT INTO project_refs(project,name,snapshot,archive,generation,storage)
                 VALUES(?1,?2,?3,?4,?5,?6)
                 ON CONFLICT(project,name) DO UPDATE
                 SET snapshot=excluded.snapshot,archive=excluded.archive,
                     generation=excluded.generation,storage=excluded.storage",
                params![
                    project_id.as_bytes().as_slice(),
                    branch.as_str(),
                    &target.0[..],
                    &digest.0[..],
                    Uuid::new_v4().as_bytes().as_slice(),
                    Storage::ObjectBank as u8,
                ],
            )
            .map_err(sql_error)?;
        }
        tx.commit().map_err(sql_error)?;
        Ok(receipt)
    }

    pub(crate) fn clone_to(
        &self,
        project: Uuid,
        branch: &BranchName,
        reference: &BranchName,
        expected: Option<ObjectId>,
        into: &Path,
    ) -> io::Result<ProjectExchangeReceipt> {
        self.clone_to_with_byte_budget(project, branch, reference, expected, into, None)
    }

    pub(crate) fn clone_to_with_byte_budget(
        &self,
        project: Uuid,
        branch: &BranchName,
        reference: &BranchName,
        expected: Option<ObjectId>,
        into: &Path,
        byte_budget: Option<u64>,
    ) -> io::Result<ProjectExchangeReceipt> {
        let db = self.read_connection()?;
        let selected = read_head(&db, project, branch)?
            .ok_or_else(|| missing("filesystem Project ref does not exist"))?;
        crate::project_exchange::require_remote_project_snapshot(selected.snapshot, expected)?;
        match selected.storage {
            Storage::WholeArchive => {
                if byte_budget.is_some() {
                    return Err(invalid(
                        "an explicit filesystem Project budget requires an object-bank ref",
                    ));
                }
                let archive = self
                    .root
                    .join("archives")
                    .join(selected.archive.to_string());
                let file = verify_archive(&archive, selected.archive)?;
                restore_bound_snapshot_file(file, into, reference, project, selected.snapshot)
            }
            Storage::ObjectBank => {
                let headers = self.root.join("object-headers");
                require_directory(&headers)?;
                let header = read_header(
                    &headers.join(selected.archive.to_string()),
                    selected.archive,
                )?;
                restore_bound_project_bank(
                    &header,
                    &self.bank(false)?,
                    into,
                    reference,
                    project,
                    selected.snapshot,
                    byte_budget,
                )
            }
        }
    }

    pub(crate) fn fetch(
        &self,
        project: &Project,
        source: Uuid,
        branch: &BranchName,
        tracking: &BranchName,
        (expected_remote, expected_local): (ObjectId, Option<ObjectId>),
        byte_budget: Option<u64>,
    ) -> io::Result<crate::project_exchange::ProjectFetchReceipt> {
        let (header, head) = self.component_bank_header(
            project.info().id,
            branch,
            Some(expected_remote),
            "Project fetch",
        )?;
        let request = crate::snapshots::TrackingExpectation {
            name: tracking,
            expected: expected_local,
            source: &crate::snapshots::TrackingSource {
                remote: source,
                branch: branch.clone(),
            },
        };
        crate::project_exchange::fetch_filesystem_project(
            project,
            &request,
            &header,
            head,
            &self.bank(false)?,
            byte_budget,
        )
    }

    pub(crate) fn inspect(
        &self,
        project: Uuid,
        branch: &BranchName,
    ) -> io::Result<crate::project_exchange::RemoteProjectInventory> {
        let (header, snapshot) =
            self.component_bank_header(project, branch, None, "Project describe")?;
        crate::project_exchange::inspect_banked_project(&header, project, snapshot)
    }

    pub(crate) fn clone_component(
        &self,
        project: Uuid,
        branch: &BranchName,
        name: &str,
        expected: Option<ObjectId>,
        into: &Path,
        options: crate::local_remote::ComponentCloneOptions,
    ) -> io::Result<ComponentProjection> {
        let (header, snapshot) =
            self.component_bank_header(project, branch, expected, "component clone")?;
        restore_banked_component(
            &header,
            &self.bank(false)?,
            project,
            snapshot,
            name,
            into,
            options,
        )
    }

    pub(crate) fn export_component_paths(
        &self,
        project: Uuid,
        branch: &BranchName,
        name: &str,
        paths: &[crate::path::RepoPath],
        expected: Option<ObjectId>,
        into: &Path,
    ) -> io::Result<ComponentPathExport> {
        let (header, snapshot) =
            self.component_bank_header(project, branch, expected, "path export")?;
        let selected = select_banked_component(&header, project, snapshot, name)?;
        let bank = self.bank(false)?;
        export_banked_component_paths(
            selected,
            paths,
            into,
            |id, kind| bank.get_metadata(id, kind),
            |id, out| bank.copy_blob(id, out),
        )
    }

    pub(crate) fn export_workspace(
        &self,
        project: Uuid,
        branch: &BranchName,
        scope: BankWorkspaceScope<'_>,
        expected: Option<ObjectId>,
        into: &Path,
    ) -> io::Result<crate::project_exchange::RemoteWorkspaceExport> {
        let (header, snapshot) =
            self.component_bank_header(project, branch, expected, "workspace export")?;
        let selected =
            crate::project_exchange::select_banked_workspace(&header, project, snapshot, scope)?;
        let bank = self.bank(false)?;
        let bytes = std::cell::Cell::new(0);
        let objects = std::cell::Cell::new(0usize);
        let charge_object = || {
            let count = objects.get();
            if count >= 1_000_000 {
                return Err(invalid(
                    "remote workspace export exceeds its object operation budget",
                ));
            }
            objects.set(count + 1);
            Ok(())
        };
        let path_manifest = selected.uses_path_manifest();
        crate::project_exchange::export_banked_workspace(
            selected,
            into,
            |component, paths, stage| {
                crate::project_exchange::export_banked_component_profile(
                    component,
                    paths,
                    stage,
                    false,
                    path_manifest,
                    |id, kind| {
                        charge_object()?;
                        bank.get_metadata(id, kind)
                    },
                    |id, output| {
                        charge_object()?;
                        let len = bank.blob_length(id)?;
                        let mut transferred = bytes.get();
                        crate::bundle::add_budget(&mut transferred, len)?;
                        bytes.set(transferred);
                        bank.copy_blob_sized(id, len, output)
                    },
                )
            },
        )
    }

    fn component_bank_header(
        &self,
        project: Uuid,
        branch: &BranchName,
        expected: Option<ObjectId>,
        operation: &str,
    ) -> io::Result<(Vec<u8>, ObjectId)> {
        let db = self.read_connection()?;
        let head = read_head(&db, project, branch)?
            .ok_or_else(|| missing("filesystem Project ref does not exist"))?;
        crate::project_exchange::require_remote_project_snapshot(head.snapshot, expected)?;
        if head.storage != Storage::ObjectBank {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!(
                    "{operation} requires an object-bank ref; republish the exact Snapshot to migrate its legacy archive"
                ),
            ));
        }
        let headers = self.root.join("object-headers");
        require_directory(&headers)?;
        let header = read_header(&headers.join(head.archive.to_string()), head.archive)?;
        Ok((header, head.snapshot))
    }

    fn bank(&self, create: bool) -> io::Result<LoosePool> {
        let path = self.root.join("object-bank");
        if create {
            ensure_directory(&path)?;
            LoosePool::open(&path)
        } else {
            require_directory(&path)?;
            LoosePool::open_existing(&path)
        }
    }

    pub(crate) fn list(&self, project: Uuid) -> io::Result<Vec<LocalProjectRef>> {
        let db = match self.read_connection() {
            Ok(db) => db,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(err),
        };
        let mut query = db
            .prepare(
                "SELECT name,snapshot FROM project_refs WHERE project=?1 ORDER BY name LIMIT 257",
            )
            .map_err(sql_error)?;
        let mut rows = query
            .query([project.as_bytes().as_slice()])
            .map_err(sql_error)?;
        let mut result = Vec::new();
        while let Some(row) = rows.next().map_err(sql_error)? {
            if result.len() >= MAX_REFS_PER_PROJECT {
                return Err(invalid("filesystem Project ref count exceeds limit"));
            }
            let name: String = row.get(0).map_err(sql_error)?;
            name.parse::<BranchName>().map_err(io::Error::other)?;
            let snapshot = decode_id(row.get(1).map_err(sql_error)?)?;
            result.push(LocalProjectRef {
                branch: name,
                snapshot: snapshot.to_string(),
            });
        }
        Ok(result)
    }

    fn initialize(&self) -> io::Result<Connection> {
        ensure_directory(&self.root)?;
        ensure_directory(&self.root.join("archives"))?;
        let mut db = database(&self.root, true)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let version = schema(&tx)?;
        if version == 0 {
            tx.execute_batch(
                "CREATE TABLE project_refs (
                    project BLOB NOT NULL CHECK(length(project)=16),
                    name TEXT NOT NULL CHECK(length(name) BETWEEN 1 AND 255),
                    snapshot BLOB NOT NULL CHECK(length(snapshot)=32),
                    archive BLOB NOT NULL CHECK(length(archive)=32),
                    generation BLOB NOT NULL CHECK(length(generation)=16),
                    storage INTEGER NOT NULL CHECK(storage IN (1,2)),
                    PRIMARY KEY(project,name)
                 ) WITHOUT ROWID, STRICT;
                 PRAGMA user_version=2;",
            )
            .map_err(sql_error)?;
        } else if version == 1 {
            tx.execute_batch(
                "ALTER TABLE project_refs ADD COLUMN storage INTEGER NOT NULL DEFAULT 1 CHECK(storage IN (1,2));
                 PRAGMA user_version=2;",
            ).map_err(sql_error)?;
        } else if version != 2 {
            return Err(invalid("unsupported filesystem Project remote schema"));
        }
        tx.commit().map_err(sql_error)?;
        sync_directory(&self.root)?;
        sync_directory(
            self.root
                .parent()
                .ok_or_else(|| invalid("missing remote root"))?,
        )?;
        Ok(db)
    }

    fn read_connection(&self) -> io::Result<Connection> {
        require_directory(&self.root)?;
        require_directory(&self.root.join("archives"))?;
        // A remote initialized by an earlier version can lack the catalog.
        // Refuse special files, while preserving NotFound for a never-used remote.
        if !fs::symlink_metadata(self.root.join("state.sqlite"))?.is_file() {
            return Err(invalid(
                "filesystem Project catalog is not an ordinary file",
            ));
        }
        let db = crate::repository::database_read_only(&self.root)?;
        if !matches!(schema(&db)?, 1 | 2) {
            return Err(invalid("unsupported filesystem Project remote schema"));
        }
        Ok(db)
    }
}

fn schema(db: &Connection) -> io::Result<u32> {
    db.query_row("PRAGMA user_version", [], |row| row.get::<_, u32>(0))
        .map_err(sql_error)
}

fn read_head(db: &Connection, project: Uuid, branch: &BranchName) -> io::Result<Option<Head>> {
    let sql = match schema(db)? {
        1 => "SELECT snapshot,archive,generation,1 FROM project_refs WHERE project=?1 AND name=?2",
        2 => {
            "SELECT snapshot,archive,generation,storage FROM project_refs WHERE project=?1 AND name=?2"
        }
        _ => return Err(invalid("unsupported filesystem Project remote schema")),
    };
    db.query_row(
        sql,
        params![project.as_bytes().as_slice(), branch.as_str()],
        |row| {
            Ok((
                row.get::<_, Vec<u8>>(0)?,
                row.get::<_, Vec<u8>>(1)?,
                row.get::<_, Vec<u8>>(2)?,
                row.get::<_, u8>(3)?,
            ))
        },
    )
    .optional()
    .map_err(sql_error)?
    .map(|(snapshot, archive, generation, storage)| {
        let generation = Uuid::from_slice(&generation).map_err(io::Error::other)?;
        if generation.is_nil() {
            return Err(invalid("invalid filesystem Project ref generation"));
        }
        let storage = match storage {
            1 => Storage::WholeArchive,
            2 => Storage::ObjectBank,
            _ => return Err(invalid("invalid filesystem Project ref storage kind")),
        };
        Ok(Head {
            snapshot: decode_id(snapshot)?,
            archive: decode_id(archive)?,
            generation,
            storage,
        })
    })
    .transpose()
}

fn read_header(path: &Path, expected: ObjectId) -> io::Result<Vec<u8>> {
    let data = crate::io::read_bounded(ordinary_file(path)?, MAX_HEADER as u64)?;
    if blob_id(&data) != expected {
        return Err(invalid(
            "filesystem Project bank header digest differs from ref",
        ));
    }
    Ok(data)
}

fn decode_id(bytes: Vec<u8>) -> io::Result<ObjectId> {
    Ok(ObjectId(bytes.try_into().map_err(|_| {
        invalid("invalid filesystem Project object ID")
    })?))
}

fn digest(file: &mut File) -> io::Result<ObjectId> {
    let length = file.metadata()?.len();
    if length == 0 || length > MAX_ARCHIVE {
        return Err(invalid("filesystem Project archive exceeds size bounds"));
    }
    let id = copy_hashed(file, &mut io::sink(), length)?;
    file.rewind()?;
    Ok(id)
}

fn verify_archive(path: &Path, expected: ObjectId) -> io::Result<File> {
    let mut file = ordinary_file(path)?;
    if digest(&mut file)? != expected {
        return Err(invalid(
            "filesystem Project archive digest differs from ref",
        ));
    }
    Ok(file)
}

fn ordinary_file(path: &Path) -> io::Result<File> {
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(invalid(
            "filesystem Project archive is not an ordinary file",
        ));
    }
    File::open(path)
}

fn ensure_directory(path: &Path) -> io::Result<()> {
    match fs::create_dir(path) {
        Ok(()) => sync_directory(
            path.parent()
                .ok_or_else(|| invalid("missing remote directory parent"))?,
        ),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => require_directory(path),
        Err(error) => Err(error),
    }
}

fn require_directory(path: &Path) -> io::Result<()> {
    if fs::symlink_metadata(path)?.is_dir() {
        Ok(())
    } else {
        Err(invalid(
            "filesystem Project storage is not an ordinary directory",
        ))
    }
}

#[cfg(unix)]
fn sync_directory(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

#[cfg(not(unix))]
fn sync_directory(_: &Path) -> io::Result<()> {
    Ok(())
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
fn missing(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, message)
}
fn stale(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::WouldBlock, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        format::Identity, local_remote::LocalRemote, project::ComponentSpec,
        repository::Repository, selector::Revision,
    };
    use std::{collections::BTreeMap, process::Command};

    fn directory(base: &Path, name: &str) -> PathBuf {
        let path = base.join(name);
        fs::create_dir(&path).unwrap();
        path
    }

    fn commit(repo: &Repository, bytes: &[u8]) {
        fs::write(repo.info().root.join("f"), bytes).unwrap();
        repo.stage_files(vec!["f".parse().unwrap()]).unwrap();
        repo.commit_staged(
            &"main".parse().unwrap(),
            Identity {
                name: b"Fixture".to_vec(),
                email: b"fixture@example.test".to_vec(),
                seconds: 1829,
                offset_minutes: 0,
            },
            b"exact Project remote fixture".to_vec(),
        )
        .unwrap();
    }

    fn fixture(base: &Path) -> (Project, Repository, Repository) {
        let project = Project::initialize(&directory(base, "project"), "exchange").unwrap();
        let app = Repository::initialize(&directory(base, "app")).unwrap();
        let lib = Repository::initialize(&directory(base, "lib")).unwrap();
        for (repo, name, data) in [
            (&app, "app", b"older application".as_slice()),
            (&lib, "lib", b"unchanged library".as_slice()),
        ] {
            commit(repo, data);
            project
                .add_component(
                    repo,
                    ComponentSpec {
                        name: name.into(),
                        mount: name.into(),
                        role: "source".into(),
                        requires: vec![],
                    },
                )
                .unwrap();
        }
        (project, app, lib)
    }

    fn snapshot(
        project: &Project,
        branch: &BranchName,
        expected: Option<ObjectId>,
        override_app: bool,
    ) -> ObjectId {
        let overrides = if override_app {
            BTreeMap::from([("app".to_owned(), Revision::Current)])
        } else {
            BTreeMap::new()
        };
        let pending = project
            .prepare_snapshot(branch, expected, &overrides)
            .unwrap();
        project.resume_snapshot(pending.operation).unwrap().id
    }

    #[test]
    fn remote_workspace_export_cut_child() {
        let Some(remote) = std::env::var_os("RAVEL_WORKSPACE_EXPORT_CUT_REMOTE") else {
            return;
        };
        let remote = LocalRemote::open(Path::new(&remote)).unwrap();
        let id = std::env::var("RAVEL_WORKSPACE_EXPORT_CUT_PROJECT")
            .unwrap()
            .parse()
            .unwrap();
        let snapshot = std::env::var("RAVEL_WORKSPACE_EXPORT_CUT_SNAPSHOT")
            .unwrap()
            .parse()
            .unwrap();
        let target = std::env::var_os("RAVEL_WORKSPACE_EXPORT_CUT_TARGET").unwrap();
        if std::env::var_os("RAVEL_WORKSPACE_EXPORT_CUT_PATHS").is_some() {
            remote
                .export_project_workspace_paths(
                    id,
                    &"main".parse().unwrap(),
                    &[
                        "modules/app/f".parse().unwrap(),
                        "shared/assets/f".parse().unwrap(),
                    ],
                    Some(snapshot),
                    Path::new(&target),
                )
                .unwrap();
        } else {
            remote
                .export_project_workspace(
                    id,
                    &"main".parse().unwrap(),
                    &crate::project_exchange::RemoteWorkspaceSelection {
                        components: &["app".to_owned()],
                        include_dependencies: true,
                        expect_snapshot: Some(snapshot),
                    },
                    Path::new(&target),
                )
                .unwrap();
        }
        panic!("workspace export did not reach the publication cut");
    }

    #[test]
    fn remote_workspace_subset_exports_dependencies_without_partial_publication() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        let branch = "main".parse().unwrap();
        let location = root.join("project");
        fs::create_dir(&location).unwrap();
        let project = Project::initialize(&location, "selected-bank").unwrap();
        let repositories = ["assets", "app", "docs"].map(|name| {
            let path = root.join(name);
            fs::create_dir(&path).unwrap();
            let repo = Repository::initialize(&path).unwrap();
            if name == "app" {
                fs::write(path.join("omitted"), b"unselected app payload").unwrap();
                repo.stage_files(vec!["omitted".parse().unwrap()]).unwrap();
            }
            commit(&repo, name.as_bytes());
            repo
        });
        for (i, (name, mount)) in [
            ("assets", "shared/assets"),
            ("app", "modules/app"),
            ("docs", "docs"),
        ]
        .into_iter()
        .enumerate()
        {
            project
                .add_component(
                    &repositories[i],
                    ComponentSpec {
                        name: name.into(),
                        mount: mount.into(),
                        role: "source".into(),
                        requires: if name == "app" {
                            vec!["assets".into()]
                        } else {
                            vec![]
                        },
                    },
                )
                .unwrap();
        }
        let id = project.info().id;
        let snapshot = snapshot(&project, &branch, None, false);
        let directory = root.join("remote");
        let remote = LocalRemote::initialize(&directory).unwrap();
        remote
            .push_project(&project, &SnapshotSelector::Id(snapshot), &branch, None)
            .unwrap();
        for (i, repo) in repositories.into_iter().enumerate() {
            fs::rename(&repo.info().root, root.join(format!("offline-{i}"))).unwrap();
        }
        let bank = directory.join(STORE).join("object-bank/objects");
        let object = |data: &[u8]| {
            let text = blob_id(data).to_string();
            bank.join(&text[..2]).join(&text[2..])
        };
        fs::remove_file(object(b"docs")).unwrap();
        let asset = object(b"assets");
        let saved = root.join("offline-asset-blob");
        fs::rename(&asset, &saved).unwrap();

        let app = vec!["app".into()];
        let mut request = crate::project_exchange::RemoteWorkspaceSelection {
            components: &app,
            include_dependencies: false,
            expect_snapshot: Some(snapshot),
        };
        let only = root.join("only-app");
        let receipt = remote
            .export_project_workspace(id, &branch, &request, &only)
            .unwrap();
        assert_eq!(receipt.scope, "verified_working_export");
        assert_eq!(receipt.snapshot, snapshot.to_string());
        assert_eq!(receipt.components.len(), 1);
        assert_eq!(fs::read(only.join("modules/app/f")).unwrap(), b"app");
        assert!(!only.join("shared").exists() && !only.join(".ravel").exists());

        let combined = root.join("app-with-dependency");
        request.include_dependencies = true;
        assert!(
            remote
                .export_project_workspace(id, &branch, &request, &combined)
                .is_err()
        );
        assert!(
            !combined.exists(),
            "the staged app escaped when its dependency failed"
        );
        fs::rename(saved, asset).unwrap();

        let cut = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "local_project_remote::tests::remote_workspace_export_cut_child",
            ])
            .env("RAVEL_TEST_BUNDLE_CUT", "before-workspace-export")
            .env("RAVEL_WORKSPACE_EXPORT_CUT_REMOTE", &directory)
            .env("RAVEL_WORKSPACE_EXPORT_CUT_PROJECT", id.to_string())
            .env("RAVEL_WORKSPACE_EXPORT_CUT_SNAPSHOT", snapshot.to_string())
            .env("RAVEL_WORKSPACE_EXPORT_CUT_TARGET", &combined)
            .status()
            .unwrap();
        assert_eq!(cut.code(), Some(81));
        assert!(!combined.exists());

        let result = remote
            .export_project_workspace(id, &branch, &request, &combined)
            .unwrap();
        assert_eq!(result.components.len(), 2);
        assert_eq!(fs::read(combined.join("modules/app/f")).unwrap(), b"app");
        assert_eq!(
            fs::read(combined.join("shared/assets/f")).unwrap(),
            b"assets"
        );
        assert!(!combined.join("docs").exists() && !combined.join(".ravel").exists());
        fs::remove_file(object(b"unselected app payload")).unwrap();
        let target = root.join("composed-exact-paths");
        let narrow: Vec<crate::path::RepoPath> = ["shared/assets/f", "modules/app/f"]
            .into_iter()
            .map(|path| path.parse().unwrap())
            .collect();
        let cut = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "local_project_remote::tests::remote_workspace_export_cut_child",
            ])
            .env("RAVEL_TEST_BUNDLE_CUT", "before-workspace-export")
            .env("RAVEL_WORKSPACE_EXPORT_CUT_REMOTE", &directory)
            .env("RAVEL_WORKSPACE_EXPORT_CUT_PROJECT", id.to_string())
            .env("RAVEL_WORKSPACE_EXPORT_CUT_SNAPSHOT", snapshot.to_string())
            .env("RAVEL_WORKSPACE_EXPORT_CUT_TARGET", &target)
            .env("RAVEL_WORKSPACE_EXPORT_CUT_PATHS", "1")
            .status()
            .unwrap();
        assert_eq!(cut.code(), Some(81));
        assert!(!target.exists());
        let sparse = remote
            .export_project_workspace_paths(id, &branch, &narrow, Some(snapshot), &target)
            .unwrap();
        assert_eq!(sparse.scope, "verified_working_path_export");
        assert_eq!(sparse.source_content, result.source_content);
        assert_eq!(sparse.selected_paths, ["modules/app/f", "shared/assets/f"]);
        assert_eq!(sparse.components.len(), 2);
        assert_eq!(fs::read(target.join("modules/app/f")).unwrap(), b"app");
        assert_eq!(fs::read(target.join("shared/assets/f")).unwrap(), b"assets");
        assert!(!target.join("modules/app/omitted").exists() && !target.join("docs").exists());

        let mount = root.join("selected-whole-mount");
        let whole = remote
            .export_project_workspace_paths(
                id,
                &branch,
                &[
                    "shared/assets".parse().unwrap(),
                    "modules/app/f".parse().unwrap(),
                ],
                Some(snapshot),
                &mount,
            )
            .unwrap();
        assert_eq!(whole.selected_paths, ["modules/app/f", "shared/assets"]);
        assert_eq!(fs::read(mount.join("shared/assets/f")).unwrap(), b"assets");
        for picks in [
            ["modules/app/f", "modules/app/f"], // repeated exact path
            ["modules/app/f", "modules/app"],   // full mount plus subordinate path
            ["modules/app/f", "shared"],        // ancestor of a mount, not a selection
            ["modules/app/f", "shared/assets/absent"],
        ] {
            let picks: Vec<_> = picks.into_iter().map(|p| p.parse().unwrap()).collect();
            let fresh = root.join("refused-workspace-paths");
            assert!(
                remote
                    .export_project_workspace_paths(id, &branch, &picks, Some(snapshot), &fresh)
                    .is_err()
            );
            assert!(!fresh.exists());
        }
        let stale = root.join("stale-workspace-paths");
        assert_eq!(
            remote
                .export_project_workspace_paths(
                    id,
                    &branch,
                    &narrow,
                    Some(blob_id(b"not a Snapshot")),
                    &stale
                )
                .unwrap_err()
                .kind(),
            io::ErrorKind::WouldBlock
        );
        assert!(!stale.exists());
        let app_id = result.components[0].selection.component.to_string();
        let aliases = vec!["app".to_owned(), app_id];
        let request = crate::project_exchange::RemoteWorkspaceSelection {
            components: &aliases,
            include_dependencies: false,
            expect_snapshot: Some(snapshot),
        };
        let duplicate = root.join("duplicate");
        assert!(
            remote
                .export_project_workspace(id, &branch, &request, &duplicate)
                .is_err()
        );
        assert!(!duplicate.exists());
        assert_eq!(
            remote.project_refs(id).unwrap()[0].snapshot,
            snapshot.to_string()
        );
    }

    #[test]
    fn selected_component_restores_exact_ancestry_without_sibling_payloads() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let (project, app, lib) = fixture(root);
        let old_app = app.inspect_revision(&Revision::Current).unwrap().id;
        let unrelated = vec![173u8; 4 << 20];
        commit(&lib, &unrelated);
        let main = "main".parse().unwrap();
        let original = snapshot(&project, &main, None, false);
        commit(&app, b"current application");
        let selected = snapshot(&project, &main, Some(original), true);
        let exact = app.inspect_revision(&Revision::Current).unwrap();
        let app_id = app.info().id;
        let project_id = project.info().id;
        let remote_path = root.join("remote");
        let remote = LocalRemote::initialize(&remote_path).unwrap();
        let full = remote
            .push_project(&project, &SnapshotSelector::Id(selected), &main, None)
            .unwrap();
        assert!(full.object_bytes > unrelated.len() as u64);
        let bank_path = remote_path.join(STORE).join("object-bank");
        let bank_offline = remote_path.join("payloads-offline");
        fs::rename(&bank_path, &bank_offline).unwrap();
        let inventory = remote.describe_project(project_id, &main).unwrap();
        assert_eq!(inventory.scope, "verified_snapshot_metadata");
        assert_eq!(inventory.snapshot, selected.to_string());
        assert_eq!(inventory.project, project_id);
        assert_eq!(inventory.components.len(), 2);
        assert_eq!(inventory.components[0].name, "app");
        assert_eq!(inventory.components[0].mount, "app");
        assert_eq!(inventory.components[0].repository, app_id);
        assert_eq!(inventory.components[0].commit, exact.id.to_string());
        assert_eq!(inventory.components[0].tree, exact.commit.root.to_string());
        assert_eq!(inventory.components[1].name, "lib");
        assert!(remote.describe_project(Uuid::new_v4(), &main).is_err());
        let absent = "absent".parse().unwrap();
        assert!(remote.describe_project(project_id, &absent).is_err());
        fs::rename(bank_offline, bank_path).unwrap();
        let headers = remote_path.join(STORE).join("object-headers");
        let offline_headers = remote_path.join("headers-offline");
        fs::rename(&headers, &offline_headers).unwrap();
        let stale = root.join("stale-selection");
        let error = remote
            .clone_project_component_at(project_id, &main, "app", Some(original), &stale)
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        assert!(error.to_string().contains(&selected.to_string()));
        let paths = ["f".parse().unwrap()];
        let rejected = remote
            .export_project_paths_at(project_id, &main, "app", &paths, Some(original), &stale)
            .unwrap_err();
        assert_eq!(rejected.kind(), io::ErrorKind::WouldBlock);
        assert!(!stale.exists());
        fs::rename(offline_headers, headers).unwrap();
        let unknown = root.join("no-component");
        assert!(
            remote
                .clone_project_component(project_id, &main, "absent", &unknown)
                .is_err()
        );
        assert!(!unknown.exists());
        for repo in [&app, &lib] {
            let name = repo.info().root.file_name().unwrap().to_string_lossy();
            fs::rename(&repo.info().root, root.join(format!("offline-{name}"))).unwrap();
        }
        let bank = remote_path.join(STORE).join("object-bank/objects");
        let locate = |body: &[u8]| {
            let id = blob_id(body).to_string();
            bank.join(&id[..2]).join(&id[2..])
        };
        // Deliberate missing unrelated data in a disposable store does not
        // prevent read-only recovery of a different exact component.
        fs::remove_file(locate(&unrelated)).unwrap();
        assert!(
            remote
                .clone_project(project_id, &main, &root.join("full-fails"), &main)
                .is_err()
        );
        let into = root.join("component-only");
        let receipt = remote
            .clone_project_component_at(project_id, &main, "app", Some(selected), &into)
            .unwrap();
        assert_eq!(receipt.snapshot, selected.to_string());
        assert_eq!(receipt.repository, app_id);
        assert_eq!(receipt.commit, exact.id.to_string());
        assert_eq!(receipt.tree, exact.commit.root.to_string());
        assert!(receipt.object_bytes < 4096, "{receipt:?}");
        let native = Repository::open(&into).unwrap();
        assert_eq!(native.info().id, app_id);
        assert_eq!(native.read_branch(&main).unwrap(), Some(exact.id));
        assert_eq!(
            native
                .inspect_revision(&Revision::Commit(old_app))
                .unwrap()
                .id,
            old_app
        );
        assert_eq!(native.verify(true).unwrap().objects.commits, 2);
        let work = root.join("component-files");
        native.materialize(&Revision::Current, &work).unwrap();
        assert_eq!(fs::read(work.join("f")).unwrap(), b"current application");

        let packed_into = root.join("packed-component-only");
        let options = |byte_budget| crate::local_remote::ComponentCloneOptions {
            byte_budget: Some(byte_budget),
            packed: true,
        };
        let error = remote
            .clone_project_component_with_options(
                project_id,
                &main,
                "app",
                Some(selected),
                &packed_into,
                options(receipt.object_bytes - 1),
            )
            .unwrap_err();
        assert!(error.to_string().contains("byte budget"));
        assert!(!packed_into.exists());
        let packed = remote
            .clone_project_component_with_options(
                project_id,
                &main,
                "app",
                Some(selected),
                &packed_into,
                options(receipt.object_bytes),
            )
            .unwrap();
        assert_eq!(packed.repository, receipt.repository);
        assert_eq!(packed.tree, receipt.tree);
        assert_eq!(packed.commit, receipt.commit);
        assert_eq!(packed.object_bytes, receipt.object_bytes);
        assert_eq!(packed.objects, receipt.objects);
        assert!(packed.packed_storage.unwrap().minimum_repository_schema > 1);
        let packed_repo = Repository::open(&packed_into).unwrap();
        assert_eq!(packed_repo.info().id, app_id);
        assert_eq!(packed_repo.verify(true).unwrap().objects.commits, 2);
        let packed_work = root.join("packed-component-files");
        packed_repo
            .materialize(&Revision::Current, &packed_work)
            .unwrap();
        assert_eq!(
            fs::read(packed_work.join("f")).unwrap(),
            b"current application"
        );

        fs::remove_file(locate(b"older application")).unwrap();
        let sparse = root.join("selected-files");
        let exported = remote
            .export_project_paths_at(project_id, &main, "app", &paths, Some(selected), &sparse)
            .unwrap();
        assert_eq!(exported.snapshot, selected.to_string());
        assert_eq!(exported.materialized.commit, exact.id.to_string());
        assert_eq!(exported.materialized.files, 1);
        assert_eq!(fs::read(sparse.join("f")).unwrap(), b"current application");
        assert!(!sparse.join(".ravel").exists());

        fs::remove_file(locate(b"current application")).unwrap();
        let sparse_damaged = root.join("selected-file-missing");
        assert!(
            remote
                .export_project_paths(project_id, &main, "app", &paths, &sparse_damaged)
                .is_err()
        );
        assert!(!sparse_damaged.exists());
        assert!(
            remote
                .export_project_paths(project_id, &main, "app", &paths, &sparse)
                .is_err()
        );
        assert_eq!(fs::read(sparse.join("f")).unwrap(), b"current application");
        let damaged = root.join("corrupt-component");
        assert!(
            remote
                .clone_project_component(project_id, &main, "app", &damaged)
                .is_err()
        );
        assert!(Repository::open(&damaged).is_err());
        assert_eq!(
            remote.project_refs(project_id).unwrap()[0].snapshot,
            selected.to_string()
        );
    }

    #[test]
    fn filesystem_project_exact_refs_restore_both_independent_components() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let (project, app, lib) = fixture(root);
        let id = project.info().id;
        let remote_path = root.join("remote");
        let remote = LocalRemote::initialize(&remote_path).unwrap();
        assert!(remote.project_refs(id).unwrap().is_empty());
        let main: BranchName = "main".parse().unwrap();
        let deploy = "preview/current".parse().unwrap();
        let backup = "preview/backup".parse().unwrap();
        let recovered = "recovered".parse().unwrap();
        let old = snapshot(&project, &main, None, false);
        let out = remote
            .push_project(&project, &SnapshotSelector::Id(old), &deploy, None)
            .unwrap();
        assert_eq!(out.project, id);
        assert_eq!(out.snapshot, old.to_string());
        assert_eq!(out.repositories, 2);
        commit(&app, b"newer application");
        let new = snapshot(&project, &main, Some(old), true);
        let other = snapshot(&project, &"other".parse().unwrap(), None, true);
        assert!(
            remote
                .push_project(&project, &SnapshotSelector::Id(new), &deploy, None)
                .is_err()
        );
        assert!(
            remote
                .push_project(&project, &SnapshotSelector::Id(other), &deploy, Some(old))
                .is_err()
        );
        remote
            .push_project(&project, &SnapshotSelector::Id(new), &deploy, Some(old))
            .unwrap();
        let repeated = remote
            .push_project(&project, &SnapshotSelector::Id(new), &deploy, Some(new))
            .unwrap()
            .object_transfer
            .unwrap();
        assert_eq!(repeated.copied_records, 0);
        assert!(repeated.verified_reused_records > 0);
        remote
            .push_project(&project, &SnapshotSelector::Id(new), &backup, None)
            .unwrap();
        assert_eq!(remote.project_refs(id).unwrap().len(), 2);
        assert_eq!(remote.branches().unwrap().len(), 0);
        let store = LocalProjectStore::open(&remote_path);
        let db = store.read_connection().unwrap();
        let head = read_head(&db, id, &deploy).unwrap().unwrap();
        assert_eq!(
            head.archive,
            read_head(&db, id, &backup).unwrap().unwrap().archive
        );
        assert_eq!(
            fs::read_dir(store.root.join("object-headers"))
                .unwrap()
                .count(),
            2
        );
        drop(db);

        fs::rename(&app.info().root, root.join("offline-app")).unwrap();
        fs::rename(&lib.info().root, root.join("offline-lib")).unwrap();
        let restored = root.join("restored");
        assert!(
            remote
                .clone_project(Uuid::new_v4(), &deploy, &restored, &recovered)
                .is_err()
        );
        assert!(!restored.exists());
        let result = remote
            .clone_project(id, &deploy, &restored, &recovered)
            .unwrap();
        assert_eq!(result.snapshot, new.to_string());
        let fresh = Project::open(&restored).unwrap();
        assert_eq!(fresh.info().id, id);
        assert_eq!(fresh.snapshot_ref(&recovered).unwrap(), Some(new));
        for (snapshot_id, dir, app_bytes) in [
            (
                old,
                root.join("first-view"),
                b"older application".as_slice(),
            ),
            (
                new,
                root.join("second-view"),
                b"newer application".as_slice(),
            ),
        ] {
            fresh
                .materialize_snapshot(&SnapshotSelector::Id(snapshot_id), &dir)
                .unwrap();
            assert_eq!(fs::read(dir.join("app/f")).unwrap(), app_bytes);
            assert_eq!(fs::read(dir.join("lib/f")).unwrap(), b"unchanged library");
        }

        let selected = store
            .root
            .join("object-headers")
            .join(head.archive.to_string());
        let mut changed = fs::read(&selected).unwrap();
        *changed.last_mut().unwrap() ^= 1;
        fs::write(selected, changed).unwrap();
        let corrupt = root.join("corrupt-clone");
        assert!(
            remote
                .clone_project(id, &deploy, &corrupt, &recovered)
                .is_err()
        );
        assert!(!corrupt.exists());
    }

    #[test]
    fn local_project_cut_child() {
        let Some(project) = std::env::var_os("RAVEL_PROJECT_REMOTE_CUT_SOURCE") else {
            return;
        };
        let remote = std::env::var_os("RAVEL_PROJECT_REMOTE_CUT_TARGET").unwrap();
        let base = std::env::var("RAVEL_PROJECT_REMOTE_CUT_BASE")
            .unwrap()
            .parse()
            .unwrap();
        let project = Project::open(Path::new(&project)).unwrap();
        let main: BranchName = "main".parse().unwrap();
        let store = LocalProjectStore::open(Path::new(&remote));
        store
            .push_with(
                &project,
                &SnapshotSelector::Ref(main.clone()),
                &main,
                Some(base),
                || {
                    std::process::exit(88);
                },
            )
            .unwrap();
        panic!("Project remote publication boundary not reached");
    }

    #[test]
    fn interrupted_archive_publish_keeps_previous_project_ref_until_retry() {
        let tmp = tempfile::tempdir().unwrap();
        let (project, app, _) = fixture(tmp.path());
        let id = project.info().id;
        let remote_root = tmp.path().join("remote");
        LocalRemote::initialize(&remote_root).unwrap();
        let store = LocalProjectStore::open(&remote_root);
        let main: BranchName = "main".parse().unwrap();
        let base = snapshot(&project, &main, None, false);
        store
            .push(&project, &SnapshotSelector::Id(base), &main, None)
            .unwrap();
        commit(&app, b"verified candidate");
        let next = snapshot(&project, &main, Some(base), true);
        let cut = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "local_project_remote::tests::local_project_cut_child",
            ])
            .env("RAVEL_PROJECT_REMOTE_CUT_SOURCE", &project.info().root)
            .env("RAVEL_PROJECT_REMOTE_CUT_TARGET", &remote_root)
            .env("RAVEL_PROJECT_REMOTE_CUT_BASE", base.to_string())
            .status()
            .unwrap();
        assert_eq!(cut.code(), Some(88));
        assert_eq!(store.list(id).unwrap()[0].snapshot, base.to_string());
        let restored = tmp.path().join("old-valid");
        assert_eq!(
            store
                .clone_to(id, &main, &main, None, &restored)
                .unwrap()
                .snapshot,
            base.to_string()
        );
        let retry = store
            .push(&project, &SnapshotSelector::Id(next), &main, Some(base))
            .unwrap()
            .object_transfer
            .unwrap();
        assert_eq!(retry.copied_records, 0);
        assert!(retry.verified_reused_records > 0);
        assert_eq!(store.list(id).unwrap()[0].snapshot, next.to_string());
        let restored = tmp.path().join("new-valid");
        assert_eq!(
            store
                .clone_to(id, &main, &main, None, &restored)
                .unwrap()
                .snapshot,
            next.to_string()
        );
    }
    #[test]
    fn filesystem_project_publication_refuses_a_competing_exact_winner() {
        let tmp = tempfile::tempdir().unwrap();
        let (project, app, _) = fixture(tmp.path());
        let id = project.info().id;
        let remote_root = tmp.path().join("remote");
        LocalRemote::initialize(&remote_root).unwrap();
        let store = LocalProjectStore::open(&remote_root);
        let main: BranchName = "main".parse().unwrap();
        let base = snapshot(&project, &main, None, false);
        store
            .push(&project, &SnapshotSelector::Id(base), &main, None)
            .unwrap();
        commit(&app, b"first exact candidate");
        let first = snapshot(&project, &main, Some(base), true);
        commit(&app, b"competing exact candidate");
        let winner = snapshot(&project, &main, Some(first), true);
        let error = store
            .push_with(
                &project,
                &SnapshotSelector::Id(first),
                &main,
                Some(base),
                || {
                    store
                        .push(&project, &SnapshotSelector::Id(winner), &main, Some(base))
                        .unwrap();
                },
            )
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        assert_eq!(store.list(id).unwrap()[0].snapshot, winner.to_string());
        let restored = tmp.path().join("winning-archive");
        assert_eq!(
            store
                .clone_to(id, &main, &main, None, &restored)
                .unwrap()
                .snapshot,
            winner.to_string()
        );
    }
    #[test]
    fn object_bank_reuses_shared_payloads_and_refuses_bad_retained_content() {
        let tmp = tempfile::tempdir().unwrap();
        let (project, app, lib) = fixture(tmp.path());
        let id = project.info().id;
        let shared = vec![61; 4 * 1024 * 1024];
        commit(&app, &shared);
        commit(&lib, &shared);
        let root = tmp.path().join("remote");
        LocalRemote::initialize(&root).unwrap();
        let store = LocalProjectStore::open(&root);
        let main: BranchName = "main".parse().unwrap();
        let base = snapshot(&project, &main, None, false);
        let first = store
            .push(&project, &SnapshotSelector::Id(base), &main, None)
            .unwrap();
        let proof = first.object_transfer.unwrap();
        assert!(proof.copied_bytes >= shared.len() as u64);
        assert!(proof.copied_bytes < (shared.len() + 8192) as u64);
        assert!(first.object_bytes >= 2 * shared.len() as u64);
        assert_eq!(proof.verified_reused_records, 0);

        commit(
            &app,
            b"one new native object rather than another full archive",
        );
        let next = snapshot(&project, &main, Some(base), true);
        let second = store
            .push(&project, &SnapshotSelector::Id(next), &main, Some(base))
            .unwrap();
        let proof = second.object_transfer.unwrap();
        assert!(proof.copied_bytes < 8192);
        assert!(proof.verified_reused_bytes >= shared.len() as u64);
        assert!(proof.copied_records > 0 && proof.verified_reused_records > 0);
        let good = tmp.path().join("before-wrong-content");
        store.clone_to(id, &main, &main, None, &good).unwrap();

        let hex = blob_id(&shared).to_string();
        let bank_blob = store
            .root
            .join("object-bank/objects")
            .join(&hex[..2])
            .join(&hex[2..]);
        let mut damaged = fs::read(&bank_blob).unwrap();
        *damaged.last_mut().unwrap() ^= 1;
        fs::write(&bank_blob, damaged).unwrap();
        commit(&app, b"another exact descendant");
        let later = snapshot(&project, &main, Some(next), true);
        assert!(
            store
                .push(&project, &SnapshotSelector::Id(later), &main, Some(next))
                .is_err()
        );
        assert_eq!(store.list(id).unwrap()[0].snapshot, next.to_string());
        let rejected = tmp.path().join("wrong-content");
        assert!(store.clone_to(id, &main, &main, None, &rejected).is_err());
        assert!(!rejected.join(".ravel-project/READY").exists());
        assert!(Project::open(&rejected).is_err());
    }

    #[test]
    fn legacy_full_archive_ref_restores_and_migrates_without_changing_snapshot_identity() {
        let tmp = tempfile::tempdir().unwrap();
        let (project, _, _) = fixture(tmp.path());
        let id = project.info().id;
        let main: BranchName = "main".parse().unwrap();
        let snapshot = snapshot(&project, &main, None, false);
        let root = tmp.path().join("remote");
        LocalRemote::initialize(&root).unwrap();
        let store = LocalProjectStore::open(&root);
        let archives = store.root.join("archives");
        ensure_directory(&store.root).unwrap();
        ensure_directory(&archives).unwrap();
        let bundle = archives.join("fixture.bundle");
        project
            .write_snapshot_bundle(&SnapshotSelector::Id(snapshot), &bundle)
            .unwrap();
        let archive = digest(&mut ordinary_file(&bundle).unwrap()).unwrap();
        let keyed = archives.join(archive.to_string());
        fs::rename(bundle, &keyed).unwrap();
        let legacy = database(&store.root, true).unwrap();
        legacy
            .execute_batch(
                "CREATE TABLE project_refs(
               project BLOB NOT NULL CHECK(length(project)=16),
               name TEXT NOT NULL CHECK(length(name) BETWEEN 1 AND 255),
               snapshot BLOB NOT NULL CHECK(length(snapshot)=32),
               archive BLOB NOT NULL CHECK(length(archive)=32),
               generation BLOB NOT NULL CHECK(length(generation)=16),
               PRIMARY KEY(project,name)
             ) WITHOUT ROWID, STRICT;
             PRAGMA user_version=1;",
            )
            .unwrap();
        legacy
            .execute(
                "INSERT INTO project_refs VALUES(?1,?2,?3,?4,?5)",
                params![
                    id.as_bytes().as_slice(),
                    main.as_str(),
                    &snapshot.0[..],
                    &archive.0[..],
                    Uuid::new_v4().as_bytes().as_slice()
                ],
            )
            .unwrap();
        let old = read_head(&legacy, id, &main).unwrap().unwrap();
        assert_eq!(old.storage, Storage::WholeArchive);
        drop(legacy);
        let old_location = tmp.path().join("old-clone");
        let different = ObjectId([41; 32]);
        assert_ne!(different, snapshot);
        let mismatch = store
            .clone_to(id, &main, &main, Some(different), &old_location)
            .unwrap_err();
        assert_eq!(mismatch.kind(), io::ErrorKind::WouldBlock);
        assert!(!old_location.exists());
        assert_eq!(
            store
                .clone_to(id, &main, &main, Some(snapshot), &old_location)
                .unwrap()
                .snapshot,
            snapshot.to_string()
        );
        let migration = store
            .push(
                &project,
                &SnapshotSelector::Id(snapshot),
                &main,
                Some(snapshot),
            )
            .unwrap();
        assert_eq!(migration.snapshot, snapshot.to_string());
        assert!(migration.object_transfer.unwrap().copied_records > 0);
        let upgraded = store.read_connection().unwrap();
        let moved = read_head(&upgraded, id, &main).unwrap().unwrap();
        assert_eq!(moved.storage, Storage::ObjectBank);
        assert_eq!(moved.snapshot, old.snapshot);
        assert_ne!(moved.generation, old.generation);
        assert!(keyed.is_file());
        let new_location = tmp.path().join("new-clone");
        assert_eq!(
            store
                .clone_to(id, &main, &main, Some(snapshot), &new_location)
                .unwrap()
                .snapshot,
            snapshot.to_string()
        );
    }
}
