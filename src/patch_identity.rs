//! Content identity of the change a native Commit introduces.
//!
//! A Commit ID names one exact snapshot and its ancestry. The same logical
//! edit can appear under many Commit IDs: a cherry-pick onto a release
//! branch, a replayed or restacked Change, a squash that folds it into a
//! larger Commit, or an imported Git backport. A patch identity names the
//! edit itself, independent of where it was applied, so those copies can be
//! found exactly and without heuristics about authors, messages or dates.
//!
//! The signature of a non-merge Commit is the multiset of **fragments** it
//! introduces relative to its first parent (or to absence for a root):
//!
//! - a text **hunk**: one maximal run of removed and added lines between
//!   unchanged lines, keyed by its path and exact line bytes but not by its
//!   line numbers, so the same hunk applied at a shifted position matches;
//! - an opaque **file** edit for binary, oversized or undiffable content,
//!   keyed by path and both exact Blob identities;
//! - a **mode** edit, including file creation and removal, keyed by path and
//!   both modes.
//!
//! Every fragment also has an exact inverse key, so a revert is recognized as
//! the inverse multiset. Substantial text hunks additionally carry a
//! path-free key, used only by explicit relocated searches (a fix applied to
//! a moved or vendored copy). Keys are domain-separated BLAKE3 digests with
//! length-prefixed fields; the version string is part of every digest.
//!
//! Matching is exact on these keys. It never infers that a reworded, conflict-
//! resolved or reimplemented edit is the same change: such a copy shows as a
//! partial match with the exact fraction of fragments carried.
use crate::{
    format::Mode,
    history::load_commit,
    object::ObjectId,
    path::RepoPath,
    repository::Repository,
    text_diff::{EditKind, TextKind, compare_review_lines},
    transition::{Files, ordered_files},
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt, io,
};

pub const PATCH_IDENTITY_VERSION: &str = "ravel patch identity v1";
/// A path-free key is admitted only for hunks with this many non-blank bytes,
/// so a relocated search does not match trivial lines such as a lone brace.
const RELOCATABLE_BYTES: usize = 24;
/// Tree work admitted for one Commit's first-parent comparison.
const TREE_BUDGET: usize = 2_000_000;
/// Fragments admitted for one Commit; larger Commits refuse rather than
/// silently truncating their identity.
pub const MAX_FRAGMENTS: usize = 100_000;

