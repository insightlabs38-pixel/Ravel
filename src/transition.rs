//! Pure, conservative file transition plans. These plans are not permission
//! to write; a future journal must bind and recheck actual worktree state.
use crate::{format::Mode, object::ObjectId, path::RepoPath};
use std::{cmp::Ordering, collections::BTreeMap, io};

pub(crate) const WORKTREE_PATH_BYTES: usize = 64 << 20;

pub type Files = BTreeMap<RepoPath, (Mode, ObjectId)>;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Transition {
    Add {
        new: (Mode, ObjectId),
    },
    Remove {
        old: (Mode, ObjectId),
    },
    Replace {
        old: (Mode, ObjectId),
        new: (Mode, ObjectId),
    },
}

pub fn between(old: &Files, new: &Files) -> io::Result<Vec<(RepoPath, Transition)>> {
    between_inner(old, new, false, false, false)
}

/// A worktree transition without file/directory topology groups, as used by
/// replay and rebase journals. Checked links are admitted on Linux
/// and macOS exactly as in an ordinary checkout.
pub(crate) fn worktree_between(
    old: &Files,
    new: &Files,
) -> io::Result<Vec<(RepoPath, Transition)>> {
    between_inner(
        old,
        new,
        false,
        false,
        cfg!(any(target_os = "linux", target_os = "macos")),
    )
}

/// A recorded undo/redo has an independently checked operation receipt
/// and two complete immutable Trees, so its exact directory groups can
/// use the same journal as a switch. The native Windows journal also
/// owns checked case-only leaf pairs. Replay and rebase remain narrower.
pub(crate) fn reversal_between(
    old: &Files,
    new: &Files,
) -> io::Result<Vec<(RepoPath, Transition)>> {
    between_inner(
        old,
        new,
        cfg!(any(target_os = "linux", target_os = "macos", windows)),
        cfg!(windows),
        cfg!(any(target_os = "linux", target_os = "macos")),
    )
}

/// An immutable stage/commit transition has no platform-specific working
/// file replacement. Each collapsed or expanded path still needs explicit rows.
pub(crate) fn patch_between(
    old: &Files,
    new: &Files,
    topology: bool,
) -> io::Result<Vec<(RepoPath, Transition)>> {
    between_inner(old, new, topology, false, false)
}

pub(crate) fn checkout_between(
    old: &Files,
    new: &Files,
) -> io::Result<Vec<(RepoPath, Transition)>> {
    between_inner(
        old,
        new,
        cfg!(any(target_os = "linux", target_os = "macos", windows)),
        cfg!(any(target_os = "linux", windows)),
        cfg!(any(target_os = "linux", target_os = "macos")),
    )
}

