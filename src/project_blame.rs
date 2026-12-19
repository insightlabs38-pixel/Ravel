//! Line provenance in immutable composed Snapshot history, not native DAG ancestry.
use crate::{
    blame::{Lineage, validate_limit},
    format::Mode,
    history::load_commit,
    object::ObjectId,
    path::RepoPath,
    project::Project,
    repository::Repository,
    restore::tree_entry,
    snapshot_identity::{Pin, Snapshot},
    snapshots::{SnapshotSelector, SnapshotTrace, bound_repository},
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, btree_map::Entry},
    io,
};
use uuid::Uuid;

const SNAPSHOT_PIN_BUDGET: usize = 65_536;

#[derive(Debug, Serialize)]
pub struct SnapshotBlame {
    pub project: Uuid,
    pub snapshot: String,
    pub path: String,
    pub inspected_snapshots: usize,
    pub complete: bool,
    pub boundary: Option<&'static str>,
    pub lines: Vec<SnapshotLine>,
}

#[derive(Debug, Serialize)]
pub struct SnapshotLine {
    pub line: usize,
    pub text: String,
    pub origin: Option<SnapshotOrigin>,
}

#[derive(Debug, Serialize)]
pub struct SnapshotOrigin {
    pub snapshot: String,
    pub line: usize,
}

impl Project {
    pub fn blame_snapshot(
        &self,
        source: &SnapshotSelector,
        path: &RepoPath,
        limit: usize,
    ) -> io::Result<SnapshotBlame> {
        validate_limit(limit)?;
        self.with_snapshot_trace(source, |mut snapshot, mut trace| {
            let selected = snapshot.id;
            let mut files = Files {
                owners: BTreeMap::new(),
                previous: None,
            };
            let mut current = files
                .find(&trace, &snapshot, path)?
                .ok_or_else(|| invalid("Project blame requires an ordinary composed file"))?;
            let mut lineage = Lineage::new(
                files
                    .content(current)?
                    .ok_or_else(|| invalid("Project blame input exceeds its text byte limit"))?,
            )?;
            let mut inspected = 1;
            let mut pins_seen = snapshot.pins.len();
            let boundary = loop {
                if lineage.is_resolved() {
                    break None;
                }
                let Some(parent) = snapshot.parents.first().copied() else {
                    lineage.birth(snapshot.id, None);
                    break None;
                };
                if inspected == limit {
                    break Some("Snapshot history limit reached");
                }
                let Some(older) = trace.get(parent)? else {
                    break Some("historical Snapshot unavailable");
                };
                inspected += 1;
                pins_seen += older.pins.len();
                if pins_seen > SNAPSHOT_PIN_BUDGET {
                    break Some("Snapshot pin work limit reached");
                }
                let previous = match files.find(&trace, &older, path) {
                    Ok(value) => value,
                    Err(error) if unavailable(&error) => {
                        break Some("historical repository or tree unavailable");
                    }
                    Err(error) => return Err(error),
                };
                let Some(previous) = previous else {
                    lineage.birth(snapshot.id, None);
                    break None;
                };
                let update = if previous.id != current.id {
                    match files.content(previous) {
                        Ok(Some(bytes)) => lineage.advance(bytes, snapshot.id, None),
                        Ok(None) => Err("historical file exceeds the text byte limit"),
                        Err(error) if unavailable(&error) => Err("historical Blob unavailable"),
                        Err(error) => return Err(error),
                    }
                } else if previous.pool != current.pool {
                    // Equal logical names in independent physical pools still
                    // require verification of the other copy.
                    match files
                        .member(previous.owner)?
                        .pool()
                        .verify_blob(previous.id)
                    {
                        Ok(()) => Ok(()),
                        Err(error) if unavailable(&error) => Err("historical Blob unavailable"),
                        Err(error) => return Err(error),
                    }
                } else {
                    Ok(())
                };
                if let Err(reason) = update {
                    break Some(reason);
                }
                current = previous;
                snapshot = older;
            };
            Ok(SnapshotBlame {
                project: self.info().id,
                snapshot: selected.to_string(),
                path: path.as_str().into(),
                inspected_snapshots: inspected,
                complete: boundary.is_none(),
                boundary,
                lines: lineage
                    .rows
                    .into_iter()
                    .map(|row| SnapshotLine {
                        line: row.line,
                        text: row.text,
                        origin: row.origin.map(|origin| SnapshotOrigin {
                            snapshot: origin.id.to_string(),
                            line: origin.line,
                        }),
                    })
                    .collect(),
            })
        })
    }
}

type Owner = (Uuid, Uuid);

#[derive(Clone, Copy)]
struct PinnedBlob {
    owner: Owner,
    pool: Uuid,
    id: ObjectId,
}
struct Files {
    owners: BTreeMap<Owner, Repository>,
    // Each invocation examines only one literal composed path.
    previous: Option<(Pin, String, Option<PinnedBlob>)>,
}

impl Files {
    fn find(
        &mut self,
        trace: &SnapshotTrace<'_>,
        snapshot: &Snapshot,
        path: &RepoPath,
    ) -> io::Result<Option<PinnedBlob>> {
        let manifest = trace.manifest(snapshot.manifest)?;
        let Some((pin, relative)) = manifest
            .manifest
            .components
            .iter()
            .zip(&snapshot.pins)
            .find_map(|(component, pin)| {
                path.as_str()
                    .strip_prefix(&component.mount)
                    .and_then(|tail| tail.strip_prefix('/'))
                    .map(|p| (*pin, p))
            })
        else {
            return Ok(None);
        };
        if let Some((old, name, cached)) = self.previous.as_ref() {
            if *old == pin && name == relative {
                return Ok(*cached);
            }
        }
        let owner = (pin.component, pin.repository);
        let repo = match self.owners.entry(owner) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(bound_repository(
                trace.bindings(),
                pin.component,
                pin.repository,
            )?),
        };
        if load_commit(repo, pin.commit)?.root != pin.tree {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Project blame pin does not match its tree",
            ));
        }
        let relative: RepoPath = relative.parse().map_err(io::Error::other)?;
        let found = tree_entry(repo, pin.tree, &relative)?
            .filter(|(mode, _)| matches!(mode, Mode::File | Mode::Executable))
            .map(|(_, id)| PinnedBlob {
                owner,
                pool: repo.info().pool_id,
                id,
            });
        self.previous = Some((pin, relative.as_str().to_owned(), found));
        Ok(found)
    }

    fn member(&self, owner: Owner) -> io::Result<&Repository> {
        self.owners
            .get(&owner)
            .ok_or_else(|| io::Error::other("Project blame source is not bound"))
    }

    fn content(&self, blob: PinnedBlob) -> io::Result<Option<Vec<u8>>> {
        self.member(blob.owner)?.content(blob.id)
    }
}

fn unavailable(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::NotFound
}

fn invalid(why: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, why)
}
