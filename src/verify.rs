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
    collections::{BTreeMap, HashMap, HashSet},
    io,
};
use uuid::Uuid;

const OBJECT_BUDGET: usize = 1_000_000;

/// The number of distinct typed objects (and maximum pending frontier).
/// This is separate from per-object size, depth and retained-root safety.
pub(crate) fn graph_budget(explicit: Option<usize>) -> io::Result<usize> {
    let budget = explicit.unwrap_or(OBJECT_BUDGET);
    if budget == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "object budget must be positive",
        ));
    }
    Ok(budget)
}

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

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RevisionVerificationScope {
    Tree,
    Ancestry,
}

impl RevisionVerificationScope {
    pub fn name(self) -> &'static str {
        match self {
            Self::Tree => "tree",
            Self::Ancestry => "ancestry",
        }
    }
}

#[derive(Debug, Serialize)]
pub struct RevisionVerification {
    pub commit: String,
    pub root: String,
    pub deep: bool,
    pub scope: RevisionVerificationScope,
    pub objects: VerifiedObjects,
}

impl Repository {
    /// Check one exact resolved revision without requiring every other
    /// branch, archived root, Project pin, or staged object to be healthy.
    pub fn verify_revision(
        &self,
        revision: &crate::selector::Revision,
        expected: Option<ObjectId>,
        deep: bool,
        scope: RevisionVerificationScope,
    ) -> io::Result<RevisionVerification> {
        self.verify_revision_with_object_budget(revision, expected, deep, scope, None)
    }

    pub fn verify_revision_with_object_budget(
        &self,
        revision: &crate::selector::Revision,
        expected: Option<ObjectId>,
        deep: bool,
        scope: RevisionVerificationScope,
        object_budget: Option<usize>,
    ) -> io::Result<RevisionVerification> {
        let budget = graph_budget(object_budget)?;
        let found = self.inspect_revision(revision)?;
        if expected.is_some_and(|expected| expected != found.id) {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "selected revision no longer matches the expected Commit",
            ));
        }
        let root = match scope {
            RevisionVerificationScope::Tree => (Kind::Tree, found.commit.root),
            RevisionVerificationScope::Ancestry => (Kind::Commit, found.id),
        };
        let objects = walk_with_object_budget(self, vec![root], budget, deep)?;
        Ok(RevisionVerification {
            commit: found.id.to_string(),
            root: found.commit.root.to_string(),
            deep,
            scope,
            objects,
        })
    }

    pub fn verify(&self, deep: bool) -> io::Result<Verification> {
        self.verify_with_object_budget(deep, None)
    }

    pub fn verify_with_object_budget(
        &self,
        deep: bool,
        explicit: Option<usize>,
    ) -> io::Result<Verification> {
        let budget = graph_budget(explicit)?;
        verify_in_batches(self, deep, |check| {
            self.verify_marked(deep, budget, None, check)
        })
    }

    fn check_verified_blob(&self, deep: bool, id: ObjectId) -> io::Result<()> {
        if deep {
            self.pool().verify_blob(id)
        } else {
            self.pool().blob_envelope(id)
        }
    }

    pub(crate) fn retained_object_ids(&self, deep: bool) -> io::Result<HashSet<ObjectId>> {
        self.retained_with_blob_check(deep, |id| self.check_verified_blob(deep, id))
    }

    pub(crate) fn retained_with_blob_check(
        &self,
        deep: bool,
        check: impl FnMut(ObjectId) -> io::Result<()>,
    ) -> io::Result<HashSet<ObjectId>> {
        let mut ids = HashSet::new();
        self.verify_marked(deep, OBJECT_BUDGET, Some(&mut ids), check)?;
        Ok(ids)
    }

    fn verify_marked(
        &self,
        deep: bool,
        budget: usize,
        mut marks: Option<&mut HashSet<ObjectId>>,
        check_blob: impl FnMut(ObjectId) -> io::Result<()>,
    ) -> io::Result<Verification> {
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let tx = db.transaction().map_err(sql_error)?;
        let (roots, mut result) = self.capture_verification_roots(&tx, deep)?;
        tx.commit().map_err(sql_error)?;
        result.objects = walk_with_blob_check_and_budget(
            self,
            roots,
            budget,
            |_, id| {
                if let Some(marks) = marks.as_deref_mut() {
                    marks.insert(id);
                }
                Ok(())
            },
            check_blob,
        )?;
        Ok(result)
    }

    /// Capture coherent typed retained roots from the caller's exact transaction.
    /// Byte and graph verification are completed after releasing metadata locks.
    pub(crate) fn capture_verification_roots(
        &self,
        tx: &rusqlite::Connection,
        deep: bool,
    ) -> io::Result<(Vec<(Kind, ObjectId)>, Verification)> {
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
        let branch = active_branch(tx)?;
        let version = schema(tx)?;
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
                        let tag = read_tag(self, tx, &name)?;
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
        let (_, staged) = index::snapshot(tx)?;
        for entry in &staged {
            root(&mut roots, Kind::Blob, entry.id)?;
        }
        let staged_count = staged.len() + index::removals(tx)?.len();
        if staged_count > OBJECT_BUDGET {
            return Err(invalid("staged index exceeds verification budget"));
        }
        let pending = read_pending_switch(tx)?;
        if let Some(pending) = &pending {
            if let Some(old) = pending.plan.old_tip {
                root(&mut roots, Kind::Commit, old)?;
            }
            root(&mut roots, Kind::Commit, pending.plan.new_tip)?;
            if pending.plan.stages_worktree_removal() {
                // The graph walk below supplies the usual shallow/deep Blob checks.
                self.validate_worktree_removal(&pending.plan, false)?;
            } else {
                let derived = pending.plan.derived_changes(self)?;
                if derived != pending.plan.changes {
                    return Err(invalid(
                        "pending worktree intent disagrees with immutable trees",
                    ));
                }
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
            // Only this repository's current verification may reuse the
            // exact Commit/tree proof. Still check every retained row.
            const REPEATED_PIN_LIMIT: usize = 256;
            let mut checked_trees = HashMap::new();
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
                let actual = if let Some(&known) = checked_trees.get(&commit) {
                    known
                } else {
                    let root = crate::history::load_commit(self, commit)?.root;
                    if checked_trees.len() < REPEATED_PIN_LIMIT {
                        checked_trees.insert(commit, root);
                    }
                    root
                };
                if actual != tree {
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
        let retained_roots = roots.len() - before_retention;
        let mut roots: Vec<_> = roots.into_iter().collect();
        roots.sort_unstable_by_key(|(kind, id)| (*kind as u8, *id));
        Ok((
            roots,
            Verification {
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
                objects: VerifiedObjects::default(),
            },
        ))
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
    walk_with(repo, roots, deep, |_, _| Ok(()))
}

pub(crate) fn walk_with_object_budget(
    repo: &Repository,
    roots: Vec<(Kind, ObjectId)>,
    budget: usize,
    deep: bool,
) -> io::Result<VerifiedObjects> {
    verify_in_batches(repo, deep, |check_blob| {
        walk_with_blob_check_and_budget(repo, roots, budget, |_, _| Ok(()), check_blob)
    })
}

fn verify_in_batches<T>(
    repo: &Repository,
    deep: bool,
    verify: impl FnOnce(&mut dyn FnMut(ObjectId) -> io::Result<()>) -> io::Result<T>,
) -> io::Result<T> {
    const MAX_PENDING: usize = 2048;
    if !deep || std::thread::available_parallelism().map_or(1, usize::from) <= 1 {
        return verify(&mut |id| repo.check_verified_blob(deep, id));
    }
    // Retain at most one 64 KiB batch of distinct Blob identifiers.
    // The walker remains authoritative for type, count, and budget.
    let mut pending = Vec::new();
    let mut batch_failure = None;
    let result = verify(&mut |id| {
        pending.push(id);
        if pending.len() == MAX_PENDING {
            if let Err(failure) = verify_blobs_parallel(repo.pool(), &pending) {
                let kind = failure.error.kind();
                batch_failure = Some(failure);
                // Stop the walk. Its current Blob is not necessarily the
                // failed Blob in this wave, so replace this contextualized
                // control error with the real failure below.
                return Err(io::Error::from(kind));
            }
            pending.clear();
        }
        Ok(())
    });
    if let Some(failure) = batch_failure {
        return Err(failure.contextual());
    }
    verify_blobs_parallel(repo.pool(), &pending).map_err(BlobFailure::contextual)?;
    result
}

#[derive(Debug)]
struct BlobFailure {
    id: ObjectId,
    error: io::Error,
}

impl BlobFailure {
    fn contextual(self) -> io::Error {
        with_object(self.error, Kind::Blob, self.id)
    }
}

/// Fully verify each listed Blob. Report the exact earliest failing Blob
/// independently of where the graph walker flushed the wave.
fn verify_blobs_parallel(
    pool: &crate::pool::LoosePool,
    blobs: &[ObjectId],
) -> Result<(), BlobFailure> {
    use std::sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    };
    const SEQUENTIAL_BELOW: usize = 256;
    let workers = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(8)
        .min(blobs.len().div_ceil(SEQUENTIAL_BELOW).max(1));
    if workers <= 1 {
        return blobs.iter().try_for_each(|&id| {
            pool.verify_blob(id)
                .map_err(|error| BlobFailure { id, error })
        });
    }
    let next = AtomicUsize::new(0);
    let failed: Mutex<Option<(usize, io::Error)>> = Mutex::new(None);
    let first_failure = AtomicUsize::new(usize::MAX);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    // Indices past a known failure cannot change the result.
                    if index >= blobs.len() || index > first_failure.load(Ordering::Relaxed) {
                        break;
                    }
                    if let Err(error) = pool.verify_blob(blobs[index]) {
                        let mut slot = failed.lock().unwrap_or_else(|e| e.into_inner());
                        if slot.as_ref().is_none_or(|(at, _)| index < *at) {
                            *slot = Some((index, error));
                            first_failure.fetch_min(index, Ordering::Relaxed);
                        }
                    }
                }
            });
        }
    });
    match failed.into_inner().unwrap_or_else(|e| e.into_inner()) {
        Some((index, error)) => Err(BlobFailure {
            id: blobs[index],
            error,
        }),
        None => Ok(()),
    }
}