#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct Key(pub [u8; 32]);

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.0 {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl Serialize for Key {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FragmentKind {
    Hunk,
    File,
    Mode,
}

#[derive(Clone, Debug, Serialize)]
pub struct Fragment {
    pub path: String,
    pub kind: FragmentKind,
    pub key: Key,
    #[serde(skip)]
    pub inverse: Key,
    /// Path-free key and its inverse for a substantial text hunk.
    #[serde(skip)]
    pub relocatable: Option<(Key, Key)>,
    /// Path-scoped keys of the substantial removed and added lines, used
    /// only to measure line-level similarity when no whole fragment matches.
    #[serde(skip)]
    pub lines: Vec<Key>,
    pub removed: usize,
    pub added: usize,
}

#[derive(Clone, Debug)]
pub struct PatchSignature {
    pub commit: ObjectId,
    pub parent: Option<ObjectId>,
    /// Merge Commits have no signature of their own: their first-parent
    /// difference repeats the merged history's changes, which ancestry
    /// already describes.
    pub merge: bool,
    pub identity: Key,
    pub inverse_identity: Key,
    pub fragments: Vec<Fragment>,
}

impl PatchSignature {
    pub fn is_empty(&self) -> bool {
        self.fragments.is_empty()
    }

    /// Exact paths whose entries this Commit changes.
    pub fn paths(&self) -> BTreeSet<&str> {
        self.fragments.iter().map(|f| f.path.as_str()).collect()
    }

    fn keys(&self) -> Multiset {
        Multiset::from_keys(self.fragments.iter().map(|f| f.key))
    }

    fn inverse_keys(&self) -> Multiset {
        Multiset::from_keys(self.fragments.iter().map(|f| f.inverse))
    }
}

/// How a candidate Commit's own change relates to a target change.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Relation {
    /// The candidate is the target Commit itself.
    Same,
    /// Exactly the same multiset of fragments (a clean cherry-pick, replay
    /// or rebase of the target).
    Equivalent,
    /// Every target fragment plus others (a squash or combined backport).
    Contains,
    /// Exactly the inverse multiset (a clean revert).
    Reverts,
    /// Every inverse fragment plus others (a revert folded into a larger edit).
    ContainsRevert,
    /// Some, not all, target fragments (for example a conflict-resolved pick).
    Partial,
    /// Some, not all, inverse fragments.
    PartialRevert,
    /// No whole fragment, but at least half of the target's substantial
    /// line edits at the same paths (a hand-adapted copy). `matched` and
    /// `total` count line edits, not fragments.
    Similar,
    /// Only path-free matches of substantial hunks (explicit relocated search).
    Relocated,
}

impl Relation {
    pub fn carries(self) -> bool {
        matches!(self, Self::Same | Self::Equivalent | Self::Contains)
    }

    pub fn reverts(self) -> bool {
        matches!(self, Self::Reverts | Self::ContainsRevert)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct Match {
    pub relation: Relation,
    /// Target fragments found (or whose inverses were found).
    pub matched: usize,
    pub total: usize,
    /// Fragments the candidate introduces in all.
    pub candidate_fragments: usize,
}

#[derive(Default)]
struct Multiset(BTreeMap<Key, usize>);

impl Multiset {
    fn from_keys(keys: impl Iterator<Item = Key>) -> Self {
        let mut set = Self::default();
        for key in keys {
            *set.0.entry(key).or_default() += 1;
        }
        set
    }

    /// Size of the multiset intersection.
    fn overlap(&self, other: &Self) -> usize {
        self.0
            .iter()
            .map(|(key, n)| other.0.get(key).map_or(0, |m| (*n).min(*m)))
            .sum()
    }
}

/// Compare a candidate's own change with the target's. `None` means no
/// exact fragment of the target (or of its inverse) appears in the candidate.
pub fn relate(
    target: &PatchSignature,
    candidate: &PatchSignature,
    relocated: bool,
) -> Option<Match> {
    if target.commit == candidate.commit {
        return Some(Match {
            relation: Relation::Same,
            matched: target.fragments.len(),
            total: target.fragments.len(),
            candidate_fragments: candidate.fragments.len(),
        });
    }
    if target.is_empty() || candidate.is_empty() || candidate.merge {
        return None;
    }
    let total = target.fragments.len();
    let size = candidate.fragments.len();
    let mine = candidate.keys();
    let forward = target.keys().overlap(&mine);
    let backward = target.inverse_keys().overlap(&mine);
    let result = |relation, matched| {
        Some(Match {
            relation,
            matched,
            total,
            candidate_fragments: size,
        })
    };
    // Exact identities decide equality directly; overlap decides containment.
    if candidate.identity == target.identity {
        return result(Relation::Equivalent, total);
    }
    if candidate.identity == target.inverse_identity {
        return result(Relation::Reverts, total);
    }
    if forward == total {
        return result(Relation::Contains, total);
    }
    if backward == total {
        return result(Relation::ContainsRevert, total);
    }
    // A partial carry outranks a partial revert; the counts stay exact.
    if forward > 0 && substantial_overlap(target, &mine, false) {
        return result(Relation::Partial, forward);
    }
    if backward > 0 && substantial_overlap(target, &mine, true) {
        return result(Relation::PartialRevert, backward);
    }
    let wanted = Multiset::from_keys(
        target
            .fragments
            .iter()
            .flat_map(|f| f.lines.iter().copied()),
    );
    let lines: usize = wanted.0.values().sum();
    if lines > 0 {
        let found = wanted.overlap(&Multiset::from_keys(
            candidate
                .fragments
                .iter()
                .flat_map(|f| f.lines.iter().copied()),
        ));
        if found * 2 >= lines {
            return Some(Match {
                relation: Relation::Similar,
                matched: found,
                total: lines,
                candidate_fragments: size,
            });
        }
    }
    if relocated {
        let theirs = Multiset::from_keys(
            candidate
                .fragments
                .iter()
                .filter_map(|f| f.relocatable.map(|(key, _)| key)),
        );
        let moved = Multiset::from_keys(
            target
                .fragments
                .iter()
                .filter_map(|f| f.relocatable.map(|(key, _)| key)),
        )
        .overlap(&theirs);
        if moved > 0 {
            return result(Relation::Relocated, moved);
        }
    }
    None
}

/// A partial match must include at least one substantial hunk or an opaque
/// file edit; a shared blank line or version-bump-sized edit is not enough.
fn substantial_overlap(target: &PatchSignature, candidate: &Multiset, inverse: bool) -> bool {
    target.fragments.iter().any(|f| {
        let key = if inverse { f.inverse } else { f.key };
        candidate.0.contains_key(&key) && (f.kind == FragmentKind::File || f.relocatable.is_some())
    })
}

impl Repository {
    /// Compute the patch identity of one exact Commit. Read-only.
    pub fn patch_signature(&self, commit: ObjectId) -> io::Result<PatchSignature> {
        let current = load_commit(self, commit)?;
        let parent = current.parents.first().copied();
        if current.parents.len() > 1 {
            let empty = digest_keys(std::iter::empty());
            return Ok(PatchSignature {
                commit,
                parent,
                merge: true,
                identity: empty,
                inverse_identity: empty,
                fragments: Vec::new(),
            });
        }
        let (before, after) = match parent {
            Some(parent) => {
                let base = load_commit(self, parent)?.root;
                let mut budget = TREE_BUDGET;
                crate::tree_review::changed_tree_files(self, base, current.root, &mut budget)?
            }
            None => (Files::new(), self.tree_files(Some(commit))?),
        };
        let fragments = self.fragments_between(&before, &after, &BTreeMap::new())?;
        Ok(PatchSignature {
            commit,
            parent,
            merge: false,
            identity: digest_keys(fragments.iter().map(|f| f.key)),
            inverse_identity: digest_keys(fragments.iter().map(|f| f.inverse)),
            fragments,
        })
    }

    /// The identity of an unpublished change between two file maps, for
    /// example a speculative replay. `pending` supplies bytes for Blob IDs
    /// that exist only in memory; the result names no Commit.
    pub fn speculative_signature(
        &self,
        before: &Files,
        after: &Files,
        pending: &BTreeMap<ObjectId, Vec<u8>>,
    ) -> io::Result<PatchSignature> {
        let fragments = self.fragments_between(before, after, pending)?;
        Ok(PatchSignature {
            commit: ObjectId([0; 32]),
            parent: None,
            merge: false,
            identity: digest_keys(fragments.iter().map(|f| f.key)),
            inverse_identity: digest_keys(fragments.iter().map(|f| f.inverse)),
            fragments,
        })
    }

    fn fragments_between(
        &self,
        before: &Files,
        after: &Files,
        pending: &BTreeMap<ObjectId, Vec<u8>>,
    ) -> io::Result<Vec<Fragment>> {
        let mut fragments = Vec::new();
        for (path, old, new) in ordered_files(before, after) {
            if old == new {
                continue;
            }
            self.path_fragments(path, old, new, pending, &mut fragments)?;
            if fragments.len() > MAX_FRAGMENTS {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Commit introduces more patch fragments than one identity admits",
                ));
            }
        }
        fragments.sort_by(|a, b| (&a.path, a.kind, a.key).cmp(&(&b.path, b.kind, b.key)));
        Ok(fragments)
    }

    fn blob_text(
        &self,
        id: ObjectId,
        pending: &BTreeMap<ObjectId, Vec<u8>>,
    ) -> io::Result<Option<Vec<u8>>> {
        match pending.get(&id) {
            Some(bytes) if bytes.len() <= crate::text_diff::TEXT_LIMIT => Ok(Some(bytes.clone())),
            Some(_) => Ok(None),
            None => self.content(id),
        }
    }

    fn path_fragments(
        &self,
        path: &RepoPath,
        old: Option<(Mode, ObjectId)>,
        new: Option<(Mode, ObjectId)>,
        pending: &BTreeMap<ObjectId, Vec<u8>>,
        out: &mut Vec<Fragment>,
    ) -> io::Result<()> {
        let path = path.as_str();
        let old_mode = old.map(|(mode, _)| mode);
        let new_mode = new.map(|(mode, _)| mode);
        if old_mode != new_mode {
            out.push(mode_fragment(path, old_mode, new_mode));
        }
        let old_blob = old.map(|(_, id)| id);
        let new_blob = new.map(|(_, id)| id);
        if old_blob == new_blob {
            return Ok(());
        }
        let textual =
            |mode: Option<Mode>| matches!(mode, None | Some(Mode::File | Mode::Executable));
        if textual(old_mode) && textual(new_mode) {
            let before = match old_blob {
                Some(id) => self.blob_text(id, pending)?,
                None => Some(Vec::new()),
            };
            let after = match new_blob {
                Some(id) => self.blob_text(id, pending)?,
                None => Some(Vec::new()),
            };
            if let (Some(before), Some(after)) = (before, after) {
                let diff = compare_review_lines(Some(&before), Some(&after), true);
                if diff.kind == TextKind::Text && !diff.edits_omitted {
                    // Text decoding already succeeded inside the comparison.
                    let old_lines: Vec<&str> = std::str::from_utf8(&before)
                        .map_err(io::Error::other)?
                        .split_inclusive('\n')
                        .collect();
                    let new_lines: Vec<&str> = std::str::from_utf8(&after)
                        .map_err(io::Error::other)?
                        .split_inclusive('\n')
                        .collect();
                    let mut hunks = group_hunks(&diff.edits);
                    slide_hunks(&mut hunks, &old_lines, &new_lines);
                    if !hunks.is_empty() {
                        out.extend(hunks.iter().map(|hunk| hunk_fragment(path, hunk)));
                        return Ok(());
                    }
                }
            }
        }
        out.push(file_fragment(path, old_blob, new_blob));
        Ok(())
    }
}

struct Hunk<'a> {
    removed: Vec<&'a str>,
    added: Vec<&'a str>,
    /// Zero-based index of the first removed (old) and added (new) line.
    old_start: usize,
    new_start: usize,
}