fn between_inner(
    old: &Files,
    new: &Files,
    topologies: bool,
    independent_leaf_aliases: bool,
    links: bool,
) -> io::Result<Vec<(RepoPath, Transition)>> {
    // A case-only leaf move can be two independent journal endpoints, but
    // never permit two aliases in either immutable tree. The checkout still
    // verifies every actual endpoint before applying. Linux observes the
    // two names independently; Windows binds the exact case pair together.
    let parent = |name: &str| name.rsplit_once('/').map_or("", |(parent, _)| parent).len();
    let mut aliases = std::collections::BTreeSet::new();
    let mut folded: BTreeMap<String, &str> = BTreeMap::new();
    let mut folded_bytes = 0usize;
    let mut previous = "";
    for (path, before, after) in ordered_files(old, new) {
        let full = path.as_str();
        // Check directory component spellings too, not just complete paths.
        for end in full
            .match_indices('/')
            .map(|(n, _)| n)
            .chain(std::iter::once(full.len()))
        {
            let spelling = &full[..end];
            // Only skip an exact directory prefix visited on the last path.
            // A prior file ending at this prefix is not a visited directory.
            if end != full.len()
                && previous.as_bytes().get(end) == Some(&b'/')
                && previous.get(..end) == Some(spelling)
            {
                continue;
            }
            let key = crate::path::portable_spelling(spelling);
            match folded.entry(key) {
                std::collections::btree_map::Entry::Occupied(entry) if *entry.get() != spelling => {
                    let first = *entry.get();
                    let independent = independent_leaf_aliases
                        && end == full.len()
                        && before.is_some() != after.is_some()
                        && old.contains_key(first) == after.is_some()
                        && new.contains_key(first) == before.is_some()
                        && first[..parent(first)] == spelling[..parent(spelling)]
                        && (!cfg!(windows) || first.eq_ignore_ascii_case(spelling))
                        && [first, spelling].iter().all(|leaf| {
                            let prefix = format!("{leaf}/");
                            [old, new].iter().all(|files| {
                                files
                                    .range::<str, _>((
                                        std::ops::Bound::Included(prefix.as_str()),
                                        std::ops::Bound::Unbounded,
                                    ))
                                    .next()
                                    .is_none_or(|(next, _)| !next.as_str().starts_with(&prefix))
                            })
                        })
                        && aliases.insert(entry.key().clone());
                    if !independent {
                        return invalid("case-aliased worktree paths require explicit handling");
                    }
                    folded_bytes += entry.key().len() + 64;
                    if folded_bytes > WORKTREE_PATH_BYTES {
                        return invalid("worktree plan exceeds its path budget");
                    }
                }
                std::collections::btree_map::Entry::Vacant(entry) => {
                    folded_bytes += entry.key().len() + 64;
                    if folded_bytes > WORKTREE_PATH_BYTES {
                        return invalid("worktree plan exceeds its path budget");
                    }
                    entry.insert(spelling);
                }
                _ => (),
            }
            if end != full.len()
                && ((new.contains_key(spelling)
                    && !(topologies && before.is_some() && after.is_none()))
                    || (old.contains_key(spelling)
                        && !(topologies && before.is_none() && after.is_some())))
            {
                return invalid("file/directory transitions require explicit handling");
            }
        }
        previous = full;
    }
    let mut output = Vec::new();
    let (before, after) = (old, new);
    for (path, old, new) in ordered_files(before, after) {
        let change = match (old, new) {
            (None, Some(new)) => {
                supported(new.0, links)?;
                Transition::Add { new }
            }
            (Some(old), None) => {
                supported(old.0, links)?;
                Transition::Remove { old }
            }
            (Some(old), Some(new)) if old != new => {
                supported(old.0, links)?;
                supported(new.0, links)?;
                Transition::Replace { old, new }
            }
            _ => continue,
        };
        if [old, new]
            .iter()
            .flatten()
            .any(|(mode, _)| *mode == Mode::Symlink)
            && changes_topology(path, before, after)
        {
            return invalid(
                "a symbolic link replacing a directory, or the reverse, requires explicit handling",
            );
        }
        output.push((path.clone(), change));
    }
    Ok(output)
}

type Node = (Mode, ObjectId);

pub(crate) fn ordered_files<'a>(
    old: &'a Files,
    new: &'a Files,
) -> impl Iterator<Item = (&'a RepoPath, Option<Node>, Option<Node>)> {
    let mut before = old.iter().peekable();
    let mut after = new.iter().peekable();
    std::iter::from_fn(move || match (before.peek(), after.peek()) {
        (Some((a, _)), Some((b, _))) => match a.cmp(b) {
            Ordering::Less => before.next().map(|(p, n)| (p, Some(*n), None)),
            Ordering::Greater => after.next().map(|(p, n)| (p, None, Some(*n))),
            Ordering::Equal => {
                let (path, old) = before.next()?;
                let (_, new) = after.next()?;
                Some((path, Some(*old), Some(*new)))
            }
        },
        (Some(_), None) => before.next().map(|(p, n)| (p, Some(*n), None)),
        (None, Some(_)) => after.next().map(|(p, n)| (p, None, Some(*n))),
        (None, None) => None,
    })
}

fn supported(mode: Mode, links: bool) -> io::Result<()> {
    if matches!(mode, Mode::File | Mode::Executable) || (links && mode == Mode::Symlink) {
        Ok(())
    } else if mode == Mode::Symlink {
        invalid("symbolic link changes are applied only in a Linux or macOS worktree")
    } else {
        invalid("the initial transition planner supports regular-file changes only")
    }
}