pub(crate) fn walk_with_blob_check_and_budget(
    repo: &Repository,
    roots: Vec<(Kind, ObjectId)>,
    budget: usize,
    visit: impl FnMut(Kind, ObjectId) -> io::Result<()>,
    check_blob: impl FnMut(ObjectId) -> io::Result<()>,
) -> io::Result<VerifiedObjects> {
    walk_in_pool_checked(repo.pool(), roots, budget, visit, check_blob, |_, _| Ok(()))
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
    visit: impl FnMut(Kind, ObjectId) -> io::Result<()>,
    check_blob: impl FnMut(ObjectId) -> io::Result<()>,
) -> io::Result<VerifiedObjects> {
    walk_in_pool_checked(pool, roots, OBJECT_BUDGET, visit, check_blob, |_, _| Ok(()))
}

/// A Project pin's tree is checked when the verified Commit is first decoded,
/// whether reached directly or through another pinned Commit's ancestry.
pub(crate) fn walk_project_pins(
    repo: &Repository,
    pins: &BTreeMap<ObjectId, ObjectId>,
    deep: bool,
    remaining: usize,
    frontier: usize,
) -> io::Result<VerifiedObjects> {
    walk_in_pool_at_limits(
        repo.pool(),
        pins.keys().map(|&id| (Kind::Commit, id)).collect(),
        WalkLimits {
            work: remaining,
            frontier,
        },
        |_, _| Ok(()),
        |id| repo.check_verified_blob(deep, id),
        |id, tree| {
            if pins.get(&id).is_some_and(|&pinned| pinned != tree) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("Project Snapshot pin does not match native commit {id}'s tree"),
                ));
            }
            Ok(())
        },
    )
}

fn walk_in_pool_checked(
    pool: &crate::pool::LoosePool,
    roots: Vec<(Kind, ObjectId)>,
    budget: usize,
    visit: impl FnMut(Kind, ObjectId) -> io::Result<()>,
    check_blob: impl FnMut(ObjectId) -> io::Result<()>,
    check_commit_tree: impl FnMut(ObjectId, ObjectId) -> io::Result<()>,
) -> io::Result<VerifiedObjects> {
    walk_in_pool_at_limits(
        pool,
        roots,
        budget.into(),
        visit,
        check_blob,
        check_commit_tree,
    )
}

