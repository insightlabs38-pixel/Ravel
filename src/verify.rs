//! Quick verification checks SQLite structure, typed graph metadata and Blob
//! envelopes. Deep verification also streams and checks all reachable bytes.
use crate::{
    format::{Kind, MetadataObject, Mode},
    index,
    journal::read_pending_switch,
    object::ObjectId,
    refs::BranchName,
    repository::{Repository, database, sql_error},
    tags::{TagName, read_tag},
    transition::Transition,
    workspace::{active_branch, schema},
};
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet},
    io,
};
use uuid::Uuid;

const OBJECT_BUDGET: usize = 1_000_000;
const TREE_DEPTH: u16 = 256;

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct VerifiedObjects {
    pub commits: usize,
    pub trees: usize,
    pub blobs: usize,
    pub tags: usize,
}

#[derive(Debug, Serialize)]
pub struct Verification {
    pub deep: bool,
    pub active_branch: String,
    pub branches: usize,
    pub tags: usize,
    pub staged: usize,
    pub pending_worktree: Option<Uuid>,
    pub pending_merge: Option<Uuid>,
    pub retained_roots: usize,
    pub project_pins: usize,
    pub change_revisions: usize,
    pub objects: VerifiedObjects,
}

impl Repository {
    pub fn verify(&self, deep: bool) -> io::Result<Verification> {
        self.verify_marked(deep, None)
    }

    pub(crate) fn retained_object_ids(&self, deep: bool) -> io::Result<HashSet<ObjectId>> {
        let mut ids = HashSet::new();
        self.verify_marked(deep, Some(&mut ids))?;
        Ok(ids)
    }