/// A link row may never take part in a file/directory topology group: the
/// group stages ordinary files only. Refuse instead of guessing.
fn changes_topology(path: &RepoPath, old: &Files, new: &Files) -> bool {
    let full = path.as_str();
    let prefix = format!("{full}/");
    [old, new].iter().any(|files| {
        files
            .range::<str, _>((
                std::ops::Bound::Included(prefix.as_str()),
                std::ops::Bound::Unbounded,
            ))
            .next()
            .is_some_and(|(next, _)| next.as_str().starts_with(&prefix))
            || full
                .match_indices('/')
                .any(|(cut, _)| files.contains_key(&full[..cut]))
    })
}

fn invalid<T>(why: &'static str) -> io::Result<T> {
    Err(io::Error::new(io::ErrorKind::InvalidInput, why))
}

/// A conservative observation of one journal endpoint. "New" is only valid
/// for a verified entry linked to the operation's staged file.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Endpoint {
    Missing,
    Old,
    New,
    /// The entry is not the operation's staged file, but already holds exactly
    /// the destination mode and bytes, for example a conflict resolved in place.
    /// It is verified only when nothing was backed up for the path.
    Converged,
    Unknown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Forward {
    BackUpOld,
    InstallNew,
    Verified,
    Conflict,
}

/// Determine the only legal next step. A wrong type, unknown bytes, or
/// unexpected backup is never permission to overwrite or delete an entry.
pub fn roll_forward(step: &Transition, working: Endpoint, backup: Endpoint) -> Forward {
    use Endpoint::{Missing, New, Old};
    match (step, working, backup) {
        (Transition::Add { .. }, Missing, Missing) => Forward::InstallNew,
        (Transition::Add { .. }, New | Endpoint::Converged, Missing) => Forward::Verified,
        // Nothing to back up or install: the working entry already reached the
        // destination. No unknown or old entry is ever replaced by this rule.
        (Transition::Replace { .. }, Endpoint::Converged, Missing) => Forward::Verified,
        (Transition::Remove { .. } | Transition::Replace { .. }, Old, Missing) => {
            Forward::BackUpOld
        }
        (Transition::Remove { .. }, Missing, Old) | (Transition::Replace { .. }, New, Old) => {
            Forward::Verified
        }
        (Transition::Replace { .. }, Missing, Old) => Forward::InstallNew,
        _ => Forward::Conflict,
    }
}

#[cfg(test)]
mod planner_tests {
    use super::*;
    use std::{collections::BTreeSet, hint::black_box, time::Instant};

    fn baseline(old: &Files, new: &Files) -> io::Result<Vec<(RepoPath, Transition)>> {
        let paths: BTreeSet<_> = old.keys().chain(new.keys()).collect();
        let mut folded = BTreeMap::new();
        let mut folded_bytes = 0usize;
        for path in &paths {
            let full = path.as_str();
            // Check directory component spellings too, not just complete paths.
            for end in full
                .match_indices('/')
                .map(|(n, _)| n)
                .chain(std::iter::once(full.len()))
            {
                let spelling = &full[..end];
                let key = crate::path::portable_spelling(spelling);
                match folded.entry(key) {
                    std::collections::btree_map::Entry::Occupied(entry)
                        if *entry.get() != spelling =>
                    {
                        return invalid("case-aliased worktree paths require explicit handling");
                    }
                    std::collections::btree_map::Entry::Vacant(entry) => {
                        folded_bytes += entry.key().len() + 64;
                        if folded_bytes > 64 << 20 {
                            return invalid("worktree plan exceeds its path budget");
                        }
                        entry.insert(spelling);
                    }
                    _ => (),
                }
                if end != full.len() {
                    let ancestor: RepoPath = spelling.parse().map_err(io::Error::other)?;
                    if old.contains_key(&ancestor) || new.contains_key(&ancestor) {
                        return invalid("file/directory transitions require explicit handling");
                    }
                }
            }
        }
        let mut output = Vec::new();
        for path in paths {
            let change = match (old.get(path).copied(), new.get(path).copied()) {
                (None, Some(new)) => {
                    supported(new.0, false)?;
                    Transition::Add { new }
                }
                (Some(old), None) => {
                    supported(old.0, false)?;
                    Transition::Remove { old }
                }
                (Some(old), Some(new)) if old != new => {
                    supported(old.0, false)?;
                    supported(new.0, false)?;
                    Transition::Replace { old, new }
                }
                _ => continue,
            };
            output.push((path.clone(), change));
        }
        Ok(output)
    }