/// Canonicalize ambiguous placements. A pure insertion (or deletion) next
/// to identical lines can be reported at several equivalent positions, and
/// which one a diff picks depends on the rest of the file. Sliding every
/// such block as far down as unchanged identical lines allow (the same
/// compaction direction Git uses) gives one answer independent of distant
/// context, so copies in different files keep the same fragment. Mixed
/// hunks are left as they are.
fn slide_hunks<'a>(hunks: &mut [Hunk<'a>], old: &[&'a str], new: &[&'a str]) {
    let mut old_changed = vec![false; old.len()];
    let mut new_changed = vec![false; new.len()];
    for hunk in hunks.iter() {
        for i in hunk.old_start..hunk.old_start + hunk.removed.len() {
            if let Some(flag) = old_changed.get_mut(i) {
                *flag = true;
            }
        }
        for i in hunk.new_start..hunk.new_start + hunk.added.len() {
            if let Some(flag) = new_changed.get_mut(i) {
                *flag = true;
            }
        }
    }
    for hunk in hunks.iter_mut() {
        let (lines, changed, start, block) = match (hunk.removed.is_empty(), hunk.added.is_empty())
        {
            (true, false) => (new, &mut new_changed, &mut hunk.new_start, &mut hunk.added),
            (false, true) => (
                old,
                &mut old_changed,
                &mut hunk.old_start,
                &mut hunk.removed,
            ),
            _ => continue,
        };
        let mut s = *start;
        let mut e = s + block.len();
        if e > lines.len() || lines[s..e] != block[..] {
            continue; // Positions did not map back exactly; keep as diffed.
        }
        while e < lines.len() && !changed[e] && lines[e] == lines[s] {
            changed[s] = false;
            changed[e] = true;
            s += 1;
            e += 1;
        }
        *start = s;
        *block = lines[s..e].to_vec();
    }
}

