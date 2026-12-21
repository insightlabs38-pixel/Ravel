//! Bounded two-tree projection for read-only reviews. Identical subtrees
//! contribute no changed paths, without opening or enumerating their contents.
use crate::{
    format::{Kind, MetadataObject, Mode, TreeEntry},
    object::ObjectId,
    path::RepoPath,
    repository::Repository,
    transition::Files,
};
use std::{cmp::Ordering, collections::BTreeSet, io};

pub(crate) fn changed_tree_files(
    repo: &Repository,
    old: ObjectId,
    new: ObjectId,
    budget: &mut usize,
) -> io::Result<(Files, Files)> {
    if old == new {
        return Ok((Files::new(), Files::new()));
    }
    let left = tree(repo, Some(old))?;
    let right = tree(repo, Some(new))?;
    if !has_common_child_directory(&left, &right) {
        // With no matched directory branch there is nowhere to prune.
        // Keep the original enumeration path without rereading the roots.
        return Ok((
            repo.tree_files_with_root(old, Some(left), budget)?,
            repo.tree_files_with_root(new, Some(right), budget)?,
        ));
    }
    let mut loaded = Some((left, right));
    let mut before = Files::new();
    let mut after = Files::new();
    let mut work = vec![(String::new(), Some(old), Some(new), 0u16)];
    while let Some((prefix, old, new, depth)) = work.pop() {
        if old == new {
            continue;
        }
        if depth >= 256 {
            return Err(invalid("tree review exceeds the path depth limit"));
        }
        let (left, right) = match loaded.take() {
            Some(roots) => roots,
            None => (tree(repo, old)?, tree(repo, new)?),
        };
        *budget = budget
            .checked_sub(left.len() + right.len())
            .ok_or_else(|| invalid("too many immutable tree entries for comparison"))?;
        let mut left = left.iter().peekable();
        let mut right = right.iter().peekable();
        loop {
            let (old, new) = match (left.peek(), right.peek()) {
                (Some(a), Some(b)) => match a.name.cmp(&b.name) {
                    Ordering::Less => (left.next(), None),
                    Ordering::Greater => (None, right.next()),
                    Ordering::Equal => (left.next(), right.next()),
                },
                (Some(_), None) => (left.next(), None),
                (None, Some(_)) => (None, right.next()),
                (None, None) => break,
            };
            if old == new {
                continue;
            }
            let Some(entry) = old.or(new) else {
                return Err(invalid("tree comparison lost its path"));
            };
            let name = std::str::from_utf8(&entry.name).map_err(io::Error::other)?;
            let full = if prefix.is_empty() {
                name.to_owned()
            } else {
                format!("{prefix}/{name}")
            };
            let path: RepoPath = full.parse().map_err(io::Error::other)?;
            let old_tree = insert_side(&mut before, old, &path);
            let new_tree = insert_side(&mut after, new, &path);
            if old_tree != new_tree {
                work.push((full, old_tree, new_tree, depth + 1));
            }
        }
    }
    Ok((before, after))
}

/// Compare exact selected leaves or directory prefixes. Check the root
/// lookup on both sides and prune equal selected directory identities before
/// descending. Do not require omitted sibling Trees to be locally available.
pub(crate) fn changed_tree_files_under(
    repo: &Repository,
    old: ObjectId,
    new: ObjectId,
    roots: &BTreeSet<RepoPath>,
    budget: &mut usize,
) -> io::Result<(Files, Files)> {
    if old == new {
        return Ok((Files::new(), Files::new()));
    }
    let paths = roots.iter().collect::<Vec<_>>();
    let a = crate::restore::tree_entries(repo, old, &paths)?;
    let b = crate::restore::tree_entries(repo, new, &paths)?;
    let mut left = Files::new();
    let mut right = Files::new();
    for ((path, old), new) in paths.into_iter().zip(a).zip(b) {
        if old == new {
            continue;
        }
        *budget = budget
            .checked_sub(usize::from(old.is_some()) + usize::from(new.is_some()))
            .ok_or_else(|| invalid("too many immutable tree entries for comparison"))?;
        match (old, new) {
            (Some((Mode::Directory, x)), Some((Mode::Directory, y))) => {
                let (a, b) = changed_tree_files(repo, x, y, budget)?;
                prefix_files(&mut left, path, a)?;
                prefix_files(&mut right, path, b)?;
            }
            _ => {
                for (files, entry) in [(&mut left, old), (&mut right, new)] {
                    if let Some((mode, id)) = entry {
                        if mode == Mode::Directory {
                            let subtree = repo.tree_files_from_root(id, budget)?;
                            prefix_files(files, path, subtree)?;
                        } else {
                            files.insert(path.clone(), (mode, id));
                        }
                    }
                }
            }
        }
    }
    Ok((left, right))
}

