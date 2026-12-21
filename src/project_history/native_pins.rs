//! Query-scoped native Commit ancestry proofs. Positive answers need a
//! verified parent route; negative ones require the examined closure.
use crate::{
    history::load_commit, object::ObjectId, repository::Repository, snapshot_identity::Pin,
    snapshots::bound_repository,
};
use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    io,
    path::PathBuf,
};
use uuid::Uuid;

pub(super) fn component_pin(
    snapshot: &crate::snapshot_identity::Snapshot,
    manifest: &crate::project::ManifestVersion,
    selector: &str,
) -> Option<Pin> {
    let requested = Uuid::parse_str(selector).ok();
    manifest
        .manifest
        .components
        .iter()
        .find(|entry| requested.map_or_else(|| entry.name == selector, |id| id == entry.id))
        .and_then(|component| {
            snapshot
                .pins
                .iter()
                .find(|pin| pin.component == component.id)
        })
        .copied()
}

/// Repository-wide queries can start from any recorded binding. A
/// component-scoped query must use precisely that historical owner.
pub(super) fn bound_component(
    bindings: &BTreeMap<Uuid, (Uuid, PathBuf)>,
    component: Option<Uuid>,
    repository: Uuid,
) -> io::Result<Uuid> {
    bindings
        .iter()
        .find(|(id, (bound, _))| *bound == repository && component.is_none_or(|c| c == **id))
        .map(|(id, _)| *id)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "native repository is not bound to the requested Project owner",
            )
        })
}

type Owner = (Uuid, Uuid);
type Bindings = BTreeMap<Uuid, (Uuid, PathBuf)>;
type Proofs = BTreeMap<ObjectId, Proof>;

#[derive(Clone, Copy)]
struct Proof {
    tree: ObjectId,
    contains: bool,
}

struct Frame {
    id: ObjectId,
    tree: ObjectId,
    parents: Vec<ObjectId>,
    next: usize,
}

pub(super) struct PinAncestry<'a> {
    bindings: &'a Bindings,
    repos: BTreeMap<Owner, Repository>,
    proofs: BTreeMap<(Owner, ObjectId), Proofs>,
}

impl<'a> PinAncestry<'a> {
    pub(super) fn new(bindings: &'a Bindings) -> Self {
        Self {
            bindings,
            repos: BTreeMap::new(),
            proofs: BTreeMap::new(),
        }
    }

    pub(super) fn verify_bound_targets(
        &mut self,
        component: Option<Uuid>,
        repository: Uuid,
        target: ObjectId,
        fix: Option<ObjectId>,
    ) -> io::Result<()> {
        let component = bound_component(self.bindings, component, repository)?;
        let repo = match self.repos.entry((component, repository)) {
            Entry::Occupied(repo) => repo.into_mut(),
            Entry::Vacant(repo) => {
                repo.insert(bound_repository(self.bindings, component, repository)?)
            }
        };
        load_commit(repo, target)?;
        if let Some(fix) = fix {
            load_commit(repo, fix)?;
        }
        Ok(())
    }

    pub(super) fn contains(
        &mut self,
        pin: Pin,
        wanted: ObjectId,
        budget: usize,
    ) -> io::Result<(bool, usize)> {
        let (resolved, contains, work) =
            self.contains_commit(pin.component, pin.repository, pin.commit, wanted, budget)?;
        if resolved.tree != pin.tree {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "native Commit Tree does not match the published component pin",
            ));
        }
        Ok((contains, work))
    }

    pub(super) fn contains_commit(
        &mut self,
        component: Uuid,
        repository: Uuid,
        commit: ObjectId,
        wanted: ObjectId,
        budget: usize,
    ) -> io::Result<(Pin, bool, usize)> {
        let owner = (component, repository);
        let repo = match self.repos.entry(owner) {
            Entry::Occupied(repo) => repo.into_mut(),
            Entry::Vacant(repo) => {
                repo.insert(bound_repository(self.bindings, component, repository)?)
            }
        };
        let verified = self.proofs.entry((owner, wanted)).or_default();
        let mut work = Work { left: budget };
        let exact = search(repo, commit, wanted, verified, &mut work)?;
        Ok((
            Pin {
                component,
                repository,
                commit,
                tree: exact.tree,
            },
            exact.contains,
            budget - work.left,
        ))
    }
}

struct Work {
    left: usize,
}
impl Work {
    fn take(&mut self, n: usize) -> io::Result<()> {
        self.left = self.left.checked_sub(n).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "Project component ancestry exceeds the query work budget",
            )
        })?;
        Ok(())
    }
    fn frame(&mut self, repo: &Repository, id: ObjectId) -> io::Result<Frame> {
        self.take(1)?;
        let commit = load_commit(repo, id)?;
        self.take(commit.parents.len())?;
        Ok(Frame {
            id,
            tree: commit.root,
            parents: commit.parents,
            next: 0,
        })
    }
}

fn search(
    repo: &Repository,
    start: ObjectId,
    wanted: ObjectId,
    verified: &mut Proofs,
    work: &mut Work,
) -> io::Result<Proof> {
    if let Some(proof) = verified.get(&start) {
        work.take(1)?;
        return Ok(*proof);
    }
    let mut stack = vec![work.frame(repo, start)?];
    let mut active = BTreeSet::from([start]);
    while let Some(current) = stack.last_mut() {
        let outcome = if current.id == wanted {
            Some(true)
        } else if let Some(&parent) = current.parents.get(current.next) {
            match verified.get(&parent) {
                Some(proof) if proof.contains => Some(true),
                Some(_) => {
                    current.next += 1;
                    None
                }
                None => {
                    if !active.insert(parent) {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "cycle in native component Commit ancestry",
                        ));
                    }
                    stack.push(work.frame(repo, parent)?);
                    None
                }
            }
        } else {
            Some(false)
        };
        if let Some(contains) = outcome {
            let done = stack
                .pop()
                .ok_or_else(|| io::Error::other("native proof frame unexpectedly vanished"))?;
            let proof = Proof {
                tree: done.tree,
                contains,
            };
            active.remove(&done.id);
            verified.insert(done.id, proof);
            if stack.is_empty() {
                return Ok(proof);
            }
        }
    }
    Err(io::Error::other(
        "native component proof did not resolve its starting Commit",
    ))
}
