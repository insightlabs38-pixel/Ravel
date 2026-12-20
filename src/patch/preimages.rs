//! Path-local admission for a staged patch; this never walks an unrelated subtree.
use super::*;
use crate::{format::MetadataObject, path::portable_spelling};

#[derive(Default)]
struct Directory<'a>(BTreeMap<String, Entry<'a>>);

struct Entry<'a> {
    name: &'a str,
    node: Shape<'a>,
}

enum Shape<'a> {
    File {
        path: &'a RepoPath,
        old: Option<Node>,
    },
    Directory(Directory<'a>),
}

impl<'a> Directory<'a> {
    fn push(
        &mut self,
        path: &'a RepoPath,
        old: Option<Node>,
        budget: &mut usize,
    ) -> io::Result<()> {
        if path.as_str().matches('/').count() >= 256 {
            return invalid("native patch route exceeds its depth limit");
        }
        let mut current = &mut self.0;
        let mut parts = path.as_str().split('/').peekable();
        while let Some(name) = parts.next() {
            let leaf = parts.peek().is_none();
            let part = portable_spelling(name);
            let field = match current.entry(part) {
                std::collections::btree_map::Entry::Occupied(field) => field.into_mut(),
                std::collections::btree_map::Entry::Vacant(field) => {
                    *budget = budget
                        .checked_sub(name.len() + field.key().len() + 64)
                        .ok_or_else(|| {
                            io::Error::new(
                                io::ErrorKind::InvalidInput,
                                "native patch route exceeds its path budget",
                            )
                        })?;
                    field.insert(Entry {
                        name,
                        node: if leaf {
                            Shape::File { path, old }
                        } else {
                            Shape::Directory(Directory::default())
                        },
                    })
                }
            };
            if field.name != name {
                return invalid("case-aliased patch paths require explicit handling");
            }
            match (&mut field.node, leaf) {
                (Shape::File { .. }, true) => return Ok(()),
                (Shape::Directory(child), false) => current = &mut child.0,
                _ => return invalid("file/directory patch transitions require explicit handling"),
            }
        }
        invalid("native patch route has no path")
    }
}

pub(super) fn check(repo: &Repository, head: ObjectId, edits: &[Edit]) -> io::Result<()> {
    let mut trie = Directory::default();
    let mut budget = 64 << 20;
    for (path, old, _) in edits {
        trie.push(path, *old, &mut budget)?;
    }
    let commit = crate::history::load_commit(repo, head)?;
    let mut pending = vec![(Some(commit.root), trie)];
    while let Some((old, path)) = pending.pop() {
        // Keep only rows relevant to the selected immediate names. In
        // particular, unrelated descendants are neither opened nor assumed valid.
        let mut hits = BTreeMap::new();
        if let Some(old) = old {
            let MetadataObject::Tree(entries) = repo.pool().get_metadata(old, Kind::Tree)? else {
                return invalid("native patch parent is not a Tree");
            };
            for entry in entries {
                let Ok(name) = std::str::from_utf8(&entry.name) else {
                    continue;
                };
                let key = portable_spelling(name);
                if let Some(expected) = path.0.get(&key) {
                    if expected.name != name {
                        return invalid("selected patch path conflicts with a portable alias");
                    }
                    hits.insert(key, (entry.mode, entry.child));
                }
            }
        }
        for (key, edit) in path.0 {
            let actual = hits.remove(&key);
            match edit.node {
                Shape::File { path, old } => {
                    if actual != old {
                        return Err(io::Error::new(
                            io::ErrorKind::WouldBlock,
                            format!(
                                "patch preimage differs at {}; nothing staged",
                                path.as_str()
                            ),
                        ));
                    }
                }
                Shape::Directory(child) => {
                    let tree = match actual {
                        Some((Mode::Directory, tree)) => Some(tree),
                        None => None,
                        Some(_) => {
                            return invalid("patch directory would replace an existing file");
                        }
                    };
                    pending.push((tree, child));
                }
            }
        }
    }
    Ok(())
}