fn prefix_files(files: &mut Files, root: &RepoPath, children: Files) -> io::Result<()> {
    let depth = root.as_str().split('/').count();
    for (path, entry) in children {
        if depth + path.as_str().split('/').count() > 256 {
            return Err(invalid("tree review exceeds the path depth limit"));
        }
        let full = format!("{}/{}", root.as_str(), path.as_str())
            .parse()
            .map_err(io::Error::other)?;
        files.insert(full, entry);
    }
    Ok(())
}

fn has_common_child_directory(left: &[TreeEntry], right: &[TreeEntry]) -> bool {
    let mut a = left
        .iter()
        .filter(|entry| entry.mode == Mode::Directory)
        .peekable();
    let mut b = right
        .iter()
        .filter(|entry| entry.mode == Mode::Directory)
        .peekable();
    while let (Some(old), Some(new)) = (a.peek(), b.peek()) {
        match old.name.cmp(&new.name) {
            Ordering::Less => {
                a.next();
            }
            Ordering::Greater => {
                b.next();
            }
            Ordering::Equal => return true,
        }
    }
    false
}

fn insert_side(files: &mut Files, side: Option<&TreeEntry>, path: &RepoPath) -> Option<ObjectId> {
    let entry = side?;
    if entry.mode == Mode::Directory {
        Some(entry.child)
    } else {
        files.insert(path.clone(), (entry.mode, entry.child));
        None
    }
}