fn walk_in_pool_at_limits(
    pool: &crate::pool::LoosePool,
    roots: Vec<(Kind, ObjectId)>,
    limits: WalkLimits,
    visit: impl FnMut(Kind, ObjectId) -> io::Result<()>,
    check_blob: impl FnMut(ObjectId) -> io::Result<()>,
    check_commit_tree: impl FnMut(ObjectId, ObjectId) -> io::Result<()>,
) -> io::Result<VerifiedObjects> {
    let mut decoder = crate::pool::MetadataWalkDecoder::default();
    walk_from_metadata_typed(
        roots,
        limits,
        visit,
        check_blob,
        |id, kind| pool.get_walk_metadata(id, kind, &mut decoder),
        WalkChecks {
            commit_tree: check_commit_tree,
            gitlink: |id| crate::git_exchange::verify_gitlink_blob(pool, id),
        },
        WalkEvidence::Complete,
    )
}

/// Inventory a checkpoint through the same typed verifier, charging bytes
/// from each validated envelope rather than reopening records for size.
pub(crate) fn walk_in_pool_measured(
    pool: &crate::pool::LoosePool,
    roots: Vec<(Kind, ObjectId)>,
    visit: impl FnMut(Kind, ObjectId) -> io::Result<()>,
    deep: bool,
    charge: impl Fn(u64) -> io::Result<()>,
) -> io::Result<VerifiedObjects> {
    let mut decoder = crate::pool::MetadataWalkDecoder::default();
    walk_from_metadata_typed(
        roots,
        OBJECT_BUDGET.into(),
        visit,
        |id| {
            if deep {
                pool.copy_framed_blob(id, &mut io::sink(), |length, _| charge(length))
            } else {
                charge(pool.blob_length(id)?)
            }
        },
        |id, kind| {
            let (object, size) = pool.get_walk_metadata_sized(id, kind, &mut decoder)?;
            charge(size)?;
            Ok(object)
        },
        WalkChecks {
            commit_tree: |_, _| Ok(()),
            gitlink: |id| crate::git_exchange::verify_gitlink_blob(pool, id),
        },
        WalkEvidence::Complete,
    )
}

/// Reuse the exact graph checks for an operation that owns a verified
/// metadata source. Every returned metadata item must match its typed ID.
/// This is inventory-only: the receiver must run the in-pool walk before
/// publishing refs, including size/content validation of external pins.
#[cfg(feature = "s3")]
pub(crate) fn walk_from_metadata(
    roots: Vec<(Kind, ObjectId)>,
    visit: impl FnMut(Kind, ObjectId) -> io::Result<()>,
    check_blob: impl FnMut(ObjectId) -> io::Result<()>,
    check_commit_tree: impl FnMut(ObjectId, ObjectId) -> io::Result<()>,
    metadata: impl FnMut(ObjectId, Kind) -> io::Result<MetadataObject>,
) -> io::Result<VerifiedObjects> {
    walk_from_metadata_typed(
        roots,
        OBJECT_BUDGET.into(),
        visit,
        check_blob,
        metadata,
        WalkChecks {
            commit_tree: check_commit_tree,
            gitlink: |_| Ok(()),
        },
        WalkEvidence::Complete,
    )
}

/// Walk an archive's already independently hashed object stream. The caller
/// still supplies exact presence, Gitlink shape, and Project pin checks.
pub(crate) fn walk_streamed_archive(
    roots: Vec<(Kind, ObjectId)>,
    budget: usize,
    visit: impl FnMut(Kind, ObjectId) -> io::Result<()>,
    metadata: impl FnMut(ObjectId, Kind) -> io::Result<MetadataObject>,
    gitlink: impl FnMut(ObjectId) -> io::Result<()>,
    commit_tree: impl FnMut(ObjectId, ObjectId) -> io::Result<()>,
) -> io::Result<VerifiedObjects> {
    walk_from_metadata_typed(
        roots,
        budget.into(),
        visit,
        |_| Ok(()),
        metadata,
        WalkChecks {
            commit_tree,
            gitlink,
        },
        WalkEvidence::Complete,
    )
}

struct WalkChecks<C, G> {
    commit_tree: C,
    gitlink: G,
}

/// This witness exists only for one transfer and can only be made by a
/// completed, deep verification of the receiver's exact local base.
pub(crate) struct LocalTransferBase {
    base: ObjectId,
    objects: BTreeMap<ObjectId, Kind>,
    heights: HashMap<ObjectId, u16>,
}

impl LocalTransferBase {
    pub(crate) fn inventory(&self) -> &BTreeMap<ObjectId, Kind> {
        &self.objects
    }
}

enum WalkEvidence<'a> {
    Complete,
    RememberHeights(&'a mut HashMap<ObjectId, u16>),
    Prune {
        base: &'a LocalTransferBase,
        reached_base: &'a mut bool,
    },
}

impl WalkEvidence<'_> {
    fn completed_tree(&mut self, id: ObjectId, height: u16) {
        if let Self::RememberHeights(heights) = self {
            heights.insert(id, height);
        }
    }

    fn covered(&mut self, kind: Kind, id: ObjectId) -> io::Result<Option<u16>> {
        let Self::Prune { base, reached_base } = self else {
            return Ok(None);
        };
        let Some(&known) = base.objects.get(&id) else {
            return Ok(None);
        };
        if kind != known {
            return Err(invalid(
                "local transfer references a base object with a different type",
            ));
        }
        if kind == Kind::Commit && id == base.base {
            **reached_base = true;
        }
        if kind == Kind::Tree {
            return base
                .heights
                .get(&id)
                .copied()
                .map(Some)
                .ok_or_else(|| invalid("verified receiver base lacks a completed Tree height"));
        }
        Ok(Some(0))
    }
}

