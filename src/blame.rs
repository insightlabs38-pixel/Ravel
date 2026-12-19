//! Bounded first-parent line provenance for a pinned native file.
use crate::{
    format::Mode,
    history::load_commit,
    object::ObjectId,
    path::RepoPath,
    repository::Repository,
    restore::tree_entry,
    selector::Revision,
    text_diff::{EditKind, TextKind, compare_review_lines},
    tree_review::changed_tree_files,
};
use serde::Serialize;
use std::io;

const MAX_HISTORIES: usize = 4096;
const MAX_LINES: usize = 16_384;
const ALIGNMENT_WORK: usize = 64_000_000;
const RENAME_WORK: usize = 200_000;
const MAX_RENAMES: usize = 16;

#[derive(Debug, Serialize)]
pub struct Blame {
    pub revision: String,
    pub path: String,
    pub inspected_commits: usize,
    pub followed_renames: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub origin_paths: Vec<String>,
    pub complete: bool,
    pub boundary: Option<&'static str>,
    pub lines: Vec<BlameLine>,
}

#[derive(Debug, Serialize)]
pub struct BlameLine {
    pub line: usize,
    pub text: String,
    pub origin: Option<Origin>,
}

#[derive(Debug, Serialize)]
pub struct Origin {
    pub commit: String,
    pub line: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path_index: Option<usize>,
}

impl Repository {
    /// Explain each line in the exact selected file, using first parents and the
    /// same literal path. This does not infer renames or read the worktree.
    pub fn blame(&self, revision: &Revision, path: &RepoPath, limit: usize) -> io::Result<Blame> {
        self.blame_with_renames(revision, path, limit, false)
    }

    /// Optionally follow unique, byte-and-mode exact path moves. Edits during
    /// the same move are never guessed and ambiguous matches stay unresolved.
    pub fn blame_with_renames(
        &self,
        revision: &Revision,
        path: &RepoPath,
        limit: usize,
        follow_renames: bool,
    ) -> io::Result<Blame> {
        validate_limit(limit)?;
        let selected = self.inspect_revision(revision)?;
        let mut tip = selected.id;
        let mut commit = selected.commit;
        let revision = tip.to_string();
        let mut current_path = path.clone();
        let mut current_node = tracked_blob(self, commit.root, &current_path)?
            .ok_or_else(|| invalid("blame requires an ordinary file in its selected revision"))?;
        let current = self
            .content(current_node.1)?
            .ok_or_else(|| invalid("blame input exceeds its text byte limit"))?;
        let mut lineage = Lineage::new(current)?;
        let mut inspected = 1;
        let mut rename_work = RENAME_WORK;
        let mut followed_renames = 0;
        let mut origin_paths = if follow_renames {
            vec![path.as_str().to_owned()]
        } else {
            Vec::new()
        };
        let boundary = loop {
            if lineage.is_resolved() {
                break None;
            }
            let Some(parent) = commit.parents.first().copied() else {
                lineage.birth(tip, follow_renames.then_some(followed_renames));
                break None;
            };
            if inspected == limit {
                break Some("history limit reached");
            }
            let older = load_commit(self, parent)?;
            inspected += 1;
            let prior = tracked_blob(self, older.root, &current_path)?;
            let old_node = match prior {
                Some(node) => node,
                None => {
                    if follow_renames {
                        if followed_renames == MAX_RENAMES {
                            break Some("exact rename limit reached");
                        }
                        let find = exact_prior_path(
                            self,
                            older.root,
                            commit.root,
                            &current_path,
                            current_node,
                            &mut rename_work,
                        );
                        match find {
                            Ok(PriorPath::Renamed(before)) => {
                                followed_renames += 1;
                                current_path = before;
                                origin_paths.push(current_path.as_str().to_owned());
                                // Exact matching requires the same mode and verified Blob name.
                                commit = older;
                                tip = parent;
                                continue;
                            }
                            Ok(PriorPath::None) => (),
                            Ok(PriorPath::Ambiguous) => {
                                break Some("multiple exact rename candidates");
                            }
                            Err(_) => {
                                break Some("exact prior path could not be proved within bounds");
                            }
                        }
                    }
                    // A creation/recreation or a non-ordinary entry begins a
                    // new lifetime unless there is an exact rename proof.
                    lineage.birth(tip, follow_renames.then_some(followed_renames));
                    break None;
                }
            };
            if old_node.1 != current_node.1 {
                let Some(previous) = self.content(old_node.1)? else {
                    break Some("historical file exceeds the text byte limit");
                };
                if let Err(reason) =
                    lineage.advance(previous, tip, follow_renames.then_some(followed_renames))
                {
                    break Some(reason);
                }
            }
            current_node = old_node;
            commit = older;
            tip = parent;
        };
        Ok(Blame {
            revision,
            path: path.as_str().into(),
            inspected_commits: inspected,
            followed_renames,
            origin_paths,
            complete: boundary.is_none(),
            boundary,
            lines: lineage
                .rows
                .into_iter()
                .map(|row| BlameLine {
                    line: row.line,
                    text: row.text,
                    origin: row.origin.map(|origin| Origin {
                        commit: origin.id.to_string(),
                        line: origin.line,
                        path_index: origin.path_index,
                    }),
                })
                .collect(),
        })
    }
}

pub(crate) fn validate_limit(limit: usize) -> io::Result<()> {
    if !(1..=MAX_HISTORIES).contains(&limit) {
        return Err(invalid("blame history limit must be 1–4096 revisions"));
    }
    Ok(())
}

pub(crate) struct Attribution {
    pub(crate) id: ObjectId,
    pub(crate) line: usize,
    pub(crate) path_index: Option<usize>,
}

