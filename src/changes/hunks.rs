//! Exact text-hunk partitions of one immutable Change file. The existing
//! bounded merge differ and verifier are shared, not approximated.
use crate::{
    format::Mode,
    history::load_commit,
    merge::{Hunk, combine_text, hunks},
    object::ObjectId,
    path::RepoPath,
    repository::Repository,
    restore::tree_entry,
    text_diff::TEXT_LIMIT,
};
use serde::Serialize;
use std::{collections::BTreeSet, io};

type Node = (Mode, ObjectId);
type Partition = (Node, Node);

#[derive(Debug, Serialize)]
pub struct ChangeHunkPlan {
    pub revision: String,
    pub path: String,
    pub base_blob: String,
    pub proposed_blob: String,
    pub hunks: Vec<ChangeHunk>,
}

#[derive(Debug, Serialize)]
pub struct ChangeHunk {
    pub id: String,
    /// One-based, including the position just beyond the final base line.
    pub base_line: usize,
    pub removed: Vec<String>,
    pub inserted: Vec<String>,
}

#[derive(Clone, Copy)]
pub(super) struct HunkSelection<'a> {
    pub path: &'a RepoPath,
    pub ids: &'a [ObjectId],
}

impl Repository {
    pub fn change_hunk_plan(
        &self,
        revision: ObjectId,
        path: &RepoPath,
    ) -> io::Result<ChangeHunkPlan> {
        let frozen = self.change_revision(revision)?;
        let base = load_commit(self, frozen.base)?;
        let next = load_commit(self, frozen.proposed)?;
        let before = tree_entry(self, base.root, path)?;
        let after = tree_entry(self, next.root, path)?;
        let checked = ExactHunks::read(self, revision, path, before, after)?;
        let lines = lines(&checked.before)?;
        let mut extracted = Vec::with_capacity(checked.hunks.len());
        for (id, hunk) in checked.ids.iter().zip(&checked.hunks) {
            extracted.push(ChangeHunk {
                id: id.to_string(),
                base_line: hunk.start + 1,
                removed: lines
                    .get(hunk.start..hunk.end)
                    .ok_or_else(|| invalid("hunk is outside the exact base file"))?
                    .iter()
                    .map(|line| (*line).to_owned())
                    .collect(),
                inserted: hunk.replacement.clone(),
            });
        }
        Ok(ChangeHunkPlan {
            revision: revision.to_string(),
            path: path.as_str().to_owned(),
            base_blob: checked.base_id.to_string(),
            proposed_blob: checked.proposed_id.to_string(),
            hunks: extracted,
        })
    }

    pub(super) fn partition_change_hunks(
        &self,
        revision: ObjectId,
        selection: HunkSelection<'_>,
        before: Option<Node>,
        after: Option<Node>,
    ) -> io::Result<Partition> {
        // Refuse too many IDs before reading or allocating file content.
        if !(1..=256).contains(&selection.ids.len()) {
            return Err(invalid("select 1–256 exact hunk IDs from one file"));
        }
        let wanted: BTreeSet<_> = selection.ids.iter().copied().collect();
        if wanted.len() != selection.ids.len() {
            return Err(invalid("split contains duplicate hunk IDs"));
        }
        let exact = ExactHunks::read(self, revision, selection.path, before, after)?;
        let mut missed = wanted.clone();
        for id in &exact.ids {
            missed.remove(id);
        }
        if !missed.is_empty() {
            return Err(invalid(
                "hunk ID is not in the exact selected file and revision",
            ));
        }
        if wanted.len() == exact.hunks.len() {
            return Err(invalid(
                "leave at least one hunk in the remainder, or select the whole path",
            ));
        }
        let original = lines(&exact.before)?;
        let pair = |take| {
            apply(
                &original,
                exact
                    .hunks
                    .iter()
                    .zip(&exact.ids)
                    .filter_map(|(hunk, id)| (wanted.contains(id) == take).then_some(hunk)),
            )
        };
        let first = pair(true)?;
        let remainder = pair(false)?;
        if first == exact.before
            || remainder == exact.before
            || combine_text(&exact.before, &first, &remainder).as_deref()
                != Some(exact.after.as_slice())
        {
            return Err(invalid(
                "selected hunks do not recombine exactly with the native merge planner",
            ));
        }
        let store = |bytes: &[u8]| {
            self.pool()
                .put_blob(bytes, bytes.len() as u64)
                .map(|id| (exact.mode, id))
        };
        Ok((store(&first)?, store(&remainder)?))
    }
}

