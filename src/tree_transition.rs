//! Validate both immutable workspace inventories while retaining only differences.
//! Unlike a read-only diff, this visits every Tree, including unchanged ones.
use crate::{
    format::{Kind, MetadataObject, Mode, TreeEntry},
    history::load_commit,
    object::ObjectId,
    path::{RepoPath, portable_spelling, valid_part},
    repository::Repository,
    status::MAX_PATHS,
    transition::{Files, Transition, WORKTREE_PATH_BYTES, checkout_between},
};
use std::{cmp::Ordering, collections::HashSet, io};

impl Repository {
    pub(crate) fn checked_checkout_between(
        &self,
        old: Option<ObjectId>,
        new: ObjectId,
    ) -> io::Result<Vec<(RepoPath, Transition)>> {
        if let Some(prior) = old {
            let left = load_commit(self, prior)?.root;
            let right = load_commit(self, new)?.root;
            if let Some((before, after)) = project(self, left, right)? {
                return checkout_between(&before, &after);
            }
        }
        checkout_between(&self.tree_files(old)?, &self.tree_files(Some(new))?)
    }
}

type Side<'a> = (Option<&'a TreeEntry>, Option<&'a TreeEntry>);

fn pairs<'a>(left: &'a [TreeEntry], right: &'a [TreeEntry]) -> impl Iterator<Item = Side<'a>> {
    let mut left = left.iter().peekable();
    let mut right = right.iter().peekable();
    std::iter::from_fn(move || {
        Some(match (left.peek(), right.peek()) {
            (Some(a), Some(b)) => match a.name.cmp(&b.name) {
                Ordering::Less => (left.next(), None),
                Ordering::Greater => (None, right.next()),
                Ordering::Equal => (left.next(), right.next()),
            },
            (Some(_), None) => (left.next(), None),
            (None, Some(_)) => (None, right.next()),
            (None, None) => return None,
        })
    })
}

struct Item {
    before: Option<ObjectId>,
    after: Option<ObjectId>,
    prefix: String,
    folded_bytes: usize,
    depth: u16,
}

fn project(repo: &Repository, old: ObjectId, new: ObjectId) -> io::Result<Option<(Files, Files)>> {
    let mut pending = vec![Item {
        before: Some(old),
        after: Some(new),
        prefix: String::new(),
        folded_bytes: 0,
        depth: 0,
    }];
    let mut old_remaining = MAX_PATHS;
    let mut new_remaining = MAX_PATHS;
    let mut folded_remaining = WORKTREE_PATH_BYTES;
    let mut before = Files::new();
    let mut after = Files::new();
    while let Some(item) = pending.pop() {
        if item.depth >= 256 {
            return Err(invalid("tree path exceeds depth limit"));
        }
        let left = load_tree(repo, item.before)?;
        let shared = item.before == item.after;
        let right = if shared {
            // An exact shared Tree needs one typed decode, not one per side.
            None
        } else {
            Some(load_tree(repo, item.after)?)
        };
        let right = right.as_deref().unwrap_or(&left);
        old_remaining = charge_entries(old_remaining, left.len())?;
        new_remaining = charge_entries(new_remaining, right.len())?;
        let has_alias_candidates = left.iter().chain(right).any(|entry| {
            entry
                .name
                .iter()
                .any(|byte| !byte.is_ascii() || byte.is_ascii_uppercase())
        });
        let mut folded = HashSet::new();
        let joining = usize::from(!item.prefix.is_empty());
        let mut same_entries = left.iter();
        let mut different_entries = pairs(&left, right);
        while let Some((old, new)) = if shared {
            same_entries.next().map(|entry| (Some(entry), Some(entry)))
        } else {
            different_entries.next()
        } {
            let Some(entry) = old.or(new) else {
                return Err(invalid("empty pair in checkout projection"));
            };
            let name = std::str::from_utf8(&entry.name).map_err(io::Error::other)?;
            let len = item.prefix.len() + joining + name.len();
            if len > 4096 || !valid_part(name) {
                return Err(io::Error::other(crate::path::InvalidRepoPath));
            }
            let portable = has_alias_candidates.then(|| portable_spelling(name));
            let weight =
                item.folded_bytes + joining + portable.as_ref().map_or(name.len(), String::len);
            let Some(remaining) = folded_remaining.checked_sub(weight + 64) else {
                // The established planner charges only paths to nonempty
                // occurrences; defer near its existing limit rather than
                // rejecting on this conservative inventory estimate.
                return Ok(None);
            };
            folded_remaining = remaining;
            if portable.is_some_and(|portable| !folded.insert(portable)) {
                // Case-only movements, empty directories and existing aliases
                // retain the full planner's operating-system-specific logic.
                return Ok(None);
            }
            let dir = |entry: Option<&TreeEntry>| {
                entry
                    .filter(|entry| entry.mode == Mode::Directory)
                    .map(|entry| entry.child)
            };
            let previous = dir(old);
            let next = dir(new);
            let identical = shared || old == new;
            if identical && previous.is_none() {
                continue;
            }
            let mut full = String::with_capacity(len);
            if joining != 0 {
                full.push_str(&item.prefix);
                full.push('/');
            }
            full.push_str(name);
            if !identical {
                let picked = || full.parse::<RepoPath>().map_err(io::Error::other);
                if let Some(entry) = old.filter(|entry| entry.mode != Mode::Directory) {
                    before.insert(picked()?, (entry.mode, entry.child));
                }
                if let Some(entry) = new.filter(|entry| entry.mode != Mode::Directory) {
                    after.insert(picked()?, (entry.mode, entry.child));
                }
            }
            if previous.is_some() || next.is_some() {
                pending.push(Item {
                    before: previous,
                    after: next,
                    prefix: full,
                    folded_bytes: weight,
                    depth: item.depth + 1,
                });
            }
        }
    }
    Ok(Some((before, after)))
}

