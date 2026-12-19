//! Verified filesystem Project archives with independent named ref authority.
//! The containing remote directory's filesystem permissions own the trust boundary.
use crate::{
    bundle::MAX_BYTES,
    object::ObjectId,
    pool::copy_hashed,
    project::Project,
    project_exchange::{ProjectExchangeReceipt, restore_bound_snapshot_file},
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
        self.push_with(project, source, branch, expected, || {})
    }

    fn push_with(
        &self,
        project: &Project,
        source: &SnapshotSelector,
        branch: &BranchName,
        expected: Option<ObjectId>,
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

        let archives = self.root.join("archives");
        let scratch = tempfile::Builder::new()
            .prefix(".project-transfer-")
            .tempdir_in(&archives)?;
        let output = scratch.path().join("full.bundle");
        let receipt = project.write_snapshot_bundle(&SnapshotSelector::Id(target), &output)?;
        if receipt.project != project_id || receipt.snapshot != target.to_string() {
            return Err(invalid(
                "Project archive receipt differs from pinned selection",
            ));
        }
        let digest = digest(&mut ordinary_file(&output)?)?;
        let key = archives.join(digest.to_string());
        if let Some(same) = old.filter(|head| head.snapshot == target) {
            if same.archive != digest {
                return Err(invalid(
                    "retained Project archive differs from pinned Snapshot",
                ));
            }
            verify_archive(&key, digest)?;
        } else {
            match fs::hard_link(&output, &key) {
                Ok(()) => (),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    verify_archive(&key, digest)?;
                }
                Err(error) => return Err(error),
            }
            sync_directory(&archives)?;
        }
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
        if old.is_none_or(|head| head.snapshot != target) {
            tx.execute(
                "INSERT INTO project_refs(project,name,snapshot,archive,generation)
                 VALUES(?1,?2,?3,?4,?5)
                 ON CONFLICT(project,name) DO UPDATE
                 SET snapshot=excluded.snapshot,archive=excluded.archive,generation=excluded.generation",
                params![
                    project_id.as_bytes().as_slice(), branch.as_str(), &target.0[..],
                    &digest.0[..], Uuid::new_v4().as_bytes().as_slice(),
                ],
            ).map_err(sql_error)?;
        }
        tx.commit().map_err(sql_error)?;
        Ok(receipt)
    }

    pub(crate) fn clone_to(
        &self,
        project: Uuid,
        branch: &BranchName,
        reference: &BranchName,
        into: &Path,
    ) -> io::Result<ProjectExchangeReceipt> {
        let db = self.read_connection()?;
        let selected = read_head(&db, project, branch)?
            .ok_or_else(|| missing("filesystem Project ref does not exist"))?;
        let archive = self
            .root
            .join("archives")
            .join(selected.archive.to_string());
        let file = verify_archive(&archive, selected.archive)?;
        restore_bound_snapshot_file(file, into, reference, project, selected.snapshot)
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
        let version = tx
            .query_row("PRAGMA user_version", [], |row| row.get::<_, u32>(0))
            .map_err(sql_error)?;
        if version == 0 {
            tx.execute_batch(
                "CREATE TABLE project_refs (
                    project BLOB NOT NULL CHECK(length(project)=16),
                    name TEXT NOT NULL CHECK(length(name) BETWEEN 1 AND 255),
                    snapshot BLOB NOT NULL CHECK(length(snapshot)=32),
                    archive BLOB NOT NULL CHECK(length(archive)=32),
                    generation BLOB NOT NULL CHECK(length(generation)=16),
                    PRIMARY KEY(project,name)
                 ) WITHOUT ROWID, STRICT;
                 PRAGMA user_version=1;",
            )
            .map_err(sql_error)?;
        } else if version != 1 {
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
        let db = database(&self.root, false)?;
        let version = db
            .query_row("PRAGMA user_version", [], |row| row.get::<_, u32>(0))
            .map_err(sql_error)?;
        if version != 1 {
            return Err(invalid("unsupported filesystem Project remote schema"));
        }
        Ok(db)
    }
}

fn read_head(db: &Connection, project: Uuid, branch: &BranchName) -> io::Result<Option<Head>> {
    db.query_row(
        "SELECT snapshot,archive,generation FROM project_refs WHERE project=?1 AND name=?2",
        params![project.as_bytes().as_slice(), branch.as_str()],
        |row| {
            Ok((
                row.get::<_, Vec<u8>>(0)?,
                row.get::<_, Vec<u8>>(1)?,
                row.get::<_, Vec<u8>>(2)?,
            ))
        },
    )
    .optional()
    .map_err(sql_error)?
    .map(|(snapshot, archive, generation)| {
        let generation = Uuid::from_slice(&generation).map_err(io::Error::other)?;
        if generation.is_nil() {
            return Err(invalid("invalid filesystem Project ref generation"));
        }
        Ok(Head {
            snapshot: decode_id(snapshot)?,
            archive: decode_id(archive)?,
            generation,
        })
    })
    .transpose()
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
            bytes.to_vec(),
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
        remote
            .push_project(&project, &SnapshotSelector::Id(new), &deploy, Some(new))
            .unwrap();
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
            fs::read_dir(store.root.join("archives")).unwrap().count(),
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

        let selected = store.root.join("archives").join(head.archive.to_string());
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
                .clone_to(id, &main, &main, &restored)
                .unwrap()
                .snapshot,
            base.to_string()
        );
        store
            .push(&project, &SnapshotSelector::Id(next), &main, Some(base))
            .unwrap();
        assert_eq!(store.list(id).unwrap()[0].snapshot, next.to_string());
        let restored = tmp.path().join("new-valid");
        assert_eq!(
            store
                .clone_to(id, &main, &main, &restored)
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
                .clone_to(id, &main, &main, &restored)
                .unwrap()
                .snapshot,
            winner.to_string()
        );
    }
}
