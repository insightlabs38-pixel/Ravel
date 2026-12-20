//! Materialize a historical project with explicitly approved local Git donors.
use super::*;
use crate::{
    git_exchange::{read_gitlink, translate_bound_tree},
    pool::LoosePool,
};

#[derive(Clone, Debug)]
pub struct GitlinkBinding {
    pub path: RepoPath,
    pub donor: PathBuf,
}

impl std::str::FromStr for GitlinkBinding {
    type Err = io::Error;

    fn from_str(binding: &str) -> io::Result<Self> {
        let (path, donor) = binding
            .split_once('=')
            .filter(|(_, donor)| !donor.is_empty())
            .ok_or_else(|| invalid("Gitlink binding requires PATH=LOCAL_GIT_REPOSITORY"))?;
        Ok(Self {
            path: path.parse().map_err(io::Error::other)?,
            donor: donor.into(),
        })
    }
}

#[derive(Debug, Serialize)]
pub struct MaterializedGitlink {
    pub path: String,
    pub git_commit: String,
    pub native_tree: String,
}

#[derive(Debug, Serialize)]
pub struct MaterializedGitlinks {
    #[serde(flatten)]
    pub tree: Materialized,
    pub bindings: Vec<MaterializedGitlink>,
    pub decoded_donor_bytes: u64,
}

impl Repository {
    /// Resolve every Gitlink using its declared, local independent donor.
    /// No Git configuration is taken from the superproject, no ref is
    /// changed, and nothing is published until all snapshot bytes verify.
    pub fn materialize_bound_gitlinks(
        &self,
        revision: &Revision,
        bindings: &[GitlinkBinding],
        into: &Path,
        donor_budget: u64,
    ) -> io::Result<MaterializedGitlinks> {
        let found = self.inspect_revision(revision)?;
        let mut manifest = Manifest::collect_policy(
            found.commit.root,
            None,
            |id| self.pool().get_metadata(id, Kind::Tree),
            false,
            true,
        )?;
        let mut pending = BTreeMap::new();
        for (path, (mode, id)) in &manifest.entries {
            if *mode == Mode::Gitlink {
                pending.insert(path.clone(), read_gitlink(self, *id)?);
            }
        }
        let mut donors = BTreeMap::new();
        let parent = into
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .canonicalize()?;
        let target = into
            .file_name()
            .ok_or_else(|| invalid("Gitlink export requires a new directory"))?;
        let target = parent.join(target);
        match fs::symlink_metadata(&target) {
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "Gitlink export destination exists",
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
        if target.starts_with(&self.info().root) {
            return Err(invalid(
                "Gitlink export must be independent of the superproject workspace",
            ));
        }
        for binding in bindings {
            if !pending.contains_key(&binding.path) {
                return Err(invalid(
                    "bound path is not a Gitlink in the exact native revision",
                ));
            }
            if !fs::symlink_metadata(&binding.donor)?.is_dir() {
                return Err(invalid("approved Git donor must be an ordinary directory"));
            }
            let source = fs::canonicalize(&binding.donor)?;
            if target.starts_with(&source) {
                return Err(invalid("Gitlink export must be independent of each donor"));
            }
            if donors.insert(binding.path.clone(), source).is_some() {
                return Err(invalid("Gitlink path was bound more than once"));
            }
        }
        if pending.is_empty() || donors.len() != pending.len() {
            return Err(invalid(
                "provide one explicit local donor for every Gitlink",
            ));
        }
        let originals: HashSet<_> = manifest
            .entries
            .values()
            .filter_map(|(mode, id)| matches!(mode, Mode::File | Mode::Executable).then_some(*id))
            .collect();
        let mut path_weight = manifest
            .entries
            .keys()
            .map(|path| path.as_str().len() + 96)
            .sum::<usize>();
        let pool_scratch = tempfile::tempdir_in(&parent)?;
        let pool = LoosePool::open(pool_scratch.path())?;
        let mut remaining = donor_budget;
        let mut receipts = Vec::with_capacity(pending.len());
        let mut verified_trees = BTreeMap::new();
        for (path, pin) in pending {
            let source = donors.remove(&path).expect("donor enumeration was checked");
            let tree = match verified_trees.entry((source, pin)) {
                std::collections::btree_map::Entry::Occupied(found) => *found.get(),
                std::collections::btree_map::Entry::Vacant(slot) => {
                    let tree = translate_bound_tree(&slot.key().0, pin, &pool, &mut remaining)?;
                    *slot.insert(tree)
                }
            };
            // The stock manifest keeps portable names and ordinary files.
            // Nested Gitlinks and symlinks require their own defined binding policy.
            let child = Manifest::collect_from(tree, None, |id| pool.get_metadata(id, Kind::Tree))?;
            if manifest.entries.len() + child.entries.len() > MAX_ENTRIES {
                return Err(invalid("combined Gitlink export exceeds entry budget"));
            }
            manifest
                .entries
                .insert(path.clone(), (Mode::Directory, tree));
            manifest.files += child.files;
            manifest.directories += child.directories + 1;
            for (relative, entry) in child.entries {
                let joined = format!("{}/{}", path.as_str(), relative.as_str());
                path_weight += joined.len() + 96;
                if path_weight > PATH_BUDGET || joined.split('/').count() > 256 {
                    return Err(invalid("combined Gitlink export exceeds path budget"));
                }
                if manifest
                    .entries
                    .insert(joined.parse().map_err(io::Error::other)?, entry)
                    .is_some()
                {
                    return Err(invalid(
                        "combined Gitlink export path overlaps a native file",
                    ));
                }
            }
            receipts.push(MaterializedGitlink {
                path: path.as_str().to_owned(),
                git_commit: pin.to_string(),
                native_tree: tree.to_string(),
            });
        }
        let tree = crate::bundle::restore_new(
            &target,
            |private| {
                write_materialized(
                    found.id,
                    manifest,
                    private,
                    true,
                    MaterializeRoot::Private,
                    |id, file| {
                        // A shared ID never substitutes donor bytes where
                        // the original workspace itself must supply that body.
                        if originals.contains(&id) {
                            self.pool().copy_blob(id, file)
                        } else {
                            pool.copy_blob(id, file)
                        }
                    },
                )
            },
            || {},
        )?;
        Ok(MaterializedGitlinks {
            tree,
            bindings: receipts,
            decoded_donor_bytes: donor_budget - remaining,
        })
    }
}
