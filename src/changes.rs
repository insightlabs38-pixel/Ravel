//! A managed Change is independent of an ordinary staged index and ref.
use crate::{
    format::{Commit, Identity, MetadataObject},
    history::load_commit,
    object::ObjectId,
    path::RepoPath,
    repository::{Repository, database, sql_error},
    selector::Revision,
    workspace::schema,
};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use std::{collections::BTreeSet, io};
use uuid::Uuid;

mod combine;
mod hunks;
mod restack;
mod split;

pub use combine::CombinedChange;
pub use hunks::{ChangeHunk, ChangeHunkPlan};
pub use restack::RestackedChange;
pub use split::{ChangeSource, ChangeSplit, RelatedSource, SplitReceipt};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChangeRevision {
    pub id: ObjectId,
    pub change: Uuid,
    pub previous: Option<ObjectId>,
    pub base: ObjectId,
    pub proposed: ObjectId,
    pub description: String,
}

#[derive(Clone, Debug)]
pub struct Change {
    pub id: Uuid,
    pub name: String,
    pub current: ChangeRevision,
}

#[derive(Debug)]
pub struct RevisionCapture {
    pub include: Vec<RepoPath>,
    pub remove: Vec<RepoPath>,
    pub author: Identity,
    pub message: String,
    pub expected: ObjectId,
}

impl Repository {
    pub fn create_change(
        &self,
        name: &str,
        description: &str,
        base: &Revision,
    ) -> io::Result<Change> {
        if !crate::project_manifest::valid_name(name) || name.parse::<Uuid>().is_ok() {
            return Err(invalid("invalid or ambiguous Change name"));
        }
        validate_description(description)?;
        let base = self.inspect_revision(base)?.id;
        self.verify_commit_closure(base)?;
        let id = Uuid::new_v4();
        let initial = revision(self.info().id, id, None, base, base, description.to_owned());
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        crate::journal::ensure_idle(&tx)?;
        change_schema(&tx)?;
        if tx.execute("INSERT INTO managed_changes(id,name,current) VALUES(?1,?2,?3) ON CONFLICT DO NOTHING",
            params![id.to_string(),name,&initial.id.0[..]]).map_err(sql_error)?!=1{
            return Err(io::Error::new(io::ErrorKind::AlreadyExists,"Change name already exists"));
        }
        write_revision(&tx, &initial)?;
        audit(&tx, id, "create", None, Some(initial.id), None, Some(name))?;
        tx.commit().map_err(sql_error)?;
        Ok(Change {
            id,
            name: name.into(),
            current: initial,
        })
    }

    pub fn change(&self, selector: &str) -> io::Result<Change> {
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let tx = db.transaction().map_err(sql_error)?;
        load_change(&tx, self.info().id, selector)
    }

    pub fn changes(&self, limit: usize) -> io::Result<Vec<Change>> {
        check_limit(limit)?;
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let tx = db.transaction().map_err(sql_error)?;
        if schema(&tx)? < 12 {
            return Ok(Vec::new());
        }
        let ids = {
            let mut q = tx
                .prepare("SELECT id FROM managed_changes ORDER BY name LIMIT ?1")
                .map_err(sql_error)?;
            q.query_map([limit], |r| r.get::<_, String>(0))
                .map_err(sql_error)?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(sql_error)?
        };
        ids.into_iter()
            .map(|id| load_change(&tx, self.info().id, &id))
            .collect()
    }

    pub fn change_revision(&self, id: ObjectId) -> io::Result<ChangeRevision> {
        let c = database(&self.info().root.join(".ravel"), false)?;
        read_revision(&c, self.info().id, id)
    }

    pub fn change_log(&self, selector: &str, limit: usize) -> io::Result<Vec<ChangeRevision>> {
        check_limit(limit)?;
        let mut c = database(&self.info().root.join(".ravel"), false)?;
        let tx = c.transaction().map_err(sql_error)?;
        let change = load_change(&tx, self.info().id, selector)?;
        let mut result = Vec::new();
        let mut next = Some(change.current.id);
        let mut seen = BTreeSet::new();
        while let Some(id) = next {
            if result.len() == limit {
                break;
            }
            if !seen.insert(id) {
                return Err(invalid("cyclic Change revision history"));
            }
            let row = read_revision(&tx, self.info().id, id)?;
            if row.change != change.id || row.base != change.current.base {
                return Err(invalid("Change revision belongs to another lineage"));
            }
            next = row.previous;
            result.push(row);
        }
        Ok(result)
    }

