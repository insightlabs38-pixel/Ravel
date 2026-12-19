//! Bounded diagnostics over a selected, immutable Project Snapshot ancestry.
use crate::{
    format::Kind,
    history::load_commit,
    object::ObjectId,
    project::Project,
    repository::{Repository, sql_error},
    snapshot_identity::{Pin, Snapshot},
    snapshots::{SnapshotSelector, bound_repository},
    verify::{VerifiedObjects, walk},
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, btree_map::Entry},
    io,
    path::PathBuf,
};
use uuid::Uuid;

#[derive(Debug, Serialize)]
pub struct ProjectVerification {
    pub project: Uuid,
    pub snapshot: String,
    pub snapshots: usize,
    pub pins: usize,
    pub repositories: usize,
    pub objects: VerifiedObjects,
    pub deep: bool,
}

struct Native {
    repo: Repository,
    pins: Vec<(Uuid, Pin)>,
    roots: BTreeMap<ObjectId, ObjectId>,
}

impl Project {
    /// Inspect native objects and retention for one explicitly selected ancestry.
    /// No working files, repair, new refs, or runtime processes are involved.
    pub fn verify_snapshot(
        &self,
        selector: &SnapshotSelector,
        deep: bool,
    ) -> io::Result<ProjectVerification> {
        let (snapshots, _, bindings) = self.exchange_selection(selector)?;
        let head = snapshots
            .last()
            .ok_or_else(|| io::Error::other("Snapshot history is empty"))?
            .id;
        self.verify_snapshot_closure(&snapshots, &bindings, head, deep)
    }

    pub(crate) fn verify_snapshot_closure(
        &self,
        snapshots: &[Snapshot],
        bindings: &BTreeMap<Uuid, (Uuid, PathBuf)>,
        head: ObjectId,
        deep: bool,
    ) -> io::Result<ProjectVerification> {
        let project = self.info().id;
        let db = self.connection()?;
        let mut lookup = db
            .prepare("SELECT operation FROM snapshots WHERE id=?1")
            .map_err(sql_error)?;
        let mut repos = BTreeMap::<Uuid, Native>::new();
        let mut resolved = BTreeMap::new();
        let mut pins = 0;
        for snapshot in snapshots {
            if snapshot.project != project {
                return invalid("Snapshot belongs to a different Project");
            }
            let operation: String = lookup
                .query_row([&snapshot.id.0[..]], |row| row.get(0))
                .map_err(sql_error)?;
            let operation = operation.parse::<Uuid>().map_err(io::Error::other)?;
            for pin in &snapshot.pins {
                pins += 1;
                let path = match resolved.entry((pin.component, pin.repository)) {
                    Entry::Vacant(target) => {
                        let repo = bound_repository(bindings, pin.component, pin.repository)?;
                        let path = repo.info().root.clone();
                        if repos.len() >= 1024 && !repos.contains_key(&pin.repository) {
                            return invalid("Project verification exceeds 1024 repositories");
                        }
                        repos.entry(pin.repository).or_insert_with(|| Native {
                            repo,
                            pins: Vec::new(),
                            roots: BTreeMap::new(),
                        });
                        target.insert(path)
                    }
                    Entry::Occupied(target) => target.into_mut(),
                };
                let native = repos.get_mut(&pin.repository).unwrap();
                if *path != native.repo.info().root {
                    return invalid("Project binds one repository identity to different roots");
                }
                match native.roots.entry(pin.commit) {
                    Entry::Vacant(slot) => {
                        slot.insert(pin.tree);
                    }
                    Entry::Occupied(slot) if *slot.get() == pin.tree => {}
                    Entry::Occupied(_) => {
                        return invalid("Project pins disagree on one commit's tree");
                    }
                }
                native.pins.push((operation, *pin));
            }
        }
        let mut objects = VerifiedObjects::default();
        for native in repos.values() {
            native.repo.verify_project_pin_rows(project, &native.pins)?;
            for (&id, &tree) in &native.roots {
                if load_commit(&native.repo, id)?.root != tree {
                    return invalid("Project Snapshot pin does not match its native commit tree");
                }
            }
            let checked = walk(
                &native.repo,
                native.roots.keys().map(|id| (Kind::Commit, *id)).collect(),
                deep,
            )?;
            objects.commits += checked.commits;
            objects.trees += checked.trees;
            objects.blobs += checked.blobs;
            if objects.commits + objects.trees + objects.blobs > 1_000_000 {
                return invalid("Project verification exceeds its combined object budget");
            }
        }
        Ok(ProjectVerification {
            project,
            snapshot: head.to_string(),
            snapshots: snapshots.len(),
            pins,
            repositories: repos.len(),
            objects,
            deep,
        })
    }
}

fn invalid<T>(message: &str) -> io::Result<T> {
    Err(io::Error::new(io::ErrorKind::InvalidData, message))
}