pub(crate) struct TrackedLine {
    pub(crate) line: usize,
    pub(crate) text: String,
    pub(crate) origin: Option<Attribution>,
}

/// The same bounded alignment and partial-history rules serve native Commit
/// and composed Project Snapshot attribution, with separate identity domains.
pub(crate) struct Lineage {
    pub(crate) rows: Vec<TrackedLine>,
    current: Vec<u8>,
    pending: Vec<Option<usize>>,
    left: usize,
}

impl Lineage {
    pub(crate) fn new(current: Vec<u8>) -> io::Result<Self> {
        let rows = text_lines(&current)
            .ok_or_else(|| invalid("blame requires bounded UTF-8 text"))?
            .into_iter()
            .enumerate()
            .map(|(n, line)| TrackedLine {
                line: n + 1,
                text: line.into(),
                origin: None,
            })
            .collect::<Vec<_>>();
        let pending = (0..rows.len()).map(Some).collect();
        Ok(Self {
            rows,
            current,
            pending,
            left: ALIGNMENT_WORK,
        })
    }

    pub(crate) fn is_resolved(&self) -> bool {
        self.pending.iter().all(Option::is_none)
    }

    pub(crate) fn birth(&mut self, id: ObjectId, path_index: Option<usize>) {
        for (n, row) in self.pending.iter().enumerate() {
            if let Some(row) = row {
                self.rows[*row].origin = Some(Attribution {
                    id,
                    line: n + 1,
                    path_index,
                });
            }
        }
    }

    pub(crate) fn advance(
        &mut self,
        previous: Vec<u8>,
        id: ObjectId,
        path_index: Option<usize>,
    ) -> Result<(), &'static str> {
        let (Some(old), Some(new)) = (text_lines(&previous), text_lines(&self.current)) else {
            return Err("historical file is not bounded UTF-8 text");
        };
        let charge = (old.len() + 1).saturating_mul(new.len() + 1).min(1_000_000);
        self.left = self
            .left
            .checked_sub(charge)
            .ok_or("alignment work limit reached")?;
        let delta = compare_review_lines(Some(&previous), Some(&self.current), true);
        let aligned =
            inherited(&old, &new, delta).ok_or("exact line alignment exceeds the diff limit")?;
        let mut older_pending = vec![None; old.len()];
        for (n, index) in self.pending.iter().copied().enumerate() {
            if let Some(index) = index {
                if let Some(origin) = aligned[n] {
                    older_pending[origin] = Some(index);
                } else {
                    self.rows[index].origin = Some(Attribution {
                        id,
                        line: n + 1,
                        path_index,
                    });
                }
            }
        }
        self.pending = older_pending;
        self.current = previous;
        Ok(())
    }
}

/// Preserve exactly the surviving matched lines from the deterministic diff.
fn inherited(
    old: &[&str],
    new: &[&str],
    diff: crate::text_diff::TextDiff,
) -> Option<Vec<Option<usize>>> {
    if diff.kind != TextKind::Text || diff.edits_omitted {
        return None;
    }
    let mut removed = vec![false; old.len()];
    let mut added = vec![false; new.len()];
    for edit in diff.edits {
        let index = edit.line.checked_sub(1)?;
        let flag = match edit.kind {
            EditKind::Remove => removed.get_mut(index)?,
            EditKind::Add => added.get_mut(index)?,
        };
        if std::mem::replace(flag, true) {
            return None;
        }
    }
    let mut surviving = removed
        .iter()
        .enumerate()
        .filter_map(|(i, gone)| (!*gone).then_some(i));
    let mut matched = Vec::with_capacity(new.len());
    for (position, addition) in added.into_iter().enumerate() {
        if addition {
            matched.push(None);
        } else {
            let old_position = surviving.next()?;
            if old[old_position] != new[position] {
                return None;
            }
            matched.push(Some(old_position));
        }
    }
    surviving.next().is_none().then_some(matched)
}

fn text_lines(input: &[u8]) -> Option<Vec<&str>> {
    if input.contains(&0) {
        return None;
    }
    let lines: Vec<_> = std::str::from_utf8(input)
        .ok()?
        .split_inclusive('\n')
        .take(MAX_LINES + 1)
        .collect();
    if lines.len() <= MAX_LINES {
        Some(lines)
    } else {
        None
    }
}

type Node = (Mode, ObjectId);

fn tracked_blob(repo: &Repository, root: ObjectId, path: &RepoPath) -> io::Result<Option<Node>> {
    Ok(tree_entry(repo, root, path)?
        .filter(|(mode, _)| matches!(mode, Mode::File | Mode::Executable)))
}

enum PriorPath {
    None,
    Renamed(RepoPath),
    Ambiguous,
}

fn exact_prior_path(
    repo: &Repository,
    older: ObjectId,
    current: ObjectId,
    path: &RepoPath,
    node: Node,
    work: &mut usize,
) -> io::Result<PriorPath> {
    let (old, new) = changed_tree_files(repo, older, current, work)?;
    if old.contains_key(path) || new.get(path) != Some(&node) {
        return Ok(PriorPath::None);
    }
    let mut removed = old
        .iter()
        .filter(|(from, value)| **value == node && !new.contains_key(*from));
    let Some((found, _)) = removed.next() else {
        return Ok(PriorPath::None);
    };
    let added = new
        .iter()
        .filter(|(to, value)| **value == node && !old.contains_key(*to));
    if removed.next().is_some() || added.take(2).count() != 1 {
        return Ok(PriorPath::Ambiguous);
    }
    // Equality is by complete logical name and mode. The already selected
    // file uses the same repository pool, so its full identity was verified.
    Ok(PriorPath::Renamed(found.clone()))
}

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, reason)
}
