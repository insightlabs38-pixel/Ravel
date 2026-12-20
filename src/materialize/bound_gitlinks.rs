//! Materialize a historical project with explicitly approved local Git donors.
use super::*;
use crate::{
    git_exchange::{read_gitlink, read_pool_gitlink, translate_bound_tree},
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
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub projected: bool,
}

#[derive(Clone, Copy)]
pub struct GitlinkExportOptions {
    pub donor_budget: u64,
    pub large_blob_budget: Option<u64>,
    pub safe_links: bool,
    pub literal_links: bool,
}

#[derive(Debug, Serialize)]
pub struct MaterializedGitlinks {
    #[serde(flatten)]
    pub tree: Materialized,
    pub bindings: Vec<MaterializedGitlink>,
    pub decoded_donor_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub streamed_donor_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub links: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub literal_links: Option<usize>,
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
        self.materialize_bound_gitlinks_with_budgets(revision, bindings, into, donor_budget, None)
    }

    pub fn materialize_bound_gitlinks_with_budgets(
        &self,
        revision: &Revision,
        bindings: &[GitlinkBinding],
        into: &Path,
        donor_budget: u64,
        large_blob_budget: Option<u64>,
    ) -> io::Result<MaterializedGitlinks> {
        self.materialize_bound_gitlinks_with_options(
            revision,
            bindings,
            into,
            GitlinkExportOptions {
                donor_budget,
                large_blob_budget,
                safe_links: false,
                literal_links: false,
            },
        )
    }

    pub fn materialize_bound_gitlinks_with_options(
        &self,
        revision: &Revision,
        bindings: &[GitlinkBinding],
        into: &Path,
        options: GitlinkExportOptions,
    ) -> io::Result<MaterializedGitlinks> {
        self.materialize_gitlink_paths(revision, bindings, into, &[], options)
    }

    /// Only the explicitly selected donor paths are decoded. Selections may
    /// cross a Gitlink, but each crossed mount still needs an exact local donor.
    pub fn materialize_gitlink_paths(
        &self,
        revision: &Revision,
        bindings: &[GitlinkBinding],
        into: &Path,
        paths: &[RepoPath],
        options: GitlinkExportOptions,
    ) -> io::Result<MaterializedGitlinks> {
        let picks = (!paths.is_empty())
            .then(|| selected_paths(paths))
            .transpose()?;
        let GitlinkExportOptions {
            donor_budget,
            large_blob_budget,
            safe_links,
            literal_links,
        } = options;
        if safe_links && literal_links {
            return Err(invalid("choose safe links or literal links, not both"));
        }
        if safe_links && !cfg!(any(target_os = "linux", target_os = "macos")) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "safe link export with Gitlink donors requires Linux or macOS",
            ));
        }
        let found = self.inspect_revision(revision)?;
        let mut manifest = Manifest::collect_policy(
            found.commit.root,
            picks.as_ref(),
            |id| self.pool().get_metadata(id, Kind::Tree),
            safe_links || literal_links,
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
            if donors
                .insert(binding.path.clone(), &binding.donor)
                .is_some()
            {
                return Err(invalid("Gitlink path was bound more than once"));
            }
        }
        if pending.is_empty() {
            return Err(invalid("selected native revision contains no Gitlinks"));
        }
        let originals: HashSet<_> = manifest
            .entries
            .values()
            .filter_map(|(mode, id)| {
                matches!(mode, Mode::File | Mode::Executable | Mode::Symlink).then_some(*id)
            })
            .collect();
        let mut path_weight = manifest
            .entries
            .keys()
            .map(|path| path.as_str().len() + 96)
            .sum::<usize>();
        let pool_scratch = tempfile::tempdir_in(&parent)?;
        let pool = LoosePool::open(pool_scratch.path())?;
        let mut remaining = donor_budget;
        let mut remaining_large = large_blob_budget;
        let mut receipts = Vec::with_capacity(pending.len());
        let mut verified_trees = BTreeMap::new();
        while let Some((path, pin)) = pending.pop_first() {
            let donor = donors.remove(&path).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("no explicit local donor for Gitlink {}", path.as_str()),
                )
            })?;
            if !fs::symlink_metadata(donor)?.is_dir() {
                return Err(invalid("approved Git donor must be an ordinary directory"));
            }
            let source = fs::canonicalize(donor)?;
            if target.starts_with(&source) {
                return Err(invalid("Gitlink export must be independent of each donor"));
            }
            let partial = picks
                .as_ref()
                .and_then(|all| child_picks(all, path.as_str()));
            let tree = match verified_trees.entry((source, pin, partial.clone())) {
                std::collections::btree_map::Entry::Occupied(found) => *found.get(),
                std::collections::btree_map::Entry::Vacant(slot) => {
                    let tree = translate_bound_tree(
                        &slot.key().0,
                        pin,
                        &pool,
                        &mut remaining,
                        &mut remaining_large,
                        partial.as_ref(),
                    )?;
                    *slot.insert(tree)
                }
            };
            // A nested pin needs its own explicit full output-path binding.
            // Donor .gitmodules, symlinks and worktree bytes are never followed.
            let child = Manifest::collect_policy(
                tree,
                partial.as_ref(),
                |id| pool.get_metadata(id, Kind::Tree),
                safe_links || literal_links,
                true,
            )?;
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
                let joined: RepoPath = joined.parse().map_err(io::Error::other)?;
                if manifest.entries.insert(joined.clone(), entry).is_some() {
                    return Err(invalid(
                        "combined Gitlink export path overlaps a native file",
                    ));
                }
                if entry.0 == Mode::Gitlink {
                    pending.insert(joined, read_pool_gitlink(&pool, entry.1)?);
                }
            }
            receipts.push(MaterializedGitlink {
                path: path.as_str().to_owned(),
                git_commit: pin.to_string(),
                native_tree: tree.to_string(),
                projected: partial.is_some(),
            });
        }
        if let Some((extra, _)) = donors.first_key_value() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "bound path is not a Gitlink in the exact native snapshot: {}",
                    extra.as_str()
                ),
            ));
        }
        let literal_count = literal_links.then(|| manifest.links_as_files());
        let pool_for = |id| {
            if originals.contains(&id) {
                self.pool()
            } else {
                &pool
            }
        };
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let verified = if safe_links {
            let mounts = receipts.iter().map(|pin| pin.path.clone()).collect();
            super::linked_export::prepare_links(&mut manifest, picks.as_ref(), &mounts, pool_for)?
        } else {
            Vec::new()
        };
        let tree = crate::bundle::restore_new(
            &target,
            |private| {
                let tree = write_materialized(
                    found.id,
                    manifest,
                    private,
                    true,
                    MaterializeRoot::Private,
                    |id, file| pool_for(id).copy_blob(id, file),
                )?;
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                if !verified.is_empty() {
                    super::linked_export::publish_links(private, &verified)?;
                }
                Ok(tree)
            },
            || {},
        )?;
        Ok(MaterializedGitlinks {
            tree,
            bindings: receipts,
            decoded_donor_bytes: donor_budget - remaining,
            streamed_donor_bytes: large_blob_budget
                .zip(remaining_large)
                .map(|(total, left)| total - left),
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            links: safe_links.then_some(verified.len()),
            #[cfg(not(any(target_os = "linux", target_os = "macos")))]
            links: None,
            literal_links: literal_count,
        })
    }
}

fn child_picks(all: &BTreeSet<String>, path: &str) -> Option<BTreeSet<String>> {
    if all.contains(path)
        || path
            .match_indices('/')
            .any(|(cut, _)| all.contains(&path[..cut]))
    {
        return None;
    }
    let prefix = format!("{path}/");
    Some(
        all.range(prefix.clone()..)
            .take_while(|candidate| candidate.starts_with(&prefix))
            .map(|candidate| candidate[prefix.len()..].to_owned())
            .collect(),
    )
}