/// Group the ordered edit script into maximal runs with no unchanged line in
/// between. An Add's position is mapped into old-file coordinates with the
/// net line delta so far; a run continues while that position is contiguous.
fn group_hunks(edits: &[crate::text_diff::Edit]) -> Vec<Hunk<'_>> {
    let mut hunks: Vec<Hunk<'_>> = Vec::new();
    let mut delta: isize = 0;
    let mut expected: Option<isize> = None;
    for edit in edits {
        let line = edit.line as isize;
        let position = match edit.kind {
            EditKind::Remove => line,
            EditKind::Add => line - delta,
        };
        if expected != Some(position) {
            hunks.push(Hunk {
                removed: Vec::new(),
                added: Vec::new(),
                old_start: (position.max(1) - 1) as usize,
                new_start: (position + delta).max(1) as usize - 1,
            });
        }
        let hunk = hunks.last_mut().expect("a hunk was just opened");
        match edit.kind {
            EditKind::Remove => {
                hunk.removed.push(&edit.text);
                delta -= 1;
                expected = Some(position + 1);
            }
            EditKind::Add => {
                hunk.added.push(&edit.text);
                delta += 1;
                expected = Some(position);
            }
        }
    }
    hunks
}

fn hasher(tag: &[u8]) -> blake3::Hasher {
    let mut hasher = blake3::Hasher::new();
    field(&mut hasher, PATCH_IDENTITY_VERSION.as_bytes());
    field(&mut hasher, tag);
    hasher
}