    fn verify_marked(
        &self,
        deep: bool,
        marks: Option<&mut HashSet<ObjectId>>,
    ) -> io::Result<Verification> {
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let tx = db.transaction().map_err(sql_error)?;
        {
            let mut q = tx.prepare("PRAGMA quick_check").map_err(sql_error)?;
            let mut lines = q.query([]).map_err(sql_error)?;
            let first = lines
                .next()
                .map_err(sql_error)?
                .ok_or_else(|| invalid("SQLite quick_check returned no status"))?;
            let status = first.get::<_, String>(0).map_err(sql_error)?;
            if status != "ok" || lines.next().map_err(sql_error)?.is_some() {
                return Err(invalid("SQLite quick_check found inconsistent metadata"));
            }
            let mut q = tx.prepare("PRAGMA foreign_key_check").map_err(sql_error)?;
            if q.query([])
                .map_err(sql_error)?
                .next()
                .map_err(sql_error)?
                .is_some()
            {
                return Err(invalid("SQLite metadata contains a broken foreign key"));
            }
        }
        let branch = active_branch(&tx)?;
        let version = schema(&tx)?;
        let mut roots = HashSet::new();
        let (mut branches, mut tags) = (0usize, 0usize);
        {
            let mut q = tx
                .prepare("SELECT namespace,name,object_id FROM refs ORDER BY namespace,name")
                .map_err(sql_error)?;
            let mut rows = q.query([]).map_err(sql_error)?;
            while let Some(row) = rows.next().map_err(sql_error)? {
                if branches + tags >= OBJECT_BUDGET {
                    return Err(invalid("too many refs to verify"));
                }
                let namespace = row.get::<_, String>(0).map_err(sql_error)?;
                let name = row.get::<_, String>(1).map_err(sql_error)?;
                let id = decode_id(row.get(2).map_err(sql_error)?)?;
                let kind = match namespace.as_str() {
                    "branch" => {
                        name.parse::<BranchName>().map_err(io::Error::other)?;
                        branches += 1;
                        Kind::Commit
                    }
                    "tag" => {
                        let name: TagName = name.parse().map_err(io::Error::other)?;
                        let tag = read_tag(self, &tx, &name)?;
                        if tag.id != id {
                            return Err(invalid("tag changed within verification snapshot"));
                        }
                        tags += 1;
                        if tag.annotation.is_some() {
                            Kind::Tag
                        } else {
                            Kind::Commit
                        }
                    }
                    _ => return Err(invalid("unknown ref namespace")),
                };
                root(&mut roots, kind, id)?;
            }
        }
        let (_, staged) = index::snapshot(&tx)?;
        for entry in &staged {
            root(&mut roots, Kind::Blob, entry.id)?;
        }
        let staged_count = staged.len() + index::removals(&tx)?.len();
        if staged_count > OBJECT_BUDGET {
            return Err(invalid("staged index exceeds verification budget"));
        }
        let pending = read_pending_switch(&tx)?;
        if let Some(pending) = &pending {
            if let Some(old) = pending.plan.old_tip {
                root(&mut roots, Kind::Commit, old)?;
            }
            root(&mut roots, Kind::Commit, pending.plan.new_tip)?;
            let derived = crate::transition::between(
                &self.tree_files(pending.plan.old_tip)?,
                &self.tree_files(Some(pending.plan.new_tip))?,
            )?;
            if derived != pending.plan.changes {
                return Err(invalid(
                    "pending worktree intent disagrees with immutable trees",
                ));
            }
            for (_, change) in &pending.plan.changes {
                match change {
                    Transition::Add { new } => root(&mut roots, Kind::Blob, new.1)?,
                    Transition::Remove { old } => root(&mut roots, Kind::Blob, old.1)?,
                    Transition::Replace { old, new } => {
                        root(&mut roots, Kind::Blob, old.1)?;
                        root(&mut roots, Kind::Blob, new.1)?;
                    }
                }
            }
        }
        let pending_merge = if version >= 9 {
            use rusqlite::OptionalExtension;
            let merge = tx
                .query_row(
                    "SELECT operation,base,ours,theirs FROM merge_draft WHERE singleton=1",
                    [],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, Vec<u8>>(1)?,
                            r.get::<_, Vec<u8>>(2)?,
                            r.get::<_, Vec<u8>>(3)?,
                        ))
                    },
                )
                .optional()
                .map_err(sql_error)?;
            if let Some((operation, base, ours, theirs)) = merge {
                for id in [base, ours, theirs] {
                    root(&mut roots, Kind::Commit, decode_id(id)?)?;
                }
                Some(Uuid::parse_str(&operation).map_err(io::Error::other)?)
            } else {
                None
            }
        } else {
            None
        };
        let before_retention = roots.len();
        let mut retained_records = 0;
        if version >= 4 {
            let sql = if version >= 7 {
                "SELECT tip,old_tip FROM workspace_switches"
            } else {
                "SELECT tip,NULL FROM workspace_switches"
            };
            let mut q = tx.prepare(sql).map_err(sql_error)?;
            let mut rows = q.query([]).map_err(sql_error)?;
            while let Some(row) = rows.next().map_err(sql_error)? {
                retained_records += 1;
                if retained_records > OBJECT_BUDGET {
                    return Err(invalid("verification exceeds retention record budget"));
                }

                root(
                    &mut roots,
                    Kind::Commit,
                    decode_id(row.get(0).map_err(sql_error)?)?,
                )?;
                if let Some(old) = row.get::<_, Option<Vec<u8>>>(1).map_err(sql_error)? {
                    root(&mut roots, Kind::Commit, decode_id(old)?)?;
                }
            }
        }
        if version >= 10 {
            let mut q = tx
                .prepare("SELECT kind,before_id,after_id FROM operation_events")
                .map_err(sql_error)?;
            let mut rows = q.query([]).map_err(sql_error)?;
            while let Some(row) = rows.next().map_err(sql_error)? {
                retained_records += 1;
                if retained_records > OBJECT_BUDGET {
                    return Err(invalid("verification exceeds retention record budget"));
                }

                let op = row.get::<_, u8>(0).map_err(sql_error)?;
                let after = decode_id(row.get(2).map_err(sql_error)?)?;
                let kind = if op == 5 {
                    self.pool().get_tag_or_commit(after)?.kind()
                } else {
                    Kind::Commit
                };
                root(&mut roots, kind, after)?;
                if let Some(before) = row.get::<_, Option<Vec<u8>>>(1).map_err(sql_error)? {
                    root(&mut roots, Kind::Commit, decode_id(before)?)?;
                }
            }
        }
        if version >= 13 {
            let mut q = tx.prepare("SELECT source FROM replay_provenance UNION ALL SELECT source FROM replay_intents")
                .map_err(sql_error)?;
            let mut rows = q.query([]).map_err(sql_error)?;
            while let Some(row) = rows.next().map_err(sql_error)? {
                retained_records += 1;
                if retained_records > OBJECT_BUDGET {
                    return Err(invalid("verification exceeds replay retention budget"));
                }
                root(
                    &mut roots,
                    Kind::Commit,
                    decode_id(row.get(0).map_err(sql_error)?)?,
                )?;
            }
        }
        if version >= 14 {
            let mut q = tx
                .prepare("SELECT substr(node,2,32) FROM merge_file_resolutions")
                .map_err(sql_error)?;
            let mut rows = q.query([]).map_err(sql_error)?;
            while let Some(row) = rows.next().map_err(sql_error)? {
                retained_records += 1;
                if retained_records > OBJECT_BUDGET {
                    return Err(invalid("verification exceeds custom resolution budget"));
                }
                root(
                    &mut roots,
                    Kind::Blob,
                    decode_id(row.get(0).map_err(sql_error)?)?,
                )?;
            }
        }
        let mut project_pins = 0;
        if version >= 11 {
            let mut q = tx
                .prepare("SELECT commit_id,tree_id FROM project_pins")
                .map_err(sql_error)?;
            let mut rows = q.query([]).map_err(sql_error)?;
            while let Some(row) = rows.next().map_err(sql_error)? {
                project_pins += 1;
                if project_pins > OBJECT_BUDGET {
                    return Err(invalid("too many active Project pin records"));
                }
                let commit = decode_id(row.get(0).map_err(sql_error)?)?;
                let tree = decode_id(row.get(1).map_err(sql_error)?)?;
                if crate::history::load_commit(self, commit)?.root != tree {
                    return Err(invalid("a retained Project pin has an inconsistent tree"));
                }
                root(&mut roots, Kind::Commit, commit)?;
            }
        }
        let mut change_revisions = 0;
        if version >= 12 {
            let mut q = tx
                .prepare("SELECT base,proposed FROM change_revisions")
                .map_err(sql_error)?;
            let mut rows = q.query([]).map_err(sql_error)?;
            while let Some(row) = rows.next().map_err(sql_error)? {
                change_revisions += 1;
                if change_revisions > OBJECT_BUDGET {
                    return Err(invalid("too many retained Change revisions"));
                }
                for column in [0, 1] {
                    root(
                        &mut roots,
                        Kind::Commit,
                        decode_id(row.get(column).map_err(sql_error)?)?,
                    )?;
                }
            }
        }
        tx.commit().map_err(sql_error)?;
        let retained_roots = roots.len() - before_retention;
        let mut roots: Vec<_> = roots.into_iter().collect();
        roots.sort_unstable_by_key(|(kind, id)| (*kind as u8, *id));
        let objects = walk_marked(self, roots, deep, marks)?;
        Ok(Verification {
            deep,
            active_branch: branch.as_str().to_owned(),
            branches,
            tags,
            staged: staged_count,
            pending_worktree: pending.map(|p| p.operation),
            pending_merge,
            retained_roots,
            project_pins,
            change_revisions,
            objects,
        })
    }
}