    pub fn revise_change(
        &self,
        selector: &str,
        capture: RevisionCapture,
    ) -> io::Result<ChangeRevision> {
        validate_description(&capture.message)?;
        if capture.author.name.is_empty() || capture.author.email.is_empty() {
            return Err(invalid("Change revision requires author identity"));
        }
        if capture.include.is_empty() && capture.remove.is_empty() {
            return Err(invalid("select at least one path to capture or remove"));
        }
        let included: BTreeSet<_> = capture.include.iter().collect();
        let removed: BTreeSet<_> = capture.remove.iter().collect();
        if included.len() != capture.include.len()
            || removed.len() != capture.remove.len()
            || included.iter().any(|entry| removed.contains(entry))
        {
            return Err(invalid(
                "Change path cannot be duplicated or both captured and removed",
            ));
        }
        let _worktree = self.lock_worktree(false)?;
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        crate::journal::ensure_idle(&db)?;
        let active = load_change(&db, self.info().id, selector)?;
        if active.current.id != capture.expected {
            return Err(stale("Change revision changed before capture"));
        }
        let files = self.capture_paths(capture.include)?;
        let parent = load_commit(self, active.current.proposed)?;
        let root = self.edit_tree(Some(parent.root), files, capture.remove)?;
        if root == parent.root {
            return Err(invalid("selected paths do not change the proposed tree"));
        }
        let next_commit = self.pool().put_metadata(&MetadataObject::Commit(Commit {
            git_witness: None,
            root,
            parents: vec![active.current.proposed],
            message: capture.message.into_bytes(),
            committer: capture.author.clone(),
            author: capture.author,
        }))?;
        self.verify_commit_closure(next_commit)?;
        let advanced = revision(
            self.info().id,
            active.id,
            Some(active.current.id),
            active.current.base,
            next_commit,
            active.current.description.clone(),
        );
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        crate::journal::ensure_idle(&tx)?;
        let current = load_change(&tx, self.info().id, &active.id.to_string())?;
        if current.current.id != active.current.id {
            return Err(stale(
                "Change revision changed while capturing selected paths",
            ));
        }
        write_revision(&tx, &advanced)?;
        if tx
            .execute(
                "UPDATE managed_changes SET current=?1 WHERE id=?2 AND current=?3",
                params![
                    &advanced.id.0[..],
                    active.id.to_string(),
                    &active.current.id.0[..]
                ],
            )
            .map_err(sql_error)?
            != 1
        {
            return Err(stale("Change revision changed before publication"));
        }
        audit(
            &tx,
            active.id,
            "revise",
            Some(active.current.id),
            Some(advanced.id),
            None,
            None,
        )?;
        tx.commit().map_err(sql_error)?;
        Ok(advanced)
    }

    pub fn rename_change(&self, selector: &str, name: &str) -> io::Result<Change> {
        if !crate::project_manifest::valid_name(name) || name.parse::<Uuid>().is_ok() {
            return Err(invalid("invalid or ambiguous Change name"));
        }
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        crate::journal::ensure_idle(&tx)?;
        let mut changed = load_change(&tx, self.info().id, selector)?;
        if changed.name == name {
            return Ok(changed);
        }
        tx.execute(
            "UPDATE managed_changes SET name=?1 WHERE id=?2",
            params![name, changed.id.to_string()],
        )
        .map_err(sql_error)?;
        audit(
            &tx,
            changed.id,
            "rename",
            None,
            None,
            Some(&changed.name),
            Some(name),
        )?;
        tx.commit().map_err(sql_error)?;
        changed.name = name.into();
        Ok(changed)
    }
}

pub(crate) fn change_schema(tx: &Transaction<'_>) -> io::Result<()> {
    crate::project_pin::ensure_pin_schema(tx)?;
    if schema(tx)? < 12 {
        tx.execute_batch(
            "CREATE TABLE managed_changes(
                id TEXT PRIMARY KEY, name TEXT NOT NULL COLLATE NOCASE UNIQUE,
                current BLOB NOT NULL REFERENCES change_revisions(id) DEFERRABLE INITIALLY DEFERRED
             ) WITHOUT ROWID, STRICT;
             CREATE TABLE change_revisions(
                id BLOB PRIMARY KEY CHECK(length(id)=32), change_id TEXT NOT NULL REFERENCES managed_changes(id),
                previous BLOB REFERENCES change_revisions(id),
                base BLOB NOT NULL CHECK(length(base)=32), proposed BLOB NOT NULL CHECK(length(proposed)=32),
                description TEXT NOT NULL
             ) WITHOUT ROWID, STRICT;
             CREATE TABLE change_actions(
                sequence INTEGER PRIMARY KEY, change_id TEXT NOT NULL REFERENCES managed_changes(id),
                kind TEXT NOT NULL CHECK(kind IN ('create','revise','rename')),
                before_id BLOB REFERENCES change_revisions(id), after_id BLOB REFERENCES change_revisions(id),
                old_name TEXT, new_name TEXT
             ) STRICT;
             PRAGMA user_version=12;"
        ).map_err(sql_error)?;
    }
    Ok(())
}