pub(crate) fn capture_local_transfer_base(
    pool: &crate::pool::LoosePool,
    base: ObjectId,
) -> io::Result<LocalTransferBase> {
    let mut objects = BTreeMap::new();
    let mut heights = HashMap::new();
    let mut decoder = crate::pool::MetadataWalkDecoder::default();
    walk_from_metadata_typed(
        vec![(Kind::Commit, base)],
        OBJECT_BUDGET.into(),
        |kind, id| remember_type(&mut objects, kind, id),
        |id| pool.verify_blob(id),
        |id, kind| pool.get_walk_metadata(id, kind, &mut decoder),
        WalkChecks {
            commit_tree: |_, _| Ok(()),
            gitlink: |id| crate::git_exchange::verify_gitlink_blob(pool, id),
        },
        WalkEvidence::RememberHeights(&mut heights),
    )?;
    Ok(LocalTransferBase {
        base,
        objects,
        heights,
    })
}

pub(crate) fn local_transfer_extension(
    pool: &crate::pool::LoosePool,
    root: ObjectId,
    base: &LocalTransferBase,
) -> io::Result<BTreeMap<ObjectId, Kind>> {
    if root == base.base {
        return Err(invalid(
            "incremental transfer requires a strict ancestor base",
        ));
    }
    let mut extension = BTreeMap::new();
    let mut reached_base = false;
    let mut decoder = crate::pool::MetadataWalkDecoder::default();
    walk_from_metadata_typed(
        vec![(Kind::Commit, root)],
        OBJECT_BUDGET.into(),
        |kind, id| remember_type(&mut extension, kind, id),
        |id| pool.blob_envelope(id),
        |id, kind| pool.get_walk_metadata(id, kind, &mut decoder),
        WalkChecks {
            commit_tree: |_, _| Ok(()),
            gitlink: |id| crate::git_exchange::verify_gitlink_blob(pool, id),
        },
        WalkEvidence::Prune {
            base,
            reached_base: &mut reached_base,
        },
    )?;
    if !reached_base {
        return Err(invalid(
            "incremental transfer requires a strict ancestor base",
        ));
    }
    Ok(extension)
}

fn remember_type(
    objects: &mut BTreeMap<ObjectId, Kind>,
    kind: Kind,
    id: ObjectId,
) -> io::Result<()> {
    if objects.insert(id, kind).is_some_and(|prior| prior != kind) {
        return Err(invalid(
            "object appears with different types in a local transfer",
        ));
    }
    Ok(())
}

/// Whole-operation work can be shared across independent repository
/// walks without changing the existing per-walk frontier allowance.
#[derive(Clone, Copy)]
struct WalkLimits {
    work: usize,
    frontier: usize,
}
impl From<usize> for WalkLimits {
    fn from(limit: usize) -> Self {
        Self {
            work: limit,
            frontier: limit,
        }
    }
}