fn root(roots: &mut HashSet<(Kind, ObjectId)>, kind: Kind, id: ObjectId) -> io::Result<()> {
    roots.insert((kind, id));
    if roots.len() > OBJECT_BUDGET {
        return Err(invalid("verification exceeds root budget"));
    }
    Ok(())
}

pub(crate) fn walk(
    repo: &Repository,
    roots: Vec<(Kind, ObjectId)>,
    deep: bool,
) -> io::Result<VerifiedObjects> {
    walk_marked(repo, roots, deep, None)
}

fn walk_marked(
    repo: &Repository,
    roots: Vec<(Kind, ObjectId)>,
    deep: bool,
    mut marks: Option<&mut HashSet<ObjectId>>,
) -> io::Result<VerifiedObjects> {
    walk_with(repo, roots, deep, |_, id| {
        if let Some(marks) = marks.as_deref_mut() {
            marks.insert(id);
        }
        Ok(())
    })
}

pub(crate) fn walk_with(
    repo: &Repository,
    roots: Vec<(Kind, ObjectId)>,
    deep: bool,
    visit: impl FnMut(Kind, ObjectId) -> io::Result<()>,
) -> io::Result<VerifiedObjects> {
    walk_with_blob_check(repo, roots, visit, |id| {
        if deep {
            repo.pool().verify_blob(id)
        } else {
            repo.pool().blob_envelope(id)
        }
    })
}