pub(crate) fn load_change(c: &Connection, repo: Uuid, selector: &str) -> io::Result<Change> {
    if schema(c)? < 12 {
        return Err(missing("Change does not exist"));
    }
    let (sql, value) = if let Ok(id) = selector.parse::<Uuid>() {
        (
            "SELECT id,name,current FROM managed_changes WHERE id=?1",
            id.to_string(),
        )
    } else {
        (
            "SELECT id,name,current FROM managed_changes WHERE name=?1",
            selector.to_owned(),
        )
    };
    let row = c
        .query_row(sql, [value], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Vec<u8>>(2)?,
            ))
        })
        .optional()
        .map_err(sql_error)?;
    let (id, name, raw) = row.ok_or_else(|| missing("Change does not exist"))?;
    let id = uuid(&id)?;
    let current = read_revision(c, repo, oid(raw)?)?;
    if current.change != id {
        return Err(invalid("current revision belongs to a different Change"));
    }
    Ok(Change { id, name, current })
}

pub(crate) fn read_revision(
    c: &Connection,
    repo: Uuid,
    id: ObjectId,
) -> io::Result<ChangeRevision> {
    if schema(c)? < 12 {
        return Err(missing("Change revision does not exist"));
    }
    let row = c
        .query_row(
            "SELECT change_id,previous,base,proposed,description FROM change_revisions WHERE id=?1",
            [&id.0[..]],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<Vec<u8>>>(1)?,
                    r.get::<_, Vec<u8>>(2)?,
                    r.get::<_, Vec<u8>>(3)?,
                    r.get::<_, String>(4)?,
                ))
            },
        )
        .optional()
        .map_err(sql_error)?;
    let (change, previous, base, proposed, description) =
        row.ok_or_else(|| missing("Change revision does not exist"))?;
    validate_description(&description)?;
    let found = revision(
        repo,
        uuid(&change)?,
        previous.map(oid).transpose()?,
        oid(base)?,
        oid(proposed)?,
        description,
    );
    if found.id != id {
        return Err(invalid("Change revision identity mismatch"));
    }
    Ok(found)
}

pub(crate) fn revision(
    repo: Uuid,
    change: Uuid,
    previous: Option<ObjectId>,
    base: ObjectId,
    proposed: ObjectId,
    description: String,
) -> ChangeRevision {
    let mut hash = blake3::Hasher::new();
    hash.update(b"RAVEL\0CHANGE-REVISION\0\x01");
    hash.update(repo.as_bytes());
    hash.update(change.as_bytes());
    hash.update(&[u8::from(previous.is_some())]);
    if let Some(previous) = previous {
        hash.update(&previous.0);
    }
    hash.update(&base.0);
    hash.update(&proposed.0);
    hash.update(&(description.len() as u32).to_le_bytes());
    hash.update(description.as_bytes());
    ChangeRevision {
        id: ObjectId(*hash.finalize().as_bytes()),
        change,
        previous,
        base,
        proposed,
        description,
    }
}

fn write_revision(tx: &Transaction<'_>, revision: &ChangeRevision) -> io::Result<()> {
    tx.execute(
        "INSERT INTO change_revisions VALUES(?1,?2,?3,?4,?5,?6)",
        params![
            &revision.id.0[..],
            revision.change.to_string(),
            revision.previous.map(|id| id.0.to_vec()),
            &revision.base.0[..],
            &revision.proposed.0[..],
            revision.description
        ],
    )
    .map_err(sql_error)?;
    Ok(())
}

fn audit(
    tx: &Transaction<'_>,
    change: Uuid,
    kind: &str,
    before: Option<ObjectId>,
    after: Option<ObjectId>,
    old_name: Option<&str>,
    new_name: Option<&str>,
) -> io::Result<()> {
    tx.execute("INSERT INTO change_actions(change_id,kind,before_id,after_id,old_name,new_name) VALUES(?1,?2,?3,?4,?5,?6)",
        params![change.to_string(),kind,before.map(|id|id.0.to_vec()),after.map(|id|id.0.to_vec()),old_name,new_name]).map_err(sql_error)?;
    Ok(())
}

pub(crate) fn validate_description(s: &str) -> io::Result<()> {
    if s.trim().is_empty() || s.len() > 16 * 1024 || s.contains('\0') {
        return Err(invalid("Change text is empty or exceeds its size limit"));
    }
    Ok(())
}
fn check_limit(limit: usize) -> io::Result<()> {
    if limit > 1000 {
        Err(invalid("Change listing limit cannot exceed 1000"))
    } else {
        Ok(())
    }
}
fn oid(bytes: Vec<u8>) -> io::Result<ObjectId> {
    bytes
        .try_into()
        .map(ObjectId)
        .map_err(|_| invalid("invalid Change data identity"))
}
fn uuid(value: &str) -> io::Result<Uuid> {
    Uuid::parse_str(value).map_err(io::Error::other)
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
