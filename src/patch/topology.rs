//! Selected structural admission is separate from writing a physical tree.
//! A complete old Tree is proved only for a collapsed path, not its siblings.
use super::*;

#[derive(Clone, Copy)]
enum Shape {
    Expand(Node),
    Collapse(ObjectId),
}

pub(super) fn check_selected(
    repo: &Repository,
    head: ObjectId,
    changes: &Changes,
) -> io::Result<()> {
    let mut old = Files::new();
    let mut new = Files::new();
    for (path, before, after) in &changes.edits {
        if let Some(node) = before {
            old.insert(path.clone(), *node);
        }
        if let Some(node) = after {
            new.insert(path.clone(), *node);
        }
    }
    // Check aliases and parent/leaf structure introduced by the patch before
    // considering the immutable recipient routes.
    patch_between(&old, &new, true)?;
    let mut groups = BTreeMap::new();
    for (path, before, after) in &changes.edits {
        if let Some(tree) = changes.trees.get(path) {
            groups.insert(path.clone(), Shape::Collapse(*tree));
        } else if let (Some(previous), None) = (before, after) {
            let descendants = descendant_rows(&changes.edits, path);
            if descendants.iter().any(|(_, _, next)| next.is_some()) {
                groups.insert(path.clone(), Shape::Expand(*previous));
            }
        }
    }
    for path in groups.keys() {
        if has_ancestor(path, &groups) {
            return invalid("selected structural patch has overlapping topology groups");
        }
    }
    let mut routes = Vec::with_capacity(changes.edits.len());
    for (path, before, after) in &changes.edits {
        if let Some(shape) = groups.get(path) {
            let members = descendant_rows(&changes.edits, path);
            let asserted = match shape {
                Shape::Expand(old) => {
                    if !members
                        .iter()
                        .all(|(_, before, after)| before.is_none() && after.is_some())
                    {
                        return invalid(
                            "selected file expansion must explicitly add only new descendants",
                        );
                    }
                    *old
                }
                Shape::Collapse(tree) => (Mode::Directory, *tree),
            };
            routes.push((path.clone(), Some(asserted), *after));
        } else if !has_ancestor(path, &groups) {
            routes.push((path.clone(), *before, *after));
        }
    }
    // A collapsed Tree participates as one exact old directory in the
    // portable-spelling check; an expanded old file behaves as one leaf.
    preimages::check(repo, head, &routes)?;
    for (path, shape) in groups {
        if let Shape::Collapse(tree) = shape {
            require_exact_removals(repo, &path, tree, descendant_rows(&changes.edits, &path))?;
        }
    }
    Ok(())
}

fn require_exact_removals(
    repo: &Repository,
    root: &RepoPath,
    tree: ObjectId,
    members: &[Edit],
) -> io::Result<()> {
    if members.is_empty()
        || !members
            .iter()
            .all(|(_, old, new)| old.is_some() && new.is_none())
    {
        return invalid("selected directory collapse requires only exact descendant removals");
    }
    let mut expected = BTreeMap::new();
    let mut budget = 0;
    let cut = root.as_str().len() + 1;
    for (path, old, _) in members {
        let relative = &path.as_str()[cut..];
        budget += relative.split('/').count();
        expected.insert(relative, *old);
    }
    let mut pending = vec![(String::new(), tree)];
    while let Some((prefix, tree)) = pending.pop() {
        let crate::format::MetadataObject::Tree(entries) =
            repo.pool().get_metadata(tree, Kind::Tree)?
        else {
            return invalid("selected collapse did not reach an exact native Tree");
        };
        if entries.is_empty() || entries.len() > budget {
            return invalid("selected collapse has an unrepresented directory or descendant");
        }
        budget -= entries.len();
        for entry in entries {
            let name = std::str::from_utf8(&entry.name).map_err(io::Error::other)?;
            let rel = if prefix.is_empty() {
                name.to_owned()
            } else {
                format!("{prefix}/{name}")
            };
            if entry.mode == Mode::Directory {
                pending.push((rel, entry.child));
            } else if expected.remove(rel.as_str()) != Some(Some((entry.mode, entry.child))) {
                return invalid("selected collapse descendant differs from its exact preimage");
            }
        }
    }
    if !expected.is_empty() {
        return invalid("selected collapse patch removes files outside its exact old Tree");
    }
    Ok(())
}

fn descendant_rows<'a>(edits: &'a [Edit], path: &RepoPath) -> &'a [Edit] {
    let prefix = format!("{}/", path.as_str());
    let start = edits.partition_point(|(name, _, _)| name.as_str() < prefix.as_str());
    let count = edits[start..]
        .iter()
        .take_while(|(name, _, _)| name.as_str().starts_with(&prefix))
        .count();
    &edits[start..start + count]
}

fn has_ancestor(path: &RepoPath, groups: &BTreeMap<RepoPath, Shape>) -> bool {
    path.as_str()
        .match_indices('/')
        .any(|(at, _)| groups.contains_key(&path.as_str()[..at]))
}
