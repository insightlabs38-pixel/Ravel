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
};
use serde::Serialize;
use std::io;

const MAX_HISTORIES: usize = 4096;
const MAX_LINES: usize = 16_384;
const ALIGNMENT_WORK: usize = 64_000_000;

#[derive(Debug, Serialize)]
pub struct Blame {
    pub revision: String,
    pub path: String,
    pub inspected_commits: usize,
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
}

impl Repository {
    /// Explain each line in the exact selected file, using first parents and the
    /// same literal path. This does not infer renames or read the worktree.
    pub fn blame(&self, revision: &Revision, path: &RepoPath, limit: usize) -> io::Result<Blame> {
        if !(1..=MAX_HISTORIES).contains(&limit) {
            return Err(invalid("blame history limit must be 1–4096 commits"));
        }
        let selected = self.inspect_revision(revision)?;
        let mut tip = selected.id;
        let mut commit = selected.commit;
        let revision = tip.to_string();
        let mut current_id = tracked_blob(self, commit.root, path)?
            .ok_or_else(|| invalid("blame requires an ordinary file in its selected revision"))?;
        let mut current = self
            .content(current_id)?
            .ok_or_else(|| invalid("blame input exceeds its text byte limit"))?;
        let mut rows = text_lines(&current)
            .ok_or_else(|| invalid("blame requires bounded UTF-8 text"))?
            .into_iter()
            .enumerate()
            .map(|(n, line)| BlameLine {
                line: n + 1,
                text: line.into(),
                origin: None,
            })
            .collect::<Vec<_>>();
        let mut pending = (0..rows.len()).map(Some).collect::<Vec<_>>();
        let mut inspected = 1;
        let mut left = ALIGNMENT_WORK;
        let boundary = loop {
            if pending.iter().all(Option::is_none) {
                break None;
            }
            let Some(parent) = commit.parents.first().copied() else {
                assign_remaining(&mut rows, &pending, tip);
                break None;
            };
            if inspected == limit {
                break Some("history limit reached");
            }
            let older = load_commit(self, parent)?;
            inspected += 1;
            let Some(old_id) = tracked_blob(self, older.root, path)? else {
                // A creation/recreation or transition from a non-ordinary
                // entry begins a new lifetime for this literal file path.
                assign_remaining(&mut rows, &pending, tip);
                break None;
            };
            if old_id != current_id {
                let Some(previous) = self.content(old_id)? else {
                    break Some("historical file exceeds the text byte limit");
                };
                let (Some(old), Some(new)) = (text_lines(&previous), text_lines(&current)) else {
                    break Some("historical file is not bounded UTF-8 text");
                };
                let charge = (old.len() + 1).saturating_mul(new.len() + 1).min(1_000_000);
                let Some(remaining) = left.checked_sub(charge) else {
                    break Some("alignment work limit reached");
                };
                left = remaining;
                let delta = compare_review_lines(Some(&previous), Some(&current), true);
                let Some(aligned) = inherited(&old, &new, delta) else {
                    break Some("exact line alignment exceeds the diff limit");
                };
                let mut older_pending = vec![None; old.len()];
                for (n, index) in pending.into_iter().enumerate() {
                    if let Some(index) = index {
                        if let Some(origin) = aligned[n] {
                            older_pending[origin] = Some(index);
                        } else {
                            rows[index].origin = Some(Origin {
                                commit: tip.to_string(),
                                line: n + 1,
                            });
                        }
                    }
                }
                pending = older_pending;
                current = previous;
                current_id = old_id;
            }
            commit = older;
            tip = parent;
        };
        Ok(Blame {
            revision,
            path: path.as_str().into(),
            inspected_commits: inspected,
            complete: boundary.is_none(),
            boundary,
            lines: rows,
        })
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

fn assign_remaining(rows: &mut [BlameLine], pending: &[Option<usize>], tip: ObjectId) {
    let commit = tip.to_string();
    for (n, row) in pending.iter().enumerate() {
        if let Some(row) = row {
            rows[*row].origin = Some(Origin {
                commit: commit.clone(),
                line: n + 1,
            });
        }
    }
}

fn tracked_blob(
    repo: &Repository,
    root: ObjectId,
    path: &RepoPath,
) -> io::Result<Option<ObjectId>> {
    Ok(tree_entry(repo, root, path)?
        .filter(|(mode, _)| matches!(mode, Mode::File | Mode::Executable))
        .map(|(_, id)| id))
}

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, reason)
}