fn field(hasher: &mut blake3::Hasher, bytes: &[u8]) {
    hasher.update(&(bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

fn lines(hasher: &mut blake3::Hasher, lines: &[&str]) {
    hasher.update(&(lines.len() as u64).to_le_bytes());
    for line in lines {
        field(hasher, line.as_bytes());
    }
}

fn hunk_key(path: Option<&str>, removed: &[&str], added: &[&str]) -> Key {
    let mut hasher = match path {
        Some(path) => {
            let mut hasher = hasher(b"hunk");
            field(&mut hasher, path.as_bytes());
            hasher
        }
        None => hasher(b"relocatable hunk"),
    };
    lines(&mut hasher, removed);
    lines(&mut hasher, added);
    Key(*hasher.finalize().as_bytes())
}

fn hunk_fragment(path: &str, hunk: &Hunk<'_>) -> Fragment {
    let weight: usize = hunk
        .removed
        .iter()
        .chain(&hunk.added)
        .map(|line| line.bytes().filter(|b| !b.is_ascii_whitespace()).count())
        .sum();
    Fragment {
        path: path.to_owned(),
        kind: FragmentKind::Hunk,
        key: hunk_key(Some(path), &hunk.removed, &hunk.added),
        inverse: hunk_key(Some(path), &hunk.added, &hunk.removed),
        relocatable: (weight >= RELOCATABLE_BYTES).then(|| {
            (
                hunk_key(None, &hunk.removed, &hunk.added),
                hunk_key(None, &hunk.added, &hunk.removed),
            )
        }),
        lines: line_keys(path, hunk),
        removed: hunk.removed.len(),
        added: hunk.added.len(),
    }
}

/// Lines with at least this many non-blank bytes count toward similarity.
const SIMILAR_LINE_BYTES: usize = 4;

fn line_keys(path: &str, hunk: &Hunk<'_>) -> Vec<Key> {
    let mut keys = Vec::new();
    for (sign, lines) in [(b"-", &hunk.removed), (b"+", &hunk.added)] {
        for line in lines.iter() {
            if line.bytes().filter(|b| !b.is_ascii_whitespace()).count() < SIMILAR_LINE_BYTES {
                continue;
            }
            let mut hasher = hasher(b"line");
            field(&mut hasher, path.as_bytes());
            field(&mut hasher, sign);
            field(&mut hasher, line.trim_end_matches(['\n', '\r']).as_bytes());
            keys.push(Key(*hasher.finalize().as_bytes()));
        }
    }
    keys
}

fn blob_key(path: &str, old: Option<ObjectId>, new: Option<ObjectId>) -> Key {
    let mut hasher = hasher(b"file");
    field(&mut hasher, path.as_bytes());
    for side in [old, new] {
        match side {
            Some(id) => field(&mut hasher, &id.0),
            None => field(&mut hasher, b""),
        }
    }
    Key(*hasher.finalize().as_bytes())
}

fn file_fragment(path: &str, old: Option<ObjectId>, new: Option<ObjectId>) -> Fragment {
    Fragment {
        path: path.to_owned(),
        kind: FragmentKind::File,
        key: blob_key(path, old, new),
        inverse: blob_key(path, new, old),
        relocatable: None,
        lines: Vec::new(),
        removed: usize::from(old.is_some()),
        added: usize::from(new.is_some()),
    }
}

fn mode_key(path: &str, old: Option<Mode>, new: Option<Mode>) -> Key {
    let mut hasher = hasher(b"mode");
    field(&mut hasher, path.as_bytes());
    hasher.update(&[
        old.map_or(0, |mode| mode as u8),
        new.map_or(0, |mode| mode as u8),
    ]);
    Key(*hasher.finalize().as_bytes())
}

fn mode_fragment(path: &str, old: Option<Mode>, new: Option<Mode>) -> Fragment {
    Fragment {
        path: path.to_owned(),
        kind: FragmentKind::Mode,
        key: mode_key(path, old, new),
        inverse: mode_key(path, new, old),
        relocatable: None,
        lines: Vec::new(),
        removed: 0,
        added: 0,
    }
}

fn digest_keys(keys: impl Iterator<Item = Key>) -> Key {
    let mut sorted: Vec<Key> = keys.collect();
    sorted.sort_unstable();
    let mut hasher = hasher(b"identity");
    hasher.update(&(sorted.len() as u64).to_le_bytes());
    for key in sorted {
        hasher.update(&key.0);
    }
    Key(*hasher.finalize().as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text_diff::compare_lines;

    fn hunks(old: &str, new: &str) -> Vec<(Vec<String>, Vec<String>)> {
        let diff = compare_lines(Some(old.as_bytes()), Some(new.as_bytes()), true);
        group_hunks(&diff.edits)
            .into_iter()
            .map(|h| {
                (
                    h.removed.iter().map(|s| s.to_string()).collect(),
                    h.added.iter().map(|s| s.to_string()).collect(),
                )
            })
            .collect()
    }

    #[test]
    fn hunks_split_at_unchanged_lines_and_ignore_position() {
        let old = "a\nb\nc\nd\ne\n";
        let new = "a\nB\nc\nd\nE\nF\n";
        let got = hunks(old, new);
        assert_eq!(
            got,
            vec![
                (vec!["b\n".into()], vec!["B\n".into()]),
                (vec!["e\n".into()], vec!["E\n".into(), "F\n".into()]),
            ]
        );
        // The same edit shifted down by unrelated preceding lines groups the
        // same way and therefore produces the same keys.
        let shifted_old = format!("x\ny\n{old}");
        let shifted_new = format!("x\ny\n{new}");
        assert_eq!(hunks(&shifted_old, &shifted_new), got);
    }

    #[test]
    fn insertion_and_deletion_runs_stay_separate_across_matches() {
        let got = hunks("1\n2\n3\n4\n", "0\n1\n3\n4\n5\n");
        assert_eq!(
            got,
            vec![
                (vec![], vec!["0\n".into()]),
                (vec!["2\n".into()], vec![]),
                (vec![], vec!["5\n".into()]),
            ]
        );
    }

    #[test]
    fn ambiguous_insertions_slide_to_one_canonical_block() {
        for (old, new) in [("A\nX\n", "A\nB\nA\nX\n"), ("q\nA\nX\n", "q\nA\nB\nA\nX\n")] {
            let diff = compare_lines(Some(old.as_bytes()), Some(new.as_bytes()), true);
            let old_lines: Vec<&str> = old.split_inclusive('\n').collect();
            let new_lines: Vec<&str> = new.split_inclusive('\n').collect();
            let mut hunks = group_hunks(&diff.edits);
            slide_hunks(&mut hunks, &old_lines, &new_lines);
            assert_eq!(hunks.len(), 1);
            assert_eq!(hunks[0].added, vec!["B\n", "A\n"]);
        }
    }

    #[test]
    fn inverse_keys_swap_sides_and_relocatable_ignores_paths() {
        let hunk = Hunk {
            removed: vec!["let limit = 10;\n"],
            added: vec!["let limit = checked_limit(10)?;\n"],
            old_start: 0,
            new_start: 0,
        };
        let a = hunk_fragment("src/a.rs", &hunk);
        let b = hunk_fragment("vendor/lib/src/a.rs", &hunk);
        assert_ne!(a.key, b.key);
        assert_eq!(a.relocatable, b.relocatable);
        let reverse = hunk_fragment(
            "src/a.rs",
            &Hunk {
                removed: hunk.added.clone(),
                added: hunk.removed.clone(),
                old_start: 0,
                new_start: 0,
            },
        );
        assert_eq!(reverse.key, a.inverse);
        assert_eq!(reverse.inverse, a.key);
        let trivial = hunk_fragment(
            "src/a.rs",
            &Hunk {
                removed: vec![],
                added: vec!["}\n"],
                old_start: 0,
                new_start: 0,
            },
        );
        assert!(trivial.relocatable.is_none());
    }
}