struct ExactHunks {
    mode: Mode,
    base_id: ObjectId,
    proposed_id: ObjectId,
    before: Vec<u8>,
    after: Vec<u8>,
    hunks: Vec<Hunk>,
    ids: Vec<ObjectId>,
}

impl ExactHunks {
    fn read(
        repo: &Repository,
        revision: ObjectId,
        path: &RepoPath,
        old: Option<Node>,
        new: Option<Node>,
    ) -> io::Result<Self> {
        let (Some((mode, base_id)), Some((new_mode, proposed_id))) = (old, new) else {
            return Err(invalid(
                "hunk selection needs a file present before and after",
            ));
        };
        if mode != new_mode
            || !matches!(mode, Mode::File | Mode::Executable)
            || base_id == proposed_id
        {
            return Err(invalid(
                "hunk selection needs changed content in the same file mode",
            ));
        }
        let before = checked_text_blob(repo, base_id)?;
        let after = checked_text_blob(repo, proposed_id)?;
        let hunks = hunks(&before, &after)
            .filter(|items| !items.is_empty())
            .ok_or_else(|| invalid("exact text hunks are unavailable for this file"))?;
        if apply(&lines(&before)?, &hunks)? != after {
            return Err(invalid("checked hunks do not recreate the proposed file"));
        }
        let ids = hunks
            .iter()
            .map(|hunk| hunk_id(revision, path, hunk))
            .collect();
        Ok(Self {
            mode,
            base_id,
            proposed_id,
            before,
            after,
            hunks,
            ids,
        })
    }
}

fn hunk_id(revision: ObjectId, path: &RepoPath, hunk: &Hunk) -> ObjectId {
    let mut hash = blake3::Hasher::new();
    hash.update(b"RAVEL\0CHANGE-HUNK\0v1\0");
    hash.update(&revision.0);
    hash.update(&(path.as_str().len() as u64).to_le_bytes());
    hash.update(path.as_str().as_bytes());
    hash.update(&(hunk.start as u64).to_le_bytes());
    hash.update(&(hunk.end as u64).to_le_bytes());
    for line in &hunk.replacement {
        hash.update(&(line.len() as u64).to_le_bytes());
        hash.update(line.as_bytes());
    }
    ObjectId(*hash.finalize().as_bytes())
}

fn checked_text_blob(repo: &Repository, id: ObjectId) -> io::Result<Vec<u8>> {
    let len = repo.pool().blob_length(id)?;
    if len > TEXT_LIMIT as u64 {
        return Err(invalid("text hunk file exceeds its byte budget"));
    }
    let mut body = Vec::with_capacity(len as usize);
    repo.pool().copy_blob_sized(id, len, &mut body)?;
    Ok(body)
}

fn lines(bytes: &[u8]) -> io::Result<Vec<&str>> {
    Ok(std::str::from_utf8(bytes)
        .map_err(|_| invalid("exact hunks require UTF-8 text"))?
        .split_inclusive('\n')
        .collect())
}

fn apply<'a>(base: &[&str], hunks: impl IntoIterator<Item = &'a Hunk>) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut cursor = 0;
    for hunk in hunks {
        if hunk.start > hunk.end || hunk.end > base.len() {
            return Err(invalid("hunk exceeds the exact base file"));
        }
        for line in base
            .get(cursor..hunk.start)
            .ok_or_else(|| invalid("hunks overlap in the exact base file"))?
        {
            bytes.extend_from_slice(line.as_bytes());
        }
        for line in &hunk.replacement {
            bytes.extend_from_slice(line.as_bytes());
        }
        cursor = hunk.end;
    }
    for line in &base[cursor..] {
        bytes.extend_from_slice(line.as_bytes());
    }
    Ok(bytes)
}

fn invalid(why: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, why)
}
