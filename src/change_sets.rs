//! Coordinated immutable Change revision selections over a published Snapshot.
mod queue;
pub mod restack;
pub use queue::{ChangeQueuePlan, QueuePreparation};
#[cfg(unix)]
pub use queue::{
    QueuePreview, QueuePreviewReady, QueueProbe, QueueTriage, QueueTriageReport, QueueTrial,
};
pub(crate) use queue::{decode_queue_preparation, record_queue_preparation};
mod review_capsule;

pub use review_capsule::delta as review_delta;
pub use review_capsule::{
    DraftMaterialization, ReviewCapsuleReceipt, materialize_review_capsule, read_review_capsule,
};

use crate::{
    diff::DiffRow,
    history::load_commit,
    impact::Impact,
    object::ObjectId,
    path::RepoPath,
    project::{Project, bindings},
    refs::BranchName,
    repository::{Repository, sql_error},
    selector::Revision,
    snapshot_identity::Snapshot,
    snapshots::{SnapshotIntent, SnapshotSelector, bound_repository},
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Write},
};
use uuid::Uuid;

#[derive(Clone, Debug)]
pub struct ChangeSelection {
    pub change: String,
    pub revision: Option<ObjectId>,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Member {
    pub component: Uuid,
    pub repository: Uuid,
    pub change: Uuid,
    pub revision: ObjectId,
    pub old_commit: ObjectId,
    pub proposed_commit: ObjectId,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SetPhase {
    Draft,
    Prepared,
    Published,
    Aborted,
}
#[derive(Clone, Debug)]
pub struct ChangeSet {
    pub id: Uuid,
    pub selection: ObjectId,
    pub name: String,
    pub description: String,
    pub base: ObjectId,
    pub phase: SetPhase,
    pub operation: Option<Uuid>,
    pub published: Option<ObjectId>,
    pub members: Vec<Member>,
}

#[derive(Debug, Serialize)]
pub struct ChangeSetImpact {
    pub project: Uuid,
    pub name: String,
    pub selection: String,
    pub phase: SetPhase,
    pub impact: Impact,
}

#[derive(Debug, Serialize)]
pub struct ChangeSetDiff {
    pub project: Uuid,
    pub name: String,
    pub selection: String,
    pub base: String,
    pub phase: SetPhase,
    pub paths: usize,
    pub patch: bool,
    pub components: Vec<ChangeSetComponentDiff>,
}
#[derive(Debug, Serialize)]
pub struct ChangeSetComponentDiff {
    pub component: String,
    pub component_id: Uuid,
    pub mount: String,
    pub repository: Uuid,
    pub revision: String,
    pub old_commit: String,
    pub proposed_commit: String,
    pub paths: Vec<DiffRow>,
}

struct ReviewBudget(usize);

impl Write for ReviewBudget {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self
            .0
            .checked_add(bytes.len())
            .filter(|n| *n <= 32 << 20)
            .ok_or_else(|| invalid("Change Set diff exceeds its combined response budget"))?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Project {
    pub fn create_change_set(
        &self,
        name: &str,
        description: &str,
        base: &SnapshotSelector,
        selections: &BTreeMap<String, ChangeSelection>,
    ) -> io::Result<ChangeSet> {
        if !crate::project_manifest::valid_name(name)
            || name.parse::<Uuid>().is_ok()
            || description.trim().is_empty()
            || description.len() > 16 * 1024
            || description.contains('\0')
        {
            return Err(invalid("invalid Change Set name or description"));
        }
        if selections.is_empty() || selections.len() > 1024 {
            return Err(invalid("select between one and 1024 components"));
        }
        let base = self.resolve_snapshot(base)?;
        let manifest = self.snapshot_manifest(base.manifest)?;
        let locations = bindings(&self.connection()?)?;
        let mut members = Vec::new();
        for (name, choice) in selections {
            let component = manifest
                .manifest
                .components
                .iter()
                .find(|c| c.name == *name)
                .ok_or_else(|| missing("selected component not found in the base Snapshot"))?;
            let pin = base
                .pins
                .iter()
                .find(|pin| pin.component == component.id)
                .ok_or_else(|| invalid("missing base Snapshot component pin"))?;
            let repo = bound_repository(&locations, component.id, component.repository)?;
            let change = repo.change(&choice.change)?;
            let revision = match choice.revision {
                Some(id) => repo.change_revision(id)?,
                None => change.current,
            };
            if revision.change != change.id
                || revision.base != pin.commit
                || revision.proposed == pin.commit
            {
                return Err(invalid(
                    "selected revision belongs to a different Change/base or contributes no new commit",
                ));
            }
            repo.verify_commit_closure(revision.proposed)?;
            members.push(Member {
                component: component.id,
                repository: component.repository,
                change: change.id,
                revision: revision.id,
                old_commit: pin.commit,
                proposed_commit: revision.proposed,
            });
        }
        members.sort_by_key(|m| m.component);
        let id = Uuid::new_v4();
        let set = ChangeSet {
            id,
            selection: selection_digest(self.info().id, id, base.id, &members),
            name: name.into(),
            description: description.into(),
            base: base.id,
            phase: SetPhase::Draft,
            operation: None,
            published: None,
            members,
        };
        let mut db = self.connection()?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        create_schema(&tx)?;
        if tx.execute(
            "INSERT INTO change_sets(id,selection,name,description,base,phase,operation,published,member_count)
             VALUES(?1,?2,?3,?4,?5,1,NULL,NULL,?6) ON CONFLICT DO NOTHING",
            params![id.to_string(),&set.selection.0[..],name,description,&base.id.0[..],set.members.len()],
        ).map_err(sql_error)?!=1{return Err(io::Error::new(io::ErrorKind::AlreadyExists,"Change Set name already exists"));}
        {
            let mut q = tx
                .prepare("INSERT INTO change_set_members VALUES(?1,?2,?3,?4,?5,?6,?7)")
                .map_err(sql_error)?;
            for m in &set.members {
                q.execute(params![
                    id.to_string(),
                    m.component.to_string(),
                    m.repository.to_string(),
                    m.change.to_string(),
                    &m.revision.0[..],
                    &m.old_commit.0[..],
                    &m.proposed_commit.0[..]
                ])
                .map_err(sql_error)?;
            }
        }
        tx.commit().map_err(sql_error)?;
        Ok(set)
    }

    pub fn change_set(&self, selector: &str) -> io::Result<ChangeSet> {
        let mut c = self.connection()?;
        let tx = c.transaction().map_err(sql_error)?;
        read(&tx, self.info().id, selector)
    }

    pub fn change_sets(&self, limit: usize) -> io::Result<Vec<ChangeSet>> {
        if limit > 1000 {
            return Err(invalid("Change Set listing exceeds limit"));
        }
        let mut c = self.connection()?;
        let tx = c.transaction().map_err(sql_error)?;
        if version(&tx)? < 3 {
            return Ok(Vec::new());
        }
        let ids = {
            let mut q = tx
                .prepare("SELECT id FROM change_sets ORDER BY sequence DESC LIMIT ?1")
                .map_err(sql_error)?;
            q.query_map([limit], |r| r.get::<_, String>(0))
                .map_err(sql_error)?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(sql_error)?
        };
        ids.into_iter()
            .map(|selector| read(&tx, self.info().id, &selector))
            .collect()
    }

    /// Structural validation only: exact revisions, base pins and object closure.
    pub fn validate_change_set(&self, selector: &str) -> io::Result<ChangeSet> {
        let set = self.change_set(selector)?;
        let base = self
            .snapshot(set.base)?
            .ok_or_else(|| missing("Change Set base Snapshot does not exist"))?;
        let locations = bindings(&self.connection()?)?;
        for item in &set.members {
            let repo = bound_repository(&locations, item.component, item.repository)?;
            validate_member(&base, item, &repo)?;
        }
        Ok(set)
    }

    /// Review exact recorded revisions under the pinned historical mount names.
    /// Never stage files, prepare a proposal, or create CI evidence.
    pub fn diff_change_set(&self, selector: &str, patch: bool) -> io::Result<ChangeSetDiff> {
        let set = self.change_set(selector)?;
        self.diff_captured_change_set(set, patch, validate_member)
    }

    fn diff_captured_change_set(
        &self,
        set: ChangeSet,
        patch: bool,
        verify: impl Fn(&Snapshot, &Member, &Repository) -> io::Result<()>,
    ) -> io::Result<ChangeSetDiff> {
        let base = self
            .snapshot(set.base)?
            .ok_or_else(|| missing("Change Set base Snapshot does not exist"))?;
        let manifest = self.snapshot_manifest(base.manifest)?;
        let locations = bindings(&self.connection()?)?;
        let mut paths = 0;
        let mut budget = ReviewBudget(0);
        let mut components = Vec::with_capacity(set.members.len());
        for item in &set.members {
            let component = manifest
                .manifest
                .components
                .iter()
                .find(|c| c.id == item.component)
                .ok_or_else(|| invalid("Change Set component is absent from its base manifest"))?;
            let repo = bound_repository(&locations, item.component, item.repository)?;
            verify(&base, item, &repo)?;
            let mut rows = repo.diff_commit(Some(item.old_commit), item.proposed_commit, patch)?;
            paths += rows.len();
            if paths > 10_000 {
                return Err(invalid("Change Set diff exceeds 10000 changed paths"));
            }
            let mount = &component.mount;
            for row in &mut rows {
                row.path = review_path(mount, &row.path)?;
                row.prior_path = row
                    .prior_path
                    .as_deref()
                    .map(|path| review_path(mount, path))
                    .transpose()?;
            }
            let diff = ChangeSetComponentDiff {
                component: component.name.clone(),
                component_id: component.id,
                mount: mount.clone(),
                repository: item.repository,
                revision: item.revision.to_string(),
                old_commit: item.old_commit.to_string(),
                proposed_commit: item.proposed_commit.to_string(),
                paths: rows,
            };
            serde_json::to_writer(&mut budget, &diff).map_err(io::Error::other)?;
            components.push(diff);
        }
        components.sort_unstable_by(|a, b| a.mount.cmp(&b.mount));
        Ok(ChangeSetDiff {
            project: self.info().id,
            name: set.name,
            selection: set.selection.to_string(),
            base: set.base.to_string(),
            phase: set.phase,
            paths,
            patch,
            components,
        })
    }

    /// Review the task impact of the exact frozen revisions without preparing
    /// a Snapshot or using current branch tips or the working tree.
    pub fn impact_change_set(
        &self,
        selector: &str,
        component: &str,
        pipeline: &RepoPath,
    ) -> io::Result<ChangeSetImpact> {
        let set = self.change_set(selector)?;
        if set.phase == SetPhase::Aborted {
            return Err(stale("Change Set was aborted"));
        }
        let base = self
            .snapshot(set.base)?
            .ok_or_else(|| missing("Change Set base Snapshot does not exist"))?;
        let manifest = self.snapshot_manifest(base.manifest)?;
        let locations = bindings(&self.connection()?)?;
        let mut pins = base.pins.clone();
        for item in &set.members {
            let repo = bound_repository(&locations, item.component, item.repository)?;
            validate_member(&base, item, &repo)?;
            let index = pins
                .binary_search_by_key(&item.component, |pin| pin.component)
                .map_err(|_| invalid("Change Set component is absent from its base"))?;
            pins[index].commit = item.proposed_commit;
            pins[index].tree = load_commit(&repo, item.proposed_commit)?.root;
        }
        let target = Snapshot::assemble(&manifest, vec![base.id], pins)?;
        if let Some(operation) = set.operation {
            let intent = self
                .snapshot_intent(operation)?
                .ok_or_else(|| missing("Change Set Snapshot intent missing"))?;
            if intent.snapshot != target || intent.expected != Some(base.id) {
                return Err(invalid(
                    "Change Set preview differs from its recorded proposal",
                ));
            }
        }
        let plan = self.pipeline_from_snapshot(&target, component, pipeline)?;
        let impact = self.pinned_project_impact(&target, &base, &plan, component, pipeline);
        Ok(ChangeSetImpact {
            project: self.info().id,
            name: set.name,
            selection: set.selection.to_string(),
            phase: set.phase,
            impact,
        })
    }

    pub fn prepare_change_set(
        &self,
        selector: &str,
        reference: &BranchName,
    ) -> io::Result<SnapshotIntent> {
        let set = self.validate_change_set(selector)?;
        if let Some(operation) = set.operation {
            let intent = self
                .snapshot_intent(operation)?
                .ok_or_else(|| missing("Change Set Snapshot intent missing"))?;
            if &intent.reference != reference {
                return Err(stale("Change Set already targets a different Project ref"));
            }
            if set.phase == SetPhase::Aborted {
                return Err(stale("Change Set was aborted"));
            }
            return Ok(intent);
        }
        if set.phase != SetPhase::Draft {
            return Err(stale("Change Set is not a draft"));
        }
        let base = self
            .snapshot(set.base)?
            .ok_or_else(|| missing("Change Set base Snapshot does not exist"))?;
        let manifest = self.manifest()?;
        if base.manifest != manifest.id {
            return Err(stale("Project manifest differs from the Change Set base"));
        }
        let names: BTreeMap<_, _> = manifest
            .manifest
            .components
            .into_iter()
            .map(|c| (c.id, c.name))
            .collect();
        let mut overrides = BTreeMap::new();
        for item in &set.members {
            let name = names
                .get(&item.component)
                .ok_or_else(|| missing("Change Set component is absent"))?;
            overrides.insert(name.clone(), Revision::Commit(item.proposed_commit));
        }
        self.prepare_linked_snapshot(
            reference,
            Some(set.base),
            &overrides,
            Some((set.id, set.selection)),
        )
    }

    pub fn publish_change_set(
        &self,
        selector: &str,
        reference: &BranchName,
    ) -> io::Result<Snapshot> {
        let intent = self.prepare_change_set(selector, reference)?;
        self.resume_snapshot(intent.operation)
    }

    pub fn abort_change_set(&self, selector: &str) -> io::Result<bool> {
        let set = self.change_set(selector)?;
        if let Some(operation) = set.operation {
            return self.abort_snapshot(operation);
        }
        let db = self.connection()?;
        Ok(db
            .execute(
                "UPDATE change_sets SET phase=4 WHERE id=?1 AND phase=1",
                [set.id.to_string()],
            )
            .map_err(sql_error)?
            == 1)
    }
}

pub(crate) fn associate(
    c: &Connection,
    id: Uuid,
    selection: ObjectId,
    base: Option<ObjectId>,
    operation: Uuid,
) -> io::Result<()> {
    if version(c)?<3 || c.execute(
        "UPDATE change_sets SET phase=2,operation=?1 WHERE id=?2 AND selection=?3 AND base=?4 AND phase=1",
        params![operation.to_string(),id.to_string(),&selection.0[..],base.map(|id|id.0.to_vec())],
    ).map_err(sql_error)?!=1{return Err(stale("Change Set state changed before Snapshot intent association"));}
    Ok(())
}

pub(crate) fn complete(c: &Connection, operation: Uuid, id: ObjectId) -> io::Result<()> {
    if version(c)? < 3 {
        return Ok(());
    }
    let found: Option<u8> = c
        .query_row(
            "SELECT phase FROM change_sets WHERE operation=?1",
            [operation.to_string()],
            |r| r.get(0),
        )
        .optional()
        .map_err(sql_error)?;
    if let Some(phase) = found {
        if phase != 2
            || c.execute(
                "UPDATE change_sets SET phase=3,published=?1 WHERE operation=?2 AND phase=2",
                params![&id.0[..], operation.to_string()],
            )
            .map_err(sql_error)?
                != 1
        {
            return Err(stale("Change Set state changed before publication"));
        }
    }
    Ok(())
}

pub(crate) fn abort_link(c: &Connection, operation: Uuid) -> io::Result<()> {
    if version(c)? < 3 {
        return Ok(());
    }
    c.execute(
        "UPDATE change_sets SET phase=4 WHERE operation=?1 AND phase=2",
        [operation.to_string()],
    )
    .map_err(sql_error)?;
    Ok(())
}

pub(crate) fn create_schema(c: &Connection) -> io::Result<()> {
    if version(c)? < 3 {
        c.execute_batch(
            "CREATE TABLE change_sets(
                sequence INTEGER PRIMARY KEY, id TEXT NOT NULL UNIQUE,
                selection BLOB NOT NULL UNIQUE CHECK(length(selection)=32),
                name TEXT NOT NULL COLLATE NOCASE UNIQUE, description TEXT NOT NULL,
                base BLOB NOT NULL REFERENCES snapshots(id),
                phase INTEGER NOT NULL CHECK(phase BETWEEN 1 AND 4),
                operation TEXT UNIQUE REFERENCES snapshot_intents(operation), published BLOB REFERENCES snapshots(id),
                member_count INTEGER NOT NULL CHECK(member_count BETWEEN 1 AND 1024)
             ) STRICT;
             CREATE TABLE change_set_members(
                change_set TEXT NOT NULL REFERENCES change_sets(id), component TEXT NOT NULL, repository TEXT NOT NULL, change_id TEXT NOT NULL,
                revision BLOB NOT NULL CHECK(length(revision)=32), old_commit BLOB NOT NULL CHECK(length(old_commit)=32),
                proposed_commit BLOB NOT NULL CHECK(length(proposed_commit)=32),
                PRIMARY KEY(change_set,component)
             ) WITHOUT ROWID, STRICT;
             PRAGMA user_version=3;"
        ).map_err(sql_error)?;
    }
    Ok(())
}

pub(crate) fn read(c: &Connection, project: Uuid, selector: &str) -> io::Result<ChangeSet> {
    if version(c)? < 3 {
        return Err(missing("Change Set does not exist"));
    }
    let (sql, value) = if let Ok(id) = selector.parse::<Uuid>() {
        (
            "SELECT id,selection,name,description,base,phase,operation,published,member_count FROM change_sets WHERE id=?1",
            id.to_string(),
        )
    } else {
        (
            "SELECT id,selection,name,description,base,phase,operation,published,member_count FROM change_sets WHERE name=?1",
            selector.to_owned(),
        )
    };
    let row = c
        .query_row(sql, [value], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Vec<u8>>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Vec<u8>>(4)?,
                r.get::<_, u8>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, Option<Vec<u8>>>(7)?,
                r.get::<_, usize>(8)?,
            ))
        })
        .optional()
        .map_err(sql_error)?;
    let (id, selection, name, description, base, phase, operation, published, count) =
        row.ok_or_else(|| missing("Change Set does not exist"))?;
    if count == 0 || count > 1024 {
        return Err(invalid("invalid Change Set member count"));
    }
    let id = uuid(&id)?;
    let selection = oid(selection)?;
    let base = oid(base)?;
    let operation = operation.map(|value| uuid(&value)).transpose()?;
    let published = published.map(oid).transpose()?;
    let phase = match (phase, operation, published) {
        (1, None, None) => SetPhase::Draft,
        (2, Some(_), None) => SetPhase::Prepared,
        (3, Some(_), Some(_)) => SetPhase::Published,
        (4, _, None) => SetPhase::Aborted,
        _ => return Err(invalid("invalid Change Set phase or receipt")),
    };
    let mut q=c.prepare("SELECT component,repository,change_id,revision,old_commit,proposed_commit FROM change_set_members WHERE change_set=?1 ORDER BY component").map_err(sql_error)?;
    let mut rows = q.query([id.to_string()]).map_err(sql_error)?;
    let mut members = Vec::new();
    let mut seen = BTreeSet::new();
    while let Some(row) = rows.next().map_err(sql_error)? {
        let component = uuid(&row.get::<_, String>(0).map_err(sql_error)?)?;
        if members.len() >= count || !seen.insert(component) {
            return Err(invalid("invalid Change Set member rows"));
        }
        members.push(Member {
            component,
            repository: uuid(&row.get::<_, String>(1).map_err(sql_error)?)?,
            change: uuid(&row.get::<_, String>(2).map_err(sql_error)?)?,
            revision: oid(row.get(3).map_err(sql_error)?)?,
            old_commit: oid(row.get(4).map_err(sql_error)?)?,
            proposed_commit: oid(row.get(5).map_err(sql_error)?)?,
        });
    }
    if members.len() != count || selection_digest(project, id, base, &members) != selection {
        return Err(invalid("Change Set selection does not match its identity"));
    }
    Ok(ChangeSet {
        id,
        selection,
        name,
        description,
        base,
        phase,
        operation,
        published,
        members,
    })
}

