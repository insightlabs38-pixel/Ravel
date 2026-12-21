//! Bounded many-path Snapshot projections: verify only the owners named below mounts.
use super::PathValue;
use crate::{
    format::Mode,
    object::ObjectId,
    path::{PathScope, RepoPath},
    project::ManifestVersion,
    repository::Repository,
    snapshot_identity::Snapshot,
    snapshots::bound_repository,
};
use std::{
    collections::{BTreeMap, btree_map::Entry},
    io,
    path::PathBuf,
    rc::Rc,
};
use uuid::Uuid;

pub(super) type MountedState = BTreeMap<String, Rc<PathValue>>;

struct ComponentProjection {
    repository: Uuid,
    tree: ObjectId,
    mount: String,
    entries: Rc<PathValue>,
}

pub(super) struct ProjectPaths<'a> {
    bindings: &'a BTreeMap<Uuid, (Uuid, PathBuf)>,
    repositories: BTreeMap<(Uuid, Uuid), Repository>,
    last: BTreeMap<Uuid, ComponentProjection>,
}

impl<'a> ProjectPaths<'a> {
    pub(super) fn new(bindings: &'a BTreeMap<Uuid, (Uuid, PathBuf)>) -> Self {
        Self {
            bindings,
            repositories: BTreeMap::new(),
            last: BTreeMap::new(),
        }
    }

    pub(super) fn observe(
        &mut self,
        snapshot: &Snapshot,
        definition: &ManifestVersion,
        scope: &PathScope,
    ) -> io::Result<MountedState> {
        let mut state = BTreeMap::new();
        let mut next = BTreeMap::new();
        for (component, pin) in definition.manifest.components.iter().zip(&snapshot.pins) {
            let mount = &component.mount;
            let previous = self.last.remove(&component.id);
            let entries = if scope.contains(mount) {
                // The caller asked for the mount (or one of its ancestors).
                // Its verified Snapshot pin already identifies all files below.
                Rc::new(vec![(mount.clone(), Mode::Directory, pin.tree)])
            } else {
                let mut requested = scope.descendants(mount).peekable();
                if requested.peek().is_none() {
                    continue;
                }
                if let Some(previous) = previous.filter(|p| {
                    p.repository == pin.repository && p.tree == pin.tree && p.mount == *mount
                }) {
                    previous.entries
                } else {
                    let mounted = requested.collect::<Vec<_>>();
                    let relative = mounted
                        .iter()
                        .map(|path| {
                            let tail = &path.as_str()[mount.len() + 1..];
                            tail.parse::<RepoPath>().map_err(io::Error::other)
                        })
                        .collect::<io::Result<Vec<_>>>()?;
                    let selected = relative.iter().collect::<Vec<_>>();
                    let repo = match self.repositories.entry((component.id, pin.repository)) {
                        Entry::Occupied(repo) => repo.into_mut(),
                        Entry::Vacant(repo) => repo.insert(bound_repository(
                            self.bindings,
                            component.id,
                            pin.repository,
                        )?),
                    };
                    let locations = crate::restore::tree_entries(repo, pin.tree, &selected)?;
                    Rc::new(
                        mounted
                            .into_iter()
                            .zip(locations)
                            .filter_map(|(name, node)| {
                                node.map(|(mode, id)| (name.as_str().to_owned(), mode, id))
                            })
                            .collect(),
                    )
                }
            };
            if !entries.is_empty() {
                state.insert(mount.clone(), Rc::clone(&entries));
            }
            next.insert(
                component.id,
                ComponentProjection {
                    repository: pin.repository,
                    tree: pin.tree,
                    mount: mount.clone(),
                    entries,
                },
            );
        }
        self.last = next;
        // No cache grows with the number of historical compositions.
        self.repositories.retain(|(component, repository), _| {
            self.last
                .get(component)
                .is_some_and(|pin| pin.repository == *repository)
        });
        Ok(state)
    }
}

pub(super) fn changed(now: &MountedState, old: &MountedState) -> bool {
    if now.keys().eq(old.keys()) {
        return now
            .values()
            .zip(old.values())
            .any(|(a, b)| !Rc::ptr_eq(a, b) && a != b);
    }
    // A mount can be reorganized with exactly the same file projection.
    // Compare the mounted path values, not the historical grouping.
    let flatten = |state: &MountedState| -> Vec<(String, Mode, ObjectId)> {
        let mut rows = state
            .values()
            .flat_map(|items| items.iter().cloned())
            .collect::<Vec<_>>();
        rows.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        rows
    };
    flatten(now) != flatten(old)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mount_regrouping_is_not_itself_a_selected_file_change() {
        let id: ObjectId = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
            .parse()
            .unwrap();
        let entry = ("org/code/src/lib.rs".to_owned(), Mode::File, id);
        let old = BTreeMap::from([("org".to_owned(), Rc::new(vec![entry.clone()]))]);
        let now = BTreeMap::from([("org/code".to_owned(), Rc::new(vec![entry]))]);
        assert!(!changed(&now, &old));
        assert!(changed(&now, &BTreeMap::new()));
    }
}