fn load_tree(repo: &Repository, id: Option<ObjectId>) -> io::Result<Vec<TreeEntry>> {
    let Some(id) = id else { return Ok(Vec::new()) };
    let MetadataObject::Tree(entries) = repo.pool().get_metadata(id, Kind::Tree)? else {
        return Err(invalid("expected Tree while enumerating commit"));
    };
    Ok(entries)
}

fn charge_entries(remaining: usize, entries: usize) -> io::Result<usize> {
    remaining
        .checked_sub(entries)
        .ok_or_else(|| invalid("too many immutable tree entries for comparison"))
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::{Commit, Identity};

    fn commit(repo: &Repository, root: ObjectId) -> ObjectId {
        let who = Identity {
            name: b"Fixture".to_vec(),
            email: b"fixture@example.test".to_vec(),
            seconds: 0,
            offset_minutes: 0,
        };
        repo.pool()
            .put_metadata(&MetadataObject::Commit(Commit {
                git_witness: None,
                root,
                parents: Vec::new(),
                author: who.clone(),
                committer: who,
                message: b"exact checkout projection fixture".to_vec(),
            }))
            .unwrap()
    }

    fn entry(name: impl AsRef<[u8]>, mode: Mode, child: ObjectId) -> TreeEntry {
        TreeEntry {
            name: name.as_ref().to_vec(),
            mode,
            child,
        }
    }

    fn tree(repo: &Repository, mut entries: Vec<TreeEntry>) -> ObjectId {
        entries.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        repo.pool()
            .put_metadata(&MetadataObject::Tree(entries))
            .unwrap()
    }

    fn baseline(
        repo: &Repository,
        a: ObjectId,
        b: ObjectId,
    ) -> io::Result<Vec<(RepoPath, Transition)>> {
        checkout_between(&repo.tree_files(Some(a))?, &repo.tree_files(Some(b))?)
    }

    #[test]
    fn projected_checkout_checks_unchanged_history_and_produces_identical_exact_rows() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = Repository::initialize(tmp.path()).unwrap();
        let a = repo.pool().put_blob(b"a".as_slice(), 1).unwrap();
        let b = repo.pool().put_blob(b"b".as_slice(), 1).unwrap();
        let q = repo.pool().put_blob(b"same.txt".as_slice(), 8).unwrap();
        for seed in 0..64 {
            let shared = tree(
                &repo,
                (0..(seed + 2))
                    .map(|i| entry(format!("Ä{i:02}.txt"), Mode::File, a))
                    .collect(),
            );
            let mut left = vec![
                entry("same.txt", Mode::File, a),
                entry("known-link", Mode::Symlink, q),
                entry("shared", Mode::Directory, shared),
                entry("deleted", Mode::File, b),
            ];
            let mut right = vec![
                entry("same.txt", Mode::File, a),
                entry("known-link", Mode::Symlink, q),
                entry("shared", Mode::Directory, shared),
                entry("added", Mode::File, b),
            ];
            if seed % 2 == 0 {
                left.push(entry("shape", Mode::File, a));
                right.push(entry(
                    "shape",
                    Mode::Directory,
                    tree(&repo, vec![entry("child", Mode::Executable, b)]),
                ));
            } else {
                left.push(entry(
                    "shape",
                    Mode::Directory,
                    tree(&repo, vec![entry("child", Mode::Executable, b)]),
                ));
                right.push(entry("shape", Mode::File, a));
            }
            let before = tree(&repo, left);
            let after = tree(&repo, right);
            let (l, r) = project(&repo, before, after).unwrap().unwrap();
            assert_eq!((l.len(), r.len()), (2, 2));
            assert_eq!(
                repo.checked_checkout_between(Some(commit(&repo, before)), commit(&repo, after))
                    .unwrap(),
                baseline(&repo, commit(&repo, before), commit(&repo, after)).unwrap()
            );
        }
    }

    #[test]
    fn projected_checkout_keeps_platform_alias_rules_and_does_not_skip_a_missing_shared_tree() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = Repository::initialize(tmp.path()).unwrap();
        let a = repo.pool().put_blob(b"a".as_slice(), 1).unwrap();
        let upper = tree(&repo, vec![entry("ReadMe", Mode::File, a)]);
        let lower = tree(&repo, vec![entry("readme", Mode::File, a)]);
        assert!(project(&repo, upper, lower).unwrap().is_none());
        let (x, y) = (commit(&repo, upper), commit(&repo, lower));
        assert_eq!(
            repo.checked_checkout_between(Some(x), y).ok(),
            baseline(&repo, x, y).ok()
        );
        let missing = "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff"
            .parse()
            .unwrap();
        let old = tree(&repo, vec![entry("shared", Mode::Directory, missing)]);
        let new = tree(
            &repo,
            vec![
                entry("shared", Mode::Directory, missing),
                entry("leaf", Mode::File, a),
            ],
        );
        assert!(project(&repo, old, new).is_err());
        let bad = tree(&repo, vec![entry("NUL.txt", Mode::File, a)]);
        let old = tree(&repo, vec![entry("shared", Mode::Directory, bad)]);
        let new = tree(
            &repo,
            vec![
                entry("shared", Mode::Directory, bad),
                entry("leaf", Mode::File, a),
            ],
        );
        assert!(project(&repo, old, new).is_err());
    }

    #[test]
    #[ignore = "matched checkout planner benchmark over 120,000 immutable paths"]
    fn compare_wide_verified_checkout_paths() {
        use std::{hint::black_box, time::Instant};
        let tmp = tempfile::tempdir().unwrap();
        let repo = Repository::initialize(tmp.path()).unwrap();
        let a = repo.pool().put_blob(b"a".as_slice(), 1).unwrap();
        let b = repo.pool().put_blob(b"b".as_slice(), 1).unwrap();
        let manifest = |dense: bool, right: bool| {
            let mut dirs = Vec::new();
            for group in 0..120 {
                let leaf = tree(
                    &repo,
                    (0..1000)
                        .map(|i| {
                            let id = if right && ((dense && i % 3 == 0) || (group == 49 && i == 50))
                            {
                                b
                            } else {
                                a
                            };
                            entry(format!("file-{group:03}-{i:04}.txt"), Mode::File, id)
                        })
                        .collect(),
                );
                dirs.push(entry(format!("dir-{group:03}"), Mode::Directory, leaf));
            }
            commit(&repo, tree(&repo, dirs))
        };
        for dense in [false, true] {
            let (a, b) = (manifest(dense, false), manifest(dense, true));
            let old = || black_box(baseline(&repo, a, b).unwrap());
            let new = || black_box(repo.checked_checkout_between(Some(a), b).unwrap());
            let expected = old();
            assert_eq!(expected, new());
            for round in 0..6 {
                let start = Instant::now();
                let first = if round % 2 == 0 { old() } else { new() };
                let a = start.elapsed().as_micros();
                let start = Instant::now();
                let second = if round % 2 == 0 { new() } else { old() };
                let b = start.elapsed().as_micros();
                assert_eq!(first, expected);
                assert_eq!(second, expected);
                let (before, after) = if round % 2 == 0 { (a, b) } else { (b, a) };
                println!("{dense},{round},{},{before},{after}", expected.len());
            }
        }
    }
}
