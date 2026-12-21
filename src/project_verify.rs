//! Bounded diagnostics over a selected, immutable Project Snapshot ancestry.
use crate::{
    object::ObjectId,
    project::Project,
    repository::{Repository, sql_error},
    snapshot_identity::{Pin, Snapshot},
    snapshots::{SnapshotSelector, bound_repository},
    verify::{VerifiedObjects, walk_project_pins},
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

#[derive(Debug, Serialize)]
pub struct ProjectRefVerification {
    pub project: Uuid,
    pub refs: BTreeMap<String, String>,
    pub snapshots: usize,
    pub pins: usize,
    pub repositories: usize,
    pub objects: VerifiedObjects,
    pub deep: bool,
}

#[derive(Debug, Serialize)]
pub struct ProjectPoolStorage {
    pub project: Uuid,
    pub snapshot: String,
    pub scope: &'static str,
    pub advisory: bool,
    pub complete: bool,
    pub pools: Vec<ObservedPool>,
    pub unavailable: Vec<UnavailablePool>,
}

#[derive(Debug, Serialize)]
pub struct ObservedPool {
    pub pool: Uuid,
    pub components: Vec<StorageComponent>,
    pub storage: crate::pool::BoundStorageObservation,
}

#[derive(Debug, Serialize)]
pub struct StorageComponent {
    pub component: Uuid,
    pub repository: Uuid,
    pub name: String,
}

#[derive(Debug, Serialize)]
pub struct UnavailablePool {
    pub component: StorageComponent,
    pub reason: String,
}

struct PoolObservationGroup {
    native: Repository,
    owners: Vec<StorageComponent>,
}

struct Native {
    repo: Repository,
    pins: Vec<(Uuid, Pin)>,
    roots: BTreeMap<ObjectId, ObjectId>,
}

impl Project {
    /// Inspect each physical pool bound to a selected published Snapshot
    /// once. No union of reachable objects or reclamation authority is implied.
    pub fn observe_snapshot_storage(
        &self,
        selector: &SnapshotSelector,
    ) -> io::Result<ProjectPoolStorage> {
        let (snapshot, manifest, locations) =
            self.with_snapshot_trace(selector, |snapshot, trace| {
                let manifest = trace.manifest(snapshot.manifest)?.manifest.clone();
                Ok((snapshot, manifest, trace.bindings().clone()))
            })?;
        let mut groups =
            std::collections::HashMap::<same_file::Handle, PoolObservationGroup>::new();
        let mut unavailable = Vec::new();
        let components: BTreeMap<_, _> = manifest
            .components
            .iter()
            .map(|row| (row.id, row))
            .collect();
        for pin in &snapshot.pins {
            let component = components
                .get(&pin.component)
                .ok_or_else(|| io::Error::other("missing bound storage component in manifest"))?;
            let owner = StorageComponent {
                component: pin.component,
                repository: pin.repository,
                name: component.name.clone(),
            };
            let opened = bound_repository(&locations, pin.component, pin.repository)
                .and_then(|repo| Ok((repo.pool().open_identity()?, repo)));
            let (handle, repo) = match opened {
                Ok(value) => value,
                Err(error) => {
                    unavailable.push(UnavailablePool {
                        component: owner,
                        reason: error.to_string(),
                    });
                    continue;
                }
            };
            if groups.len() >= 32 && !groups.contains_key(&handle) {
                return invalid("Project storage observation exceeds 32 physical pools");
            }
            match groups.entry(handle) {
                std::collections::hash_map::Entry::Occupied(mut old) => {
                    if old.get().native.info().pool_id != repo.info().pool_id {
                        return invalid("one physical Project pool reports different identities");
                    }
                    old.get_mut().owners.push(owner);
                }
                std::collections::hash_map::Entry::Vacant(free) => {
                    free.insert(PoolObservationGroup {
                        native: repo,
                        owners: vec![owner],
                    });
                }
            }
        }
        let mut pools = Vec::with_capacity(groups.len());
        for (identity, mut group) in groups {
            group.owners.sort_unstable_by(|a, b| a.name.cmp(&b.name));
            let pool = group.native.pool();
            let checked = (|| {
                if pool.open_identity()? != identity {
                    return invalid("physical pool changed before Project storage observation");
                }
                let seen = pool.observe_bound_storage()?;
                if pool.open_identity()? != identity {
                    return invalid("physical pool changed during Project storage observation");
                }
                Ok(seen)
            })();
            match checked {
                Ok(storage) => pools.push(ObservedPool {
                    pool: group.native.info().pool_id,
                    components: group.owners,
                    storage,
                }),
                Err(error) => {
                    let reason = error.to_string();
                    unavailable.extend(group.owners.into_iter().map(|component| UnavailablePool {
                        component,
                        reason: reason.clone(),
                    }));
                }
            }
        }
        pools.sort_unstable_by(|a, b| a.components[0].name.cmp(&b.components[0].name));
        unavailable.sort_unstable_by(|a, b| a.component.name.cmp(&b.component.name));
        Ok(ProjectPoolStorage {
            project: snapshot.project,
            snapshot: snapshot.id.to_string(),
            scope: "published_snapshot_bound_pools",
            advisory: true,
            complete: unavailable.is_empty(),
            pools,
            unavailable,
        })
    }

    /// Inspect native objects and retention for one explicitly selected ancestry.
    /// No working files, repair, new refs, or runtime processes are involved.
    pub fn verify_snapshot(
        &self,
        selector: &SnapshotSelector,
        deep: bool,
    ) -> io::Result<ProjectVerification> {
        self.verify_snapshot_with_object_budget(selector, deep, None)
    }

    pub fn verify_snapshot_with_object_budget(
        &self,
        selector: &SnapshotSelector,
        deep: bool,
        object_budget: Option<usize>,
    ) -> io::Result<ProjectVerification> {
        let budget = crate::verify::graph_budget(object_budget)?;
        let (snapshots, _, bindings) = self.exchange_selection(selector)?;
        let head = snapshots
            .last()
            .ok_or_else(|| io::Error::other("Snapshot history is empty"))?
            .id;
        self.verify_snapshot_closure(&snapshots, &bindings, head, deep, budget)
    }

    /// Verify the union of every published Project ref, visiting shared ancestry once.
    pub fn verify_published_refs(&self, deep: bool) -> io::Result<ProjectRefVerification> {
        self.verify_published_refs_with_object_budget(deep, None)
    }

    pub fn verify_published_refs_with_object_budget(
        &self,
        deep: bool,
        object_budget: Option<usize>,
    ) -> io::Result<ProjectRefVerification> {
        let budget = crate::verify::graph_budget(object_budget)?;
        let (refs, (snapshots, _, bindings)) = self.exchange_ref_selection()?;
        let anchor = refs
            .first()
            .ok_or_else(|| io::Error::other("no published Project refs"))?
            .1;
        let verified = self.verify_snapshot_closure(&snapshots, &bindings, anchor, deep, budget)?;
        Ok(ProjectRefVerification {
            project: verified.project,
            refs: refs
                .into_iter()
                .map(|(name, id)| (name.as_str().to_owned(), id.to_string()))
                .collect(),
            snapshots: verified.snapshots,
            pins: verified.pins,
            repositories: verified.repositories,
            objects: verified.objects,
            deep: verified.deep,
        })
    }

    fn verify_snapshot_closure(
        &self,
        snapshots: &[Snapshot],
        bindings: &BTreeMap<Uuid, (Uuid, PathBuf)>,
        head: ObjectId,
        deep: bool,
        object_budget: usize,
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
        let mut remaining = object_budget;
        for native in repos.values() {
            if remaining == 0 {
                return invalid("Project verification exceeds its combined object budget");
            }
            native.repo.verify_project_pin_rows(project, &native.pins)?;
            let checked = walk_project_pins(
                &native.repo,
                &native.roots,
                deep,
                remaining,
                object_budget,
            )
            .map_err(|error| {
                if crate::verify::is_walk_budget(&error) {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("Project verification exceeds its combined object budget: {error}"),
                    )
                } else {
                    error
                }
            })?;
            remaining = remaining
                .checked_sub(checked.commits + checked.trees + checked.blobs)
                .ok_or_else(|| {
                    io::Error::other("Project verification exceeds its combined object budget")
                })?;
            objects.commits += checked.commits;
            objects.trees += checked.trees;
            objects.blobs += checked.blobs;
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