    fn check(old: &Files, new: &Files) {
        match (baseline(old, new), between(old, new)) {
            (Ok(a), Ok(b)) => assert_eq!(a, b),
            (Err(a), Err(b)) => {
                assert_eq!(a.kind(), b.kind());
                assert_eq!(a.to_string(), b.to_string());
            }
            result => panic!("unmatched transition planner results {result:?}"),
        }
    }

    fn node(id: u8) -> Node {
        (Mode::File, ObjectId([id; 32]))
    }

    #[test]
    fn ordered_transition_matches_sorted_union_across_changes_and_refusals() {
        let names = [
            "Alpha/Deep/one",
            "Alpha/Deep/two",
            "Alpha/shallow",
            "alpha/snapped",
            "a",
            "a-branch/thing",
            "a/file",
            "café/old",
            "cafe\u{301}/new",
            "dir/x",
            "dir/x/y",
            "dir/y",
            "okay",
            "okay-other",
            "safe/path",
            "safe/path2",
        ];
        let mut seed = 0x82bc417f_u32;
        for round in 0..1000usize {
            let mut files = |salt| {
                let mut result = Files::new();
                for (n, name) in names.iter().enumerate() {
                    seed ^= seed << 13;
                    seed ^= seed >> 17;
                    seed ^= seed << 5;
                    if seed % 7 <= (round % 7) as u32 {
                        let mut value = node(((n + salt) % 17) as u8);
                        if seed % 13 == 0 {
                            value.0 = Mode::Symlink;
                        }
                        result.insert(name.parse().unwrap(), value);
                    }
                }
                result
            };
            let old = files(0);
            let new = files(round % 3);
            check(&old, &new);
        }
        let directory = |name: &str| Files::from([(name.parse().unwrap(), node(1))]);
        check(&directory("a"), &directory("a/b"));
        check(&directory("a/b"), &directory("a"));
        check(&directory("a/b/c"), &directory("a/B/d"));
        check(&directory("café/b"), &directory("cafe\u{301}/b"));
    }

    #[test]
    #[ignore = "in-memory transition planner A/B measurement"]
    fn wide_transition_comparison() {
        for deep in [false, true] {
            let mut old = Files::new();
            let mut new = Files::new();
            for n in 0..32_768usize {
                let path: RepoPath = if deep {
                    format!(
                        "workspace/component-{}/source/shared/package-{}/file-{n:05}",
                        n / 1024,
                        n / 64
                    )
                } else {
                    format!("file-{n:05}")
                }
                .parse()
                .unwrap();
                if n % 23 != 0 {
                    old.insert(path.clone(), node(1));
                }
                if n % 31 != 0 {
                    new.insert(path, node(if n % 37 == 0 { 2 } else { 1 }));
                }
            }
            let expected = baseline(&old, &new).unwrap();
            for round in 0..8 {
                let timed_old = || {
                    let t = Instant::now();
                    let plan = black_box(baseline(black_box(&old), black_box(&new))).unwrap();
                    let us = t.elapsed().as_micros();
                    assert_eq!(plan, expected);
                    us
                };
                let timed_new = || {
                    let t = Instant::now();
                    let plan = black_box(between(black_box(&old), black_box(&new))).unwrap();
                    let us = t.elapsed().as_micros();
                    assert_eq!(plan, expected);
                    us
                };
                let (a, b) = if round % 2 == 0 {
                    (timed_old(), timed_new())
                } else {
                    let b = timed_new();
                    (timed_old(), b)
                };
                println!("{deep},{round},{},{a},{b}", expected.len());
            }
        }
    }
}