/// Keep graph validation identical when a caller verifies exact Blobs itself,
/// either against recovery donors or while fully emitting a provisional archive.
pub(crate) fn walk_with_blob_check(
    repo: &Repository,
    roots: Vec<(Kind, ObjectId)>,
    visit: impl FnMut(Kind, ObjectId) -> io::Result<()>,
    check_blob: impl FnMut(ObjectId) -> io::Result<()>,
) -> io::Result<VerifiedObjects> {
    walk_in_pool(repo.pool(), roots, visit, check_blob)
}

pub(crate) fn walk_in_pool(
    pool: &crate::pool::LoosePool,
    roots: Vec<(Kind, ObjectId)>,
    mut visit: impl FnMut(Kind, ObjectId) -> io::Result<()>,
    mut check_blob: impl FnMut(ObjectId) -> io::Result<()>,
) -> io::Result<VerifiedObjects> {
    let mut pending: Vec<_> = roots.into_iter().map(|(kind, id)| (kind, id, 0)).collect();
    let mut trees = HashMap::new();
    let mut seen = HashSet::new();
    let mut work = 0;
    let mut count = VerifiedObjects::default();
    while let Some((kind, id, depth)) = pending.pop() {
        if kind == Kind::Tree {
            if depth > TREE_DEPTH {
                return Err(invalid("tree closure exceeds depth 256"));
            }
            if let Some(&old) = trees.get(&id) {
                if old >= depth {
                    continue;
                }
            } else {
                count.trees += 1;
            }
            trees.insert(id, depth);
        } else if !seen.insert((kind, id)) {
            continue;
        }
        work += 1;
        if work > OBJECT_BUDGET || pending.len() > OBJECT_BUDGET {
            return Err(invalid("object verification exceeds work budget"));
        }
        visit(kind, id)?;
        if kind == Kind::Blob {
            check_blob(id).map_err(|err| with_object(err, kind, id))?;
            count.blobs += 1;
            continue;
        }
        match pool
            .get_metadata(id, kind)
            .map_err(|err| with_object(err, kind, id))?
        {
            MetadataObject::Commit(commit) => {
                count.commits += 1;
                if pending.len() + commit.parents.len() + 1 > OBJECT_BUDGET {
                    return Err(invalid("verification queue exceeds budget"));
                }
                for parent in commit.parents {
                    pending.push((Kind::Commit, parent, 0));
                }
                pending.push((Kind::Tree, commit.root, 1));
            }
            MetadataObject::Tree(tree) => {
                if pending.len() + tree.len() > OBJECT_BUDGET {
                    return Err(invalid("verification queue exceeds budget"));
                }
                for entry in tree {
                    let kind = if entry.mode == Mode::Directory {
                        Kind::Tree
                    } else {
                        Kind::Blob
                    };
                    pending.push((kind, entry.child, depth + 1));
                }
            }
            MetadataObject::Tag(tag) => {
                count.tags += 1;
                pending.push((tag.target_kind, tag.target, 0));
            }
        }
    }
    Ok(count)
}

fn with_object(error: io::Error, kind: Kind, id: ObjectId) -> io::Error {
    io::Error::new(error.kind(), format!("{kind:?} {id}: {error}"))
}

fn decode_id(raw: Vec<u8>) -> io::Result<ObjectId> {
    raw.try_into()
        .map(ObjectId)
        .map_err(|_| invalid("malformed object identity in repository metadata"))
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