fn validate_member(base: &Snapshot, item: &Member, repo: &Repository) -> io::Result<()> {
    validate_member_identity(base, item, repo)?;
    repo.verify_commit_closure(item.proposed_commit)
}

fn validate_member_identity(base: &Snapshot, item: &Member, repo: &Repository) -> io::Result<()> {
    let pin = base.pins.iter().find(|pin| pin.component == item.component);
    if !pin.is_some_and(|pin| pin.repository == item.repository && pin.commit == item.old_commit) {
        return Err(invalid("Change Set base pin no longer matches"));
    }
    let rev = repo.change_revision(item.revision)?;
    if rev.change != item.change
        || rev.base != item.old_commit
        || rev.proposed != item.proposed_commit
    {
        return Err(invalid(
            "Change Set member differs from its immutable revision",
        ));
    }
    Ok(())
}

fn review_path(mount: &str, path: &str) -> io::Result<String> {
    let full = format!("{mount}/{path}");
    full.parse::<RepoPath>().map_err(io::Error::other)?;
    Ok(full)
}

fn selection_digest(project: Uuid, id: Uuid, base: ObjectId, members: &[Member]) -> ObjectId {
    let mut h = blake3::Hasher::new();
    h.update(b"RAVEL\0CHANGE-SET-SELECTION\0\x01");
    h.update(project.as_bytes());
    h.update(id.as_bytes());
    h.update(&base.0);
    h.update(&(members.len() as u32).to_le_bytes());
    for m in members {
        h.update(m.component.as_bytes());
        h.update(m.repository.as_bytes());
        h.update(m.change.as_bytes());
        h.update(&m.revision.0);
        h.update(&m.old_commit.0);
        h.update(&m.proposed_commit.0);
    }
    ObjectId(*h.finalize().as_bytes())
}
fn oid(bytes: Vec<u8>) -> io::Result<ObjectId> {
    bytes
        .try_into()
        .map(ObjectId)
        .map_err(|_| invalid("invalid Change Set object identity"))
}
fn uuid(value: &str) -> io::Result<Uuid> {
    Uuid::parse_str(value).map_err(io::Error::other)
}
fn version(c: &Connection) -> io::Result<u32> {
    c.query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(sql_error)
}
fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
fn missing(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, message)
}
fn stale(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::WouldBlock, message)
}