fn tree(repo: &Repository, id: Option<ObjectId>) -> io::Result<Vec<TreeEntry>> {
    let Some(id) = id else {
        return Ok(Vec::new());
    };
    match repo.pool().get_metadata(id, Kind::Tree)? {
        MetadataObject::Tree(tree) => Ok(tree),
        _ => Err(invalid("expected a Tree during immutable comparison")),
    }
}

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::BTreeMap, time::Instant};

    fn save(repo: &Repository, entries: Vec<TreeEntry>) -> ObjectId {
        repo.pool()
            .put_metadata(&MetadataObject::Tree(entries))
            .unwrap()
    }

    fn entry(name: &str, mode: Mode, child: ObjectId) -> TreeEntry {
        TreeEntry {
            name: name.as_bytes().to_vec(),
            mode,
            child,
        }
    }

    fn blob(repo: &Repository, data: &[u8]) -> ObjectId {
        repo.pool().put_blob(data, data.len() as u64).unwrap()
    }

    fn complete(repo: &Repository, a: ObjectId, b: ObjectId) -> (Files, Files) {
        let mut bound = 250_000;
        (
            repo.tree_files_from_root(a, &mut bound).unwrap(),
            repo.tree_files_from_root(b, &mut bound).unwrap(),
        )
    }

    fn expected((a, b): (Files, Files)) -> (Files, Files) {
        let left = a
            .iter()
            .filter(|(path, value)| b.get(*path) != Some(*value))
            .map(|(path, value)| (path.clone(), *value))
            .collect();
        let right = b
            .into_iter()
            .filter(|(path, value)| a.get(path) != Some(value))
            .collect();
        (left, right)
    }

    #[test]
    fn scoped_review_prunes_equal_selected_and_omitted_trees() {
        let t = tempfile::tempdir().unwrap();
        let repo = Repository::initialize(t.path()).unwrap();
        let file = blob(&repo, b"not opened");
        let unavailable = ObjectId([0xad; 32]);
        let tree = save(&repo, vec![entry("leaf", Mode::File, file)]);
        let before = save(
            &repo,
            vec![
                entry("common", Mode::Directory, unavailable),
                entry("omitted", Mode::Directory, unavailable),
                entry("selected", Mode::File, file),
            ],
        );
        let after = save(
            &repo,
            vec![
                entry("common", Mode::Directory, unavailable),
                entry("omitted", Mode::Directory, ObjectId([0xae; 32])),
                entry("selected", Mode::Directory, tree),
            ],
        );
        let scope = BTreeSet::from(["common".parse().unwrap(), "selected".parse().unwrap()]);
        let (old, new) = changed_tree_files_under(&repo, before, after, &scope, &mut 3).unwrap();
        assert_eq!(
            old,
            BTreeMap::from([("selected".parse().unwrap(), (Mode::File, file))])
        );
        assert_eq!(
            new,
            BTreeMap::from([("selected/leaf".parse().unwrap(), (Mode::File, file))])
        );
        assert!(changed_tree_files_under(&repo, before, after, &scope, &mut 2).is_err());
    }

    #[test]
    fn matched_tree_walk_preserves_file_directory_changes_modes_and_exact_removals() {
        let t = tempfile::tempdir().unwrap();
        let repo = Repository::initialize(t.path()).unwrap();
        let a = blob(&repo, b"before");
        let b = blob(&repo, b"after");
        let shared = save(&repo, vec![entry("f", Mode::File, a)]);
        let subtree = save(
            &repo,
            vec![
                entry("f", Mode::File, b),
                entry("nested", Mode::Directory, shared),
            ],
        );
        let old = save(
            &repo,
            vec![
                entry("common", Mode::Directory, shared),
                entry("gone", Mode::File, a),
                entry("node", Mode::Directory, subtree),
                entry("regular", Mode::File, a),
                entry("target", Mode::File, b),
            ],
        );
        let new = save(
            &repo,
            vec![
                entry("added", Mode::Directory, subtree),
                entry("common", Mode::Directory, shared),
                entry("node", Mode::File, b),
                entry("regular", Mode::Executable, a),
                entry("target", Mode::Directory, subtree),
            ],
        );
        let baseline = expected(complete(&repo, old, new));
        assert_eq!(
            changed_tree_files(&repo, old, new, &mut 128usize).unwrap(),
            baseline
        );
        assert!(changed_tree_files(&repo, old, new, &mut 2usize).is_err());
        assert_eq!(
            changed_tree_files(&repo, old, old, &mut 0usize).unwrap(),
            (Files::new(), Files::new())
        );
    }

    #[test]
    #[ignore = "real warm metadata tree enumeration A/B"]
    fn differential_tree_projection_comparison() {
        let parent =
            std::env::var_os("RAVEL_TREE_REVIEW_BENCH_DIR").expect("explicit benchmark parent");
        let t = tempfile::tempdir_in(parent).unwrap();
        let repo = Repository::initialize(t.path()).unwrap();
        let blobs: Vec<_> = (0u32..512).map(|i| blob(&repo, &i.to_le_bytes())).collect();
        println!("changed_groups,files_per_group,round,full_enumeration_us,paired_projection_us");
        for (groups, width, changed) in [(64, 512, 1), (64, 512, 32), (64, 512, 64), (2, 64, 2)] {
            let mut old = Vec::new();
            let mut new = Vec::new();
            for group in 0..groups {
                let records = |rewrite| {
                    (0..width)
                        .map(|n| {
                            let slot = (group * 67 + n + if rewrite { 1 } else { 0 }) % blobs.len();
                            entry(&format!("file-{n:05}"), Mode::File, blobs[slot])
                        })
                        .collect()
                };
                let a = save(&repo, records(false));
                let b = if group < changed {
                    save(&repo, records(true))
                } else {
                    a
                };
                let name = format!("module-{group:04}");
                old.push(entry(&name, Mode::Directory, a));
                new.push(entry(&name, Mode::Directory, b));
            }
            let old = save(&repo, old);
            let new = save(&repo, new);
            let reference = expected(complete(&repo, old, new));
            let measure = |paired| {
                let now = Instant::now();
                if paired {
                    let result = changed_tree_files(&repo, old, new, &mut 250_000usize).unwrap();
                    let elapsed = now.elapsed().as_micros();
                    assert_eq!(expected(result), reference);
                    elapsed
                } else {
                    let result = complete(&repo, old, new);
                    let elapsed = now.elapsed().as_micros();
                    assert_eq!(expected(result), reference);
                    elapsed
                }
            };
            measure(false);
            measure(true);
            for round in 0..8 {
                let (slow, fast) = if round % 2 == 0 {
                    (measure(false), measure(true))
                } else {
                    let fast = measure(true);
                    (measure(false), fast)
                };
                println!("{changed},{width},{round},{slow},{fast}");
            }
        }
    }
}