fn walk_from_metadata_typed(
    roots: Vec<(Kind, ObjectId)>,
    limits: WalkLimits,
    mut visit: impl FnMut(Kind, ObjectId) -> io::Result<()>,
    mut check_blob: impl FnMut(ObjectId) -> io::Result<()>,
    mut metadata: impl FnMut(ObjectId, Kind) -> io::Result<MetadataObject>,
    mut checks: WalkChecks<
        impl FnMut(ObjectId, ObjectId) -> io::Result<()>,
        impl FnMut(ObjectId) -> io::Result<()>,
    >,
    mut evidence: WalkEvidence<'_>,
) -> io::Result<VerifiedObjects> {
    struct TreeFinish {
        after: usize,
        id: ObjectId,
        height: u16,
    }
    fn complete_height(parent: Option<&mut TreeFinish>, height: u16) {
        if let Some(parent) = parent {
            parent.height = parent.height.max(height + 1);
        }
    }
    if roots.len() > limits.frontier {
        return Err(walk_budget("verification roots exceed the object budget"));
    }
    let mut pending: Vec<_> = roots.into_iter().map(|(kind, id)| (kind, id, 0)).collect();
    // A completed height is valid only for this verified graph walk.
    // A repeated edge still pays its path depth, without decoding the same
    // immutable tree again. None denotes an active DFS ancestor, not proof.
    let mut heights = HashMap::<ObjectId, Option<u16>>::new();
    let mut finishing = Vec::<TreeFinish>::new();
    let mut seen = HashSet::new();
    let mut checked_gitlinks = HashSet::new();
    let mut work = 0;
    let mut count = VerifiedObjects::default();
    loop {
        while finishing
            .last()
            .is_some_and(|frame| frame.after == pending.len())
        {
            let TreeFinish { id, height, .. } = finishing.pop().expect("frame exists");
            heights.insert(id, Some(height));
            evidence.completed_tree(id, height);
            complete_height(finishing.last_mut(), height);
        }
        let Some((kind, id, depth)) = pending.pop() else {
            break;
        };
        if let Some(height) = evidence.covered(kind, id)? {
            if kind == Kind::Tree {
                if depth + height > TREE_DEPTH {
                    return Err(invalid("tree closure exceeds depth 256"));
                }
                complete_height(finishing.last_mut(), height);
            }
            continue;
        }
        if kind == Kind::Tree {
            if depth > TREE_DEPTH {
                return Err(invalid("tree closure exceeds depth 256"));
            }
            match heights.entry(id) {
                std::collections::hash_map::Entry::Occupied(previous) => match previous.get() {
                    Some(height) if depth + *height <= TREE_DEPTH => {
                        complete_height(finishing.last_mut(), *height);
                        continue;
                    }
                    Some(_) => return Err(invalid("tree closure exceeds depth 256")),
                    None => return Err(invalid("tree closure contains an active ancestor")),
                },
                std::collections::hash_map::Entry::Vacant(entry) => {
                    entry.insert(None);
                    count.trees += 1;
                }
            }
        } else if !seen.insert((kind, id)) {
            continue;
        }
        work += 1;
        if work > limits.work || pending.len() > limits.frontier {
            return Err(walk_budget("object verification exceeds work budget"));
        }
        visit(kind, id)?;
        if kind == Kind::Blob {
            check_blob(id).map_err(|err| with_object(err, kind, id))?;
            count.blobs += 1;
            continue;
        }
        match metadata(id, kind).map_err(|err| with_object(err, kind, id))? {
            MetadataObject::Commit(commit) => {
                (checks.commit_tree)(id, commit.root)?;
                count.commits += 1;
                if pending.len() + commit.parents.len() + 1 > limits.frontier {
                    return Err(walk_budget("verification queue exceeds budget"));
                }
                for parent in commit.parents {
                    pending.push((Kind::Commit, parent, 0));
                }
                pending.push((Kind::Tree, commit.root, 1));
            }
            MetadataObject::Tree(tree) => {
                if pending.len() + tree.len() > limits.frontier {
                    return Err(walk_budget("verification queue exceeds budget"));
                }
                let after = pending.len();
                let mut has_directories = false;
                for entry in tree {
                    if entry.mode == Mode::Gitlink && checked_gitlinks.insert(entry.child) {
                        if checked_gitlinks.len() > limits.frontier {
                            return Err(walk_budget(
                                "Git submodule pins exceed verification budget",
                            ));
                        }
                        (checks.gitlink)(entry.child)
                            .map_err(|error| with_object(error, Kind::Blob, entry.child))?;
                    }
                    let kind = if entry.mode == Mode::Directory {
                        has_directories = true;
                        Kind::Tree
                    } else {
                        Kind::Blob
                    };
                    pending.push((kind, entry.child, depth + 1));
                }
                if has_directories {
                    finishing.push(TreeFinish {
                        after,
                        id,
                        height: 0,
                    });
                } else {
                    heights.insert(id, Some(0));
                    evidence.completed_tree(id, 0);
                    complete_height(finishing.last_mut(), 0);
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

#[derive(Debug)]
struct WalkBudget(&'static str);
impl std::fmt::Display for WalkBudget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for WalkBudget {}

pub(crate) fn is_walk_budget(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|source| source.is::<WalkBudget>())
}

fn walk_budget(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, WalkBudget(reason))
}

/// Verify both exact inputs together when they fit the proof's work ceiling.
/// Lack of joint capacity may retry the original two checks; data/shape
/// errors are never converted to a retry or a weaker verification.
pub(crate) fn pair_with_fallback<T>(
    left: ObjectId,
    right: ObjectId,
    mut verify: impl FnMut(Vec<(Kind, ObjectId)>) -> io::Result<T>,
) -> io::Result<()> {
    match verify(vec![(Kind::Commit, right), (Kind::Commit, left)]) {
        Ok(_) => Ok(()),
        Err(error) if is_walk_budget(&error) => {
            verify(vec![(Kind::Commit, left)])?;
            verify(vec![(Kind::Commit, right)])?;
            Ok(())
        }
        Err(error) => Err(error),
    }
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

#[cfg(test)]
fn walk_depth_reopen_reference(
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

#[cfg(test)]
mod frontier_tests {
    use super::*;
    use crate::{
        format::{Identity, TreeEntry},
        pool::LoosePool,
    };
    use std::{fs, path::Path, time::Instant};

    #[test]
    fn project_walk_checks_pinned_ancestor_on_first_visit() {
        let fixture = tempfile::tempdir().unwrap();
        let repo = Repository::initialize(fixture.path()).unwrap();
        let pool = repo.pool();
        let body = b"pinned bytes";
        let blob = pool.put_blob(body.as_slice(), body.len() as u64).unwrap();
        let tree = pool
            .put_metadata(&MetadataObject::Tree(vec![TreeEntry {
                name: b"tracked".to_vec(),
                mode: Mode::File,
                child: blob,
            }]))
            .unwrap();
        let empty = pool
            .put_metadata(&MetadataObject::Tree(Vec::new()))
            .unwrap();
        let who = Identity {
            name: b"Fixture".to_vec(),
            email: b"fixture@example.test".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        };
        let commit = |root, parents, message| {
            pool.put_metadata(&MetadataObject::Commit(crate::format::Commit {
                git_witness: None,
                root,
                parents,
                author: who.clone(),
                committer: who.clone(),
                message,
            }))
            .unwrap()
        };
        let ancestor = commit(tree, vec![], b"parent".to_vec());
        // Roots are pushed in sorted order. Require the child to be popped first
        // so that the other pinned Commit is first decoded as an ancestor.
        let child = (0..1024)
            .map(|n| commit(empty, vec![ancestor], format!("child {n}").into_bytes()))
            .find(|&id| id > ancestor)
            .unwrap();
        for deep in [false, true] {
            let pins = BTreeMap::from([(ancestor, tree), (child, empty)]);
            let counts =
                walk_project_pins(&repo, &pins, deep, OBJECT_BUDGET, OBJECT_BUDGET).unwrap();
            assert_eq!((counts.commits, counts.trees, counts.blobs), (2, 2, 1));
            let wrong = BTreeMap::from([(ancestor, empty), (child, empty)]);
            let error =
                walk_project_pins(&repo, &wrong, deep, OBJECT_BUDGET, OBJECT_BUDGET).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert!(error.to_string().contains(&ancestor.to_string()));
        }
    }

    #[test]
    fn typed_gitlinks_verify_exact_shape_without_banning_ordinary_blobs() {
        let fixture = tempfile::tempdir().unwrap();
        let repo = Repository::initialize(fixture.path()).unwrap();
        let pool = repo.pool();
        for (bytes, valid) in [
            (&[9u8; 20][..], true),
            (&[9u8; 32][..], true),
            (&[0u8; 20][..], false),
            (&[7u8; 21][..], false),
        ] {
            let child = pool.put_blob(bytes, bytes.len() as u64).unwrap();
            let tree = pool
                .put_metadata(&MetadataObject::Tree(vec![
                    TreeEntry {
                        name: b"ordinary".to_vec(),
                        mode: Mode::File,
                        child,
                    },
                    TreeEntry {
                        name: b"outside".to_vec(),
                        mode: Mode::Gitlink,
                        child,
                    },
                ]))
                .unwrap();
            // The ordinary Blob is valid independently. Its verification must
            // not suppress the stricter semantic check on the typed edge.
            assert!(pool.verify_blob(child).is_ok());
            let result = walk_in_pool(
                pool,
                vec![(Kind::Tree, tree)],
                |_, _| Ok(()),
                |id| pool.blob_envelope(id),
            );
            if valid {
                assert_eq!(result.unwrap().blobs, 1);
            } else {
                assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
            }
        }
    }

    fn nest(pool: &LoosePool, child: ObjectId) -> ObjectId {
        pool.put_metadata(&MetadataObject::Tree(vec![TreeEntry {
            name: b"nested".to_vec(),
            mode: Mode::Directory,
            child,
        }]))
        .unwrap()
    }

    fn compare(
        pool: &LoosePool,
        roots: &[(Kind, ObjectId)],
    ) -> io::Result<(usize, usize, usize, usize)> {
        let mut old_ids = HashSet::new();
        let mut new_ids = HashSet::new();
        let old = walk_depth_reopen_reference(
            pool,
            roots.to_vec(),
            |k, id| {
                old_ids.insert((k, id));
                Ok(())
            },
            |id| pool.verify_blob(id),
        );
        let new = walk_in_pool(
            pool,
            roots.to_vec(),
            |k, id| {
                new_ids.insert((k, id));
                Ok(())
            },
            |id| pool.verify_blob(id),
        );
        match (old, new) {
            (Ok(old), Ok(new)) => {
                assert_eq!(old_ids, new_ids);
                let raw = (old.commits, old.trees, old.blobs, old.tags);
                assert_eq!(raw, (new.commits, new.trees, new.blobs, new.tags));
                Ok(raw)
            }
            (Err(old), Err(new)) => {
                assert_eq!(old.kind(), new.kind());
                assert_eq!(old.to_string(), new.to_string());
                Err(new)
            }
            pairs => panic!("depth verification disagrees: {pairs:?}"),
        }
    }

    #[test]
    fn memo_keeps_exact_depth_limit_even_when_shared_tree_was_already_verified() {
        let root = tempfile::tempdir().unwrap();
        let pool = LoosePool::open(root.path()).unwrap();
        let data = pool.put_blob(&b"depth limit"[..], 11).unwrap();
        let leaf = pool
            .put_metadata(&MetadataObject::Tree(vec![TreeEntry {
                name: b"body".to_vec(),
                mode: Mode::File,
                child: data,
            }]))
            .unwrap();
        let mut top = leaf;
        let mut anchors = vec![(Kind::Tree, leaf)];
        for depth in 1..=TREE_DEPTH {
            top = nest(&pool, top);
            if depth % 13 == 0 {
                anchors.push((Kind::Tree, top));
            }
        }
        anchors.insert(0, (Kind::Tree, top));
        assert_eq!(
            compare(&pool, &anchors).unwrap(),
            (0, usize::from(TREE_DEPTH) + 1, 1, 0)
        );
        let too_deep = nest(&pool, top);
        anchors.insert(0, (Kind::Tree, too_deep));
        assert!(
            compare(&pool, &anchors)
                .unwrap_err()
                .to_string()
                .contains("depth")
        );
        anchors.reverse();
        assert!(
            compare(&pool, &anchors)
                .unwrap_err()
                .to_string()
                .contains("depth")
        );
    }

    #[test]
    fn height_of_an_alias_keeps_its_already_verified_descendants() {
        let root = tempfile::tempdir().unwrap();
        let pool = LoosePool::open(root.path()).unwrap();
        let leaf = pool
            .put_metadata(&MetadataObject::Tree(Vec::new()))
            .unwrap();
        let mut long = leaf;
        for _ in 0..250 {
            long = nest(&pool, long);
        }
        let alias = nest(&pool, long);
        let mut too_deep = alias;
        for _ in 0..6 {
            too_deep = nest(&pool, too_deep);
        }
        // Pop long, then its alias, then the same alias under a deeper
        // enclosing tree. The alias height must retain all cached edges.
        let shallow = vec![(Kind::Tree, alias), (Kind::Tree, long)];
        assert!(compare(&pool, &shallow).is_ok());
        let invalid = vec![
            (Kind::Tree, too_deep),
            (Kind::Tree, alias),
            (Kind::Tree, long),
        ];
        assert!(
            compare(&pool, &invalid)
                .unwrap_err()
                .to_string()
                .contains("depth")
        );
    }

    #[test]
    fn shared_graphs_keep_exact_inventory_across_varied_root_order_and_shapes() {
        let root = tempfile::tempdir().unwrap();
        let pool = LoosePool::open(root.path()).unwrap();
        let mut state = 1_040_723_997u64;
        let mut next = |limit: usize| {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            ((state >> 32) as usize) % limit
        };
        let blobs = (0..12u8)
            .map(|n| pool.put_blob(&[n; 128][..], 128).unwrap())
            .collect::<Vec<_>>();
        let mut trees = vec![
            pool.put_metadata(&MetadataObject::Tree(Vec::new()))
                .unwrap(),
        ];
        for _ in 0..90 {
            let mut entries = Vec::new();
            for index in 0..next(7) {
                let dir = next(4) != 0;
                entries.push(TreeEntry {
                    name: format!("entry-{index:02}").into_bytes(),
                    mode: if dir { Mode::Directory } else { Mode::File },
                    child: if dir {
                        trees[next(trees.len())]
                    } else {
                        blobs[next(blobs.len())]
                    },
                });
            }
            trees.push(pool.put_metadata(&MetadataObject::Tree(entries)).unwrap());
        }
        for _ in 0..24 {
            let mut roots = (0..18)
                .map(|_| (Kind::Tree, trees[next(trees.len())]))
                .collect::<Vec<_>>();
            let forward = compare(&pool, &roots).unwrap();
            roots.reverse();
            assert_eq!(compare(&pool, &roots).unwrap(), forward);
        }
    }

    pub(super) fn import_tree(pool: &LoosePool, at: &Path) -> ObjectId {
        let mut entries = Vec::new();
        for item in fs::read_dir(at).unwrap() {
            let item = item.unwrap();
            let meta = item.file_type().unwrap();
            let name = item
                .file_name()
                .into_string()
                .expect("fixture names are portable")
                .into_bytes();
            let (mode, child) = if meta.is_dir() {
                (Mode::Directory, import_tree(pool, &item.path()))
            } else {
                assert!(meta.is_file());
                let file = fs::File::open(item.path()).unwrap();
                let bytes = file.metadata().unwrap().len();
                (Mode::File, pool.put_blob(file, bytes).unwrap())
            };
            entries.push(TreeEntry { name, mode, child });
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        pool.put_metadata(&MetadataObject::Tree(entries)).unwrap()
    }

    #[test]
    #[ignore = "physical verified-frontier A/B; explicit source corpus, scratch and optimized build"]
    fn verify_shared_depth_frontier_holdout() {
        let scratch = std::env::var_os("RAVEL_VERIFY_SCRATCH").expect("explicit scratch");
        let corpus = std::env::var_os("RAVEL_VERIFY_CORPUS").expect("explicit source corpus");
        let root = tempfile::tempdir_in(scratch).unwrap();
        let pool = LoosePool::open(root.path()).unwrap();
        let body = import_tree(&pool, Path::new(&corpus));
        let root_at = |tree| {
            let who = Identity {
                name: b"Fixture".to_vec(),
                email: b"fixture@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            };
            pool.put_metadata(&MetadataObject::Commit(crate::format::Commit {
                git_witness: None,
                root: tree,
                parents: Vec::new(),
                author: who.clone(),
                committer: who,
                message: b"frontier fixture".to_vec(),
            }))
            .unwrap()
        };
        let regular = vec![(Kind::Commit, root_at(body))];
        let mut depth = vec![(Kind::Commit, root_at(body))];
        let mut current = body;
        for _ in 0..32 {
            current = nest(&pool, current);
            depth.insert(0, (Kind::Commit, root_at(current)));
        }
        let mut same_depth = Vec::new();
        for n in 0u8..32 {
            let selector = [n; 32];
            let blob = pool.put_blob(&selector[..], selector.len() as u64).unwrap();
            let outer = pool
                .put_metadata(&MetadataObject::Tree(vec![
                    TreeEntry {
                        name: b"marker".to_vec(),
                        mode: Mode::File,
                        child: blob,
                    },
                    TreeEntry {
                        name: b"source".to_vec(),
                        mode: Mode::Directory,
                        child: body,
                    },
                ]))
                .unwrap();
            same_depth.push((Kind::Commit, root_at(outer)));
        }
        for (family, roots) in [
            ("single-tree", &regular),
            ("same-depth-history", &same_depth),
            ("repeated-depths", &depth),
        ] {
            let expected = compare(&pool, roots).unwrap();
            for round in 0..8 {
                for memo in if round % 2 == 0 {
                    [false, true]
                } else {
                    [true, false]
                } {
                    let start = Instant::now();
                    let mut tree_reads = 0;
                    let tree_visit = |kind, _| {
                        tree_reads += usize::from(kind == Kind::Tree);
                        Ok(())
                    };
                    let counts = if memo {
                        walk_in_pool(&pool, roots.clone(), tree_visit, |id| pool.verify_blob(id))
                    } else {
                        walk_depth_reopen_reference(&pool, roots.clone(), tree_visit, |id| {
                            pool.verify_blob(id)
                        })
                    }
                    .unwrap();
                    assert_eq!(
                        (counts.commits, counts.trees, counts.blobs, counts.tags),
                        expected
                    );
                    println!(
                        "frontier,{family},{round},{},{},{},{},{tree_reads},{:.3}",
                        memo as u8,
                        counts.commits,
                        counts.trees,
                        counts.blobs,
                        start.elapsed().as_secs_f64() * 1000.
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod pair_tests {
    use super::*;

    #[test]
    fn pair_retries_only_a_typed_work_limit_and_keeps_independent_order() {
        let left = ObjectId([1; 32]);
        let right = ObjectId([2; 32]);
        let mut calls = Vec::new();
        pair_with_fallback(left, right, |roots| {
            calls.push(roots.clone());
            if roots.len() > 1 {
                return Err(walk_budget("verification queue exceeds budget"));
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(
            calls,
            [
                vec![(Kind::Commit, right), (Kind::Commit, left)],
                vec![(Kind::Commit, left)],
                vec![(Kind::Commit, right)]
            ]
        );
        let mut calls = 0;
        let invalid = pair_with_fallback(left, right, |_| {
            calls += 1;
            // Even a matching string is not a trusted work-cap witness.
            Err::<(), _>(invalid("verification queue exceeds budget"))
        })
        .unwrap_err();
        assert_eq!(calls, 1);
        assert_eq!(invalid.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn pair_proves_shared_content_once_and_does_not_hide_an_invalid_right_root() {
        use crate::format::{Commit, Identity, TreeEntry};
        let root = tempfile::tempdir().unwrap();
        let repo = Repository::initialize(root.path()).unwrap();
        let pool = repo.pool();
        let common = pool.put_blob(&b"shared proof"[..], 12).unwrap();
        let short = pool.put_blob(&b"one side"[..], 8).unwrap();
        let tree = |entries: Vec<(&str, ObjectId)>| {
            pool.put_metadata(&MetadataObject::Tree(
                entries
                    .into_iter()
                    .map(|(name, child)| TreeEntry {
                        name: name.as_bytes().to_vec(),
                        mode: Mode::File,
                        child,
                    })
                    .collect(),
            ))
            .unwrap()
        };
        let who = Identity {
            name: b"Fixture".to_vec(),
            email: b"fixture@example.test".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        };
        let commit = |root, parents| {
            pool.put_metadata(&MetadataObject::Commit(Commit {
                git_witness: None,
                root,
                parents,
                author: who.clone(),
                committer: who.clone(),
                message: b"verified".to_vec(),
            }))
            .unwrap()
        };
        let base = commit(tree(vec![("base", common)]), Vec::new());
        let a = commit(tree(vec![("added", short), ("base", common)]), vec![base]);
        let b = commit(tree(vec![("base", common), ("right", short)]), vec![base]);
        let mut checked = Vec::new();
        pair_with_fallback(a, b, |roots| {
            walk_with_blob_check(
                &repo,
                roots,
                |_, _| Ok(()),
                |id| {
                    checked.push(id);
                    pool.verify_blob(id)
                },
            )
        })
        .unwrap();
        assert_eq!(checked.len(), 2);
        assert!(checked.contains(&common) && checked.contains(&short));
        let missing = commit(
            tree(vec![("base", common), ("right", ObjectId([9; 32]))]),
            vec![base],
        );
        assert_eq!(
            repo.verify_commit_pair(a, missing).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        assert!(repo.branches().unwrap().is_empty());
    }

    #[test]
    #[ignore = "optimized pair verification on an explicitly selected real source corpus"]
    fn joint_exact_closure_holdout() {
        use super::frontier_tests::import_tree;
        use crate::{
            format::{Commit, Identity, TreeEntry},
            pool::LoosePool,
        };
        use std::{path::Path, time::Instant};
        let scratch = std::env::var_os("RAVEL_VERIFY_SCRATCH").expect("explicit scratch");
        let data = std::env::var_os("RAVEL_VERIFY_CORPUS").expect("explicit corpus");
        let p = Path::new(&data);
        let dir = tempfile::tempdir_in(scratch).unwrap();
        let pool = LoosePool::open(dir.path()).unwrap();
        let identity = Identity {
            name: b"Fixture".to_vec(),
            email: b"fixture@example.test".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        };
        let commit = |root, parents| {
            pool.put_metadata(&MetadataObject::Commit(Commit {
                git_witness: None,
                root,
                parents,
                author: identity.clone(),
                committer: identity.clone(),
                message: b"joint".to_vec(),
            }))
            .unwrap()
        };
        let source = import_tree(&pool, &p.join("src"));
        let tests = import_tree(&pool, &p.join("tests"));
        let nested = import_tree(&pool, p);
        let base = commit(nested, Vec::new());
        let decorate = |which, b: &[u8]| {
            let extra = pool.put_blob(b, b.len() as u64).unwrap();
            let outer = pool
                .put_metadata(&MetadataObject::Tree(vec![
                    TreeEntry {
                        name: b"difference".to_vec(),
                        mode: Mode::File,
                        child: extra,
                    },
                    TreeEntry {
                        name: b"source".to_vec(),
                        mode: Mode::Directory,
                        child: which,
                    },
                ]))
                .unwrap();
            commit(outer, vec![base])
        };
        let left = decorate(nested, b"left edit");
        let right = decorate(nested, b"right edit");
        for (family, left, right) in [
            ("shared-ravel-branches", left, right),
            (
                "independent-source-and-tests",
                commit(source, vec![]),
                commit(tests, vec![]),
            ),
        ] {
            let mut expected = HashSet::new();
            for id in [left, right] {
                walk_in_pool(
                    &pool,
                    vec![(Kind::Commit, id)],
                    |k, id| {
                        expected.insert((k, id));
                        Ok(())
                    },
                    |id| pool.verify_blob(id),
                )
                .unwrap();
            }
            let mut combined = HashSet::new();
            pair_with_fallback(left, right, |roots| {
                walk_in_pool(
                    &pool,
                    roots,
                    |k, id| {
                        combined.insert((k, id));
                        Ok(())
                    },
                    |id| pool.verify_blob(id),
                )
            })
            .unwrap();
            assert_eq!(expected, combined);
            for round in 0..8 {
                for joint in if round % 2 == 0 {
                    [false, true]
                } else {
                    [true, false]
                } {
                    let mut reads = 0;
                    let mut read = |roots| {
                        walk_in_pool(
                            &pool,
                            roots,
                            |_, _| Ok(()),
                            |id| {
                                reads += 1;
                                pool.verify_blob(id)
                            },
                        )
                    };
                    let begin = Instant::now();
                    if joint {
                        pair_with_fallback(left, right, &mut read).unwrap();
                    } else {
                        read(vec![(Kind::Commit, left)]).unwrap();
                        read(vec![(Kind::Commit, right)]).unwrap();
                    }
                    println!(
                        "joint,{family},{round},{},{reads},{:.3}",
                        joint as u8,
                        begin.elapsed().as_secs_f64() * 1000.
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod parallel_blob_tests {
    use super::*;

    fn object_file(root: &std::path::Path, id: ObjectId) -> std::path::PathBuf {
        let hex = id.to_string();
        let mut found = Vec::new();
        let mut pending = vec![root.to_path_buf()];
        while let Some(dir) = pending.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    pending.push(path);
                } else if path.file_name().and_then(|n| n.to_str()) == Some(&hex[2..]) {
                    found.push(path);
                }
            }
        }
        assert_eq!(found.len(), 1, "{hex}");
        found.pop().unwrap()
    }

    #[test]
    fn a_full_wave_reports_the_missing_object_not_its_flush_boundary() {
        let temp = tempfile::tempdir().unwrap();
        let repo = Repository::initialize(temp.path()).unwrap();
        let good = repo.pool().put_blob(b"fixture".as_slice(), 7).unwrap();
        let missing = ObjectId([42; 32]);
        assert_ne!(good, missing);
        let fail = verify_in_batches(&repo, true, |check| {
            for at in 0..2048 {
                let id = if at == 15 { missing } else { good };
                // The production graph walker adds context for the current
                // object. An earlier parallel failure must replace it.
                check(id).map_err(|error| with_object(error, Kind::Blob, id))?;
            }
            Ok(())
        })
        .unwrap_err()
        .to_string();
        assert!(fail.contains(&missing.to_string()), "{fail}");
        assert!(!fail.contains(&good.to_string()), "{fail}");
    }

    #[test]
    fn parallel_blob_proofs_report_the_earliest_listed_failure() {
        let temp = tempfile::tempdir().unwrap();
        let pool = crate::pool::LoosePool::open(temp.path()).unwrap();
        let blobs: Vec<_> = (0..1200u32)
            .map(|n| {
                let body = format!("blob number {n}\n").repeat(1 + n as usize % 7);
                pool.put_blob(body.as_bytes(), body.len() as u64).unwrap()
            })
            .collect();
        verify_blobs_parallel(&pool, &blobs).unwrap();
        // Same length, different bytes: only a full rehash can notice.
        for &index in &[1100usize, 300] {
            let path = object_file(temp.path(), blobs[index]);
            let mut bytes = std::fs::read(&path).unwrap();
            let last = bytes.len() - 2;
            bytes[last] ^= 0x55;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
            }
            std::fs::write(&path, bytes).unwrap();
        }
        for _ in 0..8 {
            let sequential = blobs
                .iter()
                .try_for_each(|&id| pool.verify_blob(id))
                .unwrap_err()
                .to_string();
            let parallel = verify_blobs_parallel(&pool, &blobs).unwrap_err();
            assert_eq!(parallel.id, blobs[300]);
            assert_eq!(parallel.error.to_string(), sequential);
            let message = parallel.contextual().to_string();
            assert!(message.contains(&blobs[300].to_string()));
            assert!(!message.contains(&blobs[1100].to_string()));
        }
        let mut reversed = blobs.clone();
        reversed.reverse();
        assert_eq!(
            verify_blobs_parallel(&pool, &reversed).unwrap_err().id,
            blobs[1100]
        );
        verify_blobs_parallel(&pool, &blobs[..300]).unwrap();
    }
}
