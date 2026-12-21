//! Materialize a verified immutable revision into a fresh, separate directory.
//! This never changes the source repository, staged index, or current branch.
use crate::{
    format::{Kind, MetadataObject, Mode},
    object::ObjectId,
    path::RepoPath,
    repository::Repository,
    restore::{apply_mode, open_parent},
    selector::Revision,
};
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod linked_export;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub use linked_export::MaterializedWithLinks;
#[cfg(windows)]
pub(crate) use linked_export::create_windows_link;

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod bound_gitlinks;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub use bound_gitlinks::{
    GitlinkBinding, GitlinkExportOptions, GitlinkLfsBinding, GitlinkLfsOptions,
    MaterializedGitlink, MaterializedGitlinks,
};

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod lfs;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub use lfs::MaterializedLfs;
pub(crate) use lfs::RunPath as LfsRunPath;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub(crate) use lfs::{LfsPlan, open_lfs_store};

pub(crate) const MAX_LINK_TARGET: u64 = 4096;
const MARKER: &str = ".ravel";
pub(crate) const MAX_ENTRIES: usize = 1_000_000;
pub(crate) const PATH_BUDGET: usize = 64 << 20;

#[derive(Debug, Serialize)]
pub struct Materialized {
    pub commit: String,
    pub files: usize,
    pub directories: usize,
}

#[derive(Debug, Serialize)]
pub struct MaterializedWithLiteralLinks {
    #[serde(flatten)]
    pub tree: Materialized,
    pub literal_links: usize,
}

/// Proof of the exact native source checked in Project-wide preflight.
pub(crate) struct VerifiedExport {
    repository: Uuid,
    root: PathBuf,
    commit: ObjectId,
    tree: ObjectId,
}

struct Manifest {
    entries: BTreeMap<RepoPath, (Mode, ObjectId)>,
    files: usize,
    directories: usize,
    #[cfg(unix)]
    path_weight: usize,
}

#[cfg(unix)]
pub(crate) struct ScopedInputs {
    pub(crate) identity: ObjectId,
    repository: Uuid,
    root: PathBuf,
    pub(crate) commit: ObjectId,
    pub(crate) tree: ObjectId,
    manifest: Manifest,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    links: Vec<linked_export::CheckedLink>,
}

#[cfg(unix)]
impl ScopedInputs {
    pub(crate) fn path_weight(&self) -> usize {
        let weight = self.manifest.path_weight;
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let weight = weight
            + self
                .links
                .iter()
                .map(|(_, text, _)| text.len())
                .sum::<usize>();
        weight
    }
}

impl Repository {
    pub fn materialize(&self, revision: &Revision, into: &Path) -> io::Result<Materialized> {
        self.materialize_with_directory_sync(revision, into, true)
    }

    /// Materialize the full pinned source of a Run or history probe.
    /// This does not relax the separate scoped-input or isolated-task rules.
    pub fn materialize_run_source(
        &self,
        revision: &Revision,
        into: &Path,
    ) -> io::Result<Materialized> {
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        {
            let found = self.inspect_revision(revision)?;
            let mut manifest = Manifest::collect_with_links(
                found.commit.root,
                None,
                |id| self.pool().get_metadata(id, Kind::Tree),
                true,
            )?;
            let links =
                linked_export::prepare_links(&mut manifest, None, &BTreeSet::new(), |_| {
                    self.pool()
                })?;
            if links.is_empty() {
                self.verify_materialized_blobs(&manifest)?;
                return self.write_materialized(found.id, manifest, into, true);
            }
            // Every distinct regular Blob is verified during installation in
            // a private stage. The linked path exposes no partial checkout.
            let result = linked_export::write_checked(self, found.id, manifest, into, &links)?;
            Ok(result.tree)
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        self.materialize(revision, into)
    }

    fn materialize_with_directory_sync(
        &self,
        revision: &Revision,
        into: &Path,
        grouped: bool,
    ) -> io::Result<Materialized> {
        self.materialize_selected(revision, into, grouped, None)
    }

    /// Export link targets as inert ordinary file bytes, not symlinks.
    /// The immutable history and any registered worktree remain unchanged.
    pub fn materialize_with_literal_links(
        &self,
        revision: &Revision,
        into: &Path,
        paths: &[RepoPath],
    ) -> io::Result<MaterializedWithLiteralLinks> {
        if !cfg!(any(target_os = "linux", target_os = "macos", windows)) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "literal link exports require atomic new-directory publication",
            ));
        }
        let parent = into
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .canonicalize()?;
        let name = into
            .file_name()
            .ok_or_else(|| invalid("literal link export needs a new named directory"))?;
        let into = parent.join(name);
        if into.starts_with(self.info().root.join(MARKER)) {
            return Err(invalid(
                "literal link export cannot write into repository metadata",
            ));
        }
        let found = self.inspect_revision(revision)?;
        let picks = (!paths.is_empty())
            .then(|| selected_paths(paths))
            .transpose()?;
        let mut manifest = Manifest::collect_with_links(
            found.commit.root,
            picks.as_ref(),
            |id| self.pool().get_metadata(id, Kind::Tree),
            true,
        )?;
        let literal_links = manifest.links_as_files();
        let tree = crate::bundle::restore_new(
            &into,
            |private| {
                write_materialized(
                    found.id,
                    manifest,
                    private,
                    true,
                    MaterializeRoot::Private,
                    |id, output| self.pool().copy_blob(id, output),
                )
            },
            || {},
        )?;
        Ok(MaterializedWithLiteralLinks {
            tree,
            literal_links,
        })
    }

    /// Recover exact case-distinct names as ordinary files at a new location.
    /// The private receiver must create every requested entry exclusively;
    /// a filesystem that aliases two selected names refuses the entire view.
    pub fn materialize_exact_case(
        &self,
        revision: &Revision,
        into: &Path,
        paths: &[RepoPath],
    ) -> io::Result<Materialized> {
        if !cfg!(any(target_os = "linux", target_os = "macos", windows)) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "exact-case exports require atomic directory publication",
            ));
        }
        let parent = into
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
            .canonicalize()?;
        let name = into
            .file_name()
            .ok_or_else(|| invalid("exact-case export needs a new named directory"))?;
        let destination = parent.join(name);
        if destination.starts_with(self.info().root.join(MARKER))
            || destination.starts_with(self.pool().root())
        {
            return Err(invalid(
                "exact-case export cannot write into native metadata",
            ));
        }
        let found = self.inspect_revision(revision)?;
        let picks = (!paths.is_empty())
            .then(|| selected_paths(paths))
            .transpose()?;
        let manifest = Manifest::collect_policy(
            found.commit.root,
            picks.as_ref(),
            |id| self.pool().get_metadata(id, Kind::Tree),
            false,
            false,
            true,
        )?;
        let expected = manifest
            .entries
            .iter()
            .map(|(path, (mode, _))| (path.clone(), *mode == Mode::Directory))
            .collect();
        crate::bundle::restore_new(
            &destination,
            |stage| {
                let receipt = write_materialized(
                    found.id,
                    manifest,
                    stage,
                    true,
                    MaterializeRoot::Private,
                    |id, output| self.pool().copy_blob(id, output),
                )?;
                verify_exact_export_names(stage, expected)?;
                Ok(receipt)
            },
            || {},
        )
    }

    /// Export exact native paths into a fresh, non-authoritative directory.
    pub fn materialize_paths(
        &self,
        revision: &Revision,
        into: &Path,
        paths: &[RepoPath],
    ) -> io::Result<Materialized> {
        let selection = selected_paths(paths)?;
        self.materialize_selected(revision, into, true, Some(&selection))
    }

    /// Materialize a previously normalized and byte-admitted edit scope.
    /// The usual Tree and exact output budgets still apply.
    pub(crate) fn materialize_edit_scope(
        &self,
        revision: &Revision,
        into: &Path,
        scope: &crate::path::PathScope,
    ) -> io::Result<Materialized> {
        let selection = scope
            .roots()
            .iter()
            .map(|path| path.as_str().to_owned())
            .collect();
        self.materialize_selected(revision, into, true, Some(&selection))
    }

    #[cfg(unix)]
    pub(crate) fn scoped_inputs(
        &self,
        commit: ObjectId,
        paths: &[RepoPath],
    ) -> io::Result<ScopedInputs> {
        let selection = selected_paths(paths)?;
        self.capture_scoped_inputs(commit, paths, Some(selection), false)
    }

    #[cfg(unix)]
    pub(crate) fn scoped_inputs_for_mount(
        &self,
        commit: ObjectId,
        paths: &[RepoPath],
        whole: bool,
        checked_links: bool,
    ) -> io::Result<ScopedInputs> {
        let selection = if whole {
            None
        } else {
            // The separate declared-path admission belongs to the composed
            // capture. Keep the normal sparse-export CLI selection cap.
            Some(selected_paths_with_limit(paths, MAX_ENTRIES)?)
        };
        self.capture_scoped_inputs(commit, paths, selection, checked_links)
    }

    #[cfg(unix)]
    fn capture_scoped_inputs(
        &self,
        commit: ObjectId,
        paths: &[RepoPath],
        selection: Option<BTreeSet<String>>,
        checked_links: bool,
    ) -> io::Result<ScopedInputs> {
        let tree = self
            .inspect_revision(&Revision::Commit(commit))?
            .commit
            .root;
        let manifest = if checked_links && cfg!(any(target_os = "linux", target_os = "macos")) {
            Manifest::collect_with_links(
                tree,
                selection.as_ref(),
                |id| self.pool().get_metadata(id, Kind::Tree),
                true,
            )?
        } else {
            Manifest::collect(self, tree, selection.as_ref())?
        };
        if selection.is_none() && paths.iter().any(|p| !manifest.entries.contains_key(p)) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "a declared input path does not exist in the selected mount",
            ));
        }
        let mut h = blake3::Hasher::new();
        h.update(b"RAVEL\0PIPELINE-SCOPED-NATIVE-INPUTS\0v1\0");
        h.update(&(manifest.entries.len() as u64).to_le_bytes());
        for (path, &(mode, id)) in &manifest.entries {
            h.update(&(path.as_str().len() as u32).to_le_bytes());
            h.update(path.as_str().as_bytes());
            h.update(&[mode as u8]);
            if mode != Mode::Directory {
                h.update(&id.0);
            }
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let (manifest, links) = if checked_links {
            let mut manifest = manifest;
            let links = linked_export::prepare_links(
                &mut manifest,
                selection.as_ref(),
                &BTreeSet::new(),
                |_| self.pool(),
            )?;
            (manifest, links)
        } else {
            (manifest, Vec::new())
        };
        Ok(ScopedInputs {
            identity: ObjectId(*h.finalize().as_bytes()),
            repository: self.info().id,
            root: self.info().root.clone(),
            commit,
            tree,
            manifest,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            links,
        })
    }

    #[cfg(unix)]
    pub(crate) fn admit_scoped_input_bytes(
        &self,
        scope: &ScopedInputs,
        remaining: &mut u64,
    ) -> io::Result<()> {
        if self.info().id != scope.repository || self.info().root != scope.root {
            return Err(invalid(
                "scoped inputs belong to a different repository binding",
            ));
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        for (_, text, _) in &scope.links {
            *remaining = remaining
                .checked_sub(text.len() as u64)
                .ok_or_else(|| invalid("development source exceeds its logical byte budget"))?;
        }
        for &(mode, id) in scope.manifest.entries.values() {
            if mode != Mode::Directory {
                *remaining = remaining
                    .checked_sub(self.pool().blob_length(id)?)
                    .ok_or_else(|| invalid("development source exceeds its logical byte budget"))?;
            }
        }
        Ok(())
    }

    #[cfg(unix)]
    pub(crate) fn materialize_scoped_inputs(
        &self,
        scope: ScopedInputs,
        into: &Path,
    ) -> io::Result<Materialized> {
        if self.info().id != scope.repository || self.info().root != scope.root {
            return Err(invalid(
                "scoped inputs belong to a different repository binding",
            ));
        }
        // A private run cannot dispatch an incomplete tree. Each copied Blob
        // is verified before exposure, without rereading an omitted subtree.
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if !scope.links.is_empty() {
            return linked_export::write_checked(
                self,
                scope.commit,
                scope.manifest,
                into,
                &scope.links,
            )
            .map(|result| result.tree);
        }
        self.write_materialized(scope.commit, scope.manifest, into, true)
    }

    pub(crate) fn verify_export_pin(
        &self,
        commit: ObjectId,
        tree: ObjectId,
    ) -> io::Result<VerifiedExport> {
        if self
            .inspect_revision(&Revision::Commit(commit))?
            .commit
            .root
            != tree
        {
            return Err(invalid("Snapshot component tree changed"));
        }
        self.verify_commit_closure(commit)?;
        Ok(VerifiedExport {
            repository: self.info().id,
            root: self.info().root.clone(),
            commit,
            tree,
        })
    }

    /// The caller will atomically publish the complete clone from its
    /// private stage. Verify each Blob during its copy, not in a separate
    /// preflight for a destination the caller cannot see yet.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    pub(crate) fn materialize_atomic_clone_stage(
        &self,
        commit: ObjectId,
        scratch: &tempfile::TempDir,
    ) -> io::Result<PathBuf> {
        let found = self.inspect_revision(&Revision::Commit(commit))?;
        let mut manifest = Manifest::collect_with_links(
            found.commit.root,
            None,
            |id| self.pool().get_metadata(id, Kind::Tree),
            true,
        )?;
        let links =
            linked_export::prepare_links(&mut manifest, None, &BTreeSet::new(), |_| self.pool())?;
        let prepared = scratch.path().join("verified-checkout");
        self.write_materialized(found.id, manifest, &prepared, true)?;
        if !links.is_empty() {
            linked_export::publish_links(&prepared, &links)?;
        }
        Ok(prepared)
    }

    pub(crate) fn materialize_verified(
        &self,
        verified: &VerifiedExport,
        into: &Path,
    ) -> io::Result<Materialized> {
        if self.info().id != verified.repository || self.info().root != verified.root {
            return Err(invalid("verified export belongs to a different binding"));
        }
        let found = self.inspect_revision(&Revision::Commit(verified.commit))?;
        if found.commit.root != verified.tree {
            return Err(invalid("preverified export does not identify this tree"));
        }
        // Every component is checked as a separate manifest. A link cannot
        // resolve in a neighboring mount just because both are in this Project.
        // The caller publishes the whole Project from its private stage.
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        {
            let mut manifest = Manifest::collect_with_links(
                verified.tree,
                None,
                |id| self.pool().get_metadata(id, Kind::Tree),
                true,
            )?;
            let links =
                linked_export::prepare_links(&mut manifest, None, &BTreeSet::new(), |_| {
                    self.pool()
                })?;
            let receipt = self.write_materialized(found.id, manifest, into, true)?;
            if !links.is_empty() {
                linked_export::publish_links(into, &links)?;
            }
            Ok(receipt)
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        {
            let manifest = Manifest::collect(self, verified.tree, None)?;
            self.write_materialized(found.id, manifest, into, true)
        }
    }

    fn materialize_selected(
        &self,
        revision: &Revision,
        into: &Path,
        grouped: bool,
        selection: Option<&BTreeSet<String>>,
    ) -> io::Result<Materialized> {
        let found = self.inspect_revision(revision)?;
        let manifest = Manifest::collect(self, found.commit.root, selection)?;
        // A standalone export has not had Project-wide deep preflight.
        self.verify_materialized_blobs(&manifest)?;
        self.write_materialized(found.id, manifest, into, grouped)
    }

    fn verify_materialized_blobs(&self, manifest: &Manifest) -> io::Result<()> {
        let mut verified = HashSet::new();
        for &(mode, id) in manifest.entries.values() {
            if mode != Mode::Directory && verified.insert(id) {
                self.pool().verify_blob(id)?;
            }
        }
        Ok(())
    }

    fn write_materialized(
        &self,
        commit: ObjectId,
        manifest: Manifest,
        into: &Path,
        grouped: bool,
    ) -> io::Result<Materialized> {
        write_materialized(
            commit,
            manifest,
            into,
            grouped,
            MaterializeRoot::Create,
            |id, file| self.pool().copy_blob(id, file),
        )
    }

    /// Populate only the private, guarded root of a new repository before READY.
    pub(crate) fn materialize_pending_import(
        &self,
        commit: ObjectId,
        checked_links: bool,
    ) -> io::Result<Materialized> {
        self.require_pending_git_import()?;
        self.materialize_private_checkout(commit, checked_links)
            .map(|(tree, _)| tree)
    }

    pub(crate) fn materialize_pending_archive(
        &self,
        commit: ObjectId,
        checked_links: bool,
    ) -> io::Result<(Materialized, Option<usize>)> {
        self.require_pending_bundle_restore()?;
        self.materialize_private_checkout(commit, checked_links)
    }

    fn materialize_private_checkout(
        &self,
        commit: ObjectId,
        checked_links: bool,
    ) -> io::Result<(Materialized, Option<usize>)> {
        if !checked_links {
            return self
                .materialize_unpublished_worktree(commit)
                .map(|tree| (tree, None));
        }
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        {
            let root = &self.info().root;
            let tree = crate::history::load_commit(self, commit)?.root;
            let mut manifest = Manifest::collect_with_links(
                tree,
                None,
                |id| self.pool().get_metadata(id, Kind::Tree),
                true,
            )?;
            let verified =
                linked_export::prepare_links(&mut manifest, None, &BTreeSet::new(), |_| {
                    self.pool()
                })?;
            let receipt = write_materialized(
                commit,
                manifest,
                root,
                true,
                MaterializeRoot::PendingRepository,
                |id, file| self.pool().copy_blob(id, file),
            )?;
            linked_export::publish_links(root, &verified)?;
            Ok((receipt, Some(verified.len())))
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "safe native link checkout is unavailable",
        ))
    }

    fn materialize_unpublished_worktree(&self, commit: ObjectId) -> io::Result<Materialized> {
        let root = &self.info().root;
        let tree = crate::history::load_commit(self, commit)?.root;
        let manifest = Manifest::collect(self, tree, None)?;
        write_materialized(
            commit,
            manifest,
            root,
            true,
            MaterializeRoot::PendingRepository,
            |id, file| self.pool().copy_blob(id, file),
        )
    }

    pub(crate) fn materialize_private_paths(
        &self,
        commit: ObjectId,
        paths: &[RepoPath],
        private: &Path,
    ) -> io::Result<Materialized> {
        let root = crate::history::load_commit(self, commit)?.root;
        materialize_private_paths(
            commit,
            root,
            paths,
            private,
            |id| self.pool().get_metadata(id, Kind::Tree),
            |id, file| self.pool().copy_blob(id, file),
        )
    }
}

pub(crate) fn materialize_private_paths(
    commit: ObjectId,
    tree: ObjectId,
    paths: &[RepoPath],
    private: &Path,
    tree_reader: impl FnMut(ObjectId) -> io::Result<MetadataObject>,
    blob_writer: impl FnMut(ObjectId, &mut fs::File) -> io::Result<()>,
) -> io::Result<Materialized> {
    private_path_plan(commit, tree, paths, tree_reader)?.materialize(private, blob_writer)
}

pub(crate) struct PrivatePathPlan {
    commit: ObjectId,
    manifest: Manifest,
    root: MaterializeRoot,
}

pub(crate) fn private_path_plan(
    commit: ObjectId,
    tree: ObjectId,
    paths: &[RepoPath],
    tree_reader: impl FnMut(ObjectId) -> io::Result<MetadataObject>,
) -> io::Result<PrivatePathPlan> {
    let picks = selected_paths(paths)?;
    let manifest = Manifest::collect_from(tree, Some(&picks), tree_reader)?;
    Ok(PrivatePathPlan {
        commit,
        manifest,
        root: MaterializeRoot::Private,
    })
}

/// The caller admitted a bounded path manifest instead of literal argv.
pub(crate) fn private_path_manifest_plan(
    commit: ObjectId,
    tree: ObjectId,
    paths: &[RepoPath],
    tree_reader: impl FnMut(ObjectId) -> io::Result<MetadataObject>,
) -> io::Result<PrivatePathPlan> {
    let picks = selected_paths_with_limit(paths, MAX_ENTRIES)?;
    let manifest = Manifest::collect_from(tree, Some(&picks), tree_reader)?;
    Ok(PrivatePathPlan {
        commit,
        manifest,
        root: MaterializeRoot::Private,
    })
}

impl PrivatePathPlan {
    pub(crate) fn with_readable_files(mut self, readable: bool) -> Self {
        if readable {
            self.root = MaterializeRoot::PrivateTree { readable: true };
        }
        self
    }

    pub(crate) fn blobs(&self) -> impl Iterator<Item = ObjectId> + '_ {
        self.manifest
            .entries
            .values()
            .filter_map(|(mode, id)| (*mode != Mode::Directory).then_some(*id))
    }

    pub(crate) fn materialize(
        self,
        private: &Path,
        blob_writer: impl FnMut(ObjectId, &mut fs::File) -> io::Result<()>,
    ) -> io::Result<Materialized> {
        write_materialized(
            self.commit,
            self.manifest,
            private,
            true,
            self.root,
            blob_writer,
        )
    }
}

pub(crate) fn materialize_private_tree(
    commit: ObjectId,
    tree: ObjectId,
    private: &Path,
    readable: bool,
    tree_reader: impl FnMut(ObjectId) -> io::Result<MetadataObject>,
    blob_writer: impl FnMut(ObjectId, &mut fs::File) -> io::Result<()>,
) -> io::Result<Materialized> {
    private_tree_plan(commit, tree, readable, tree_reader)?.materialize(private, blob_writer)
}

pub(crate) fn private_tree_plan(
    commit: ObjectId,
    tree: ObjectId,
    readable: bool,
    tree_reader: impl FnMut(ObjectId) -> io::Result<MetadataObject>,
) -> io::Result<PrivatePathPlan> {
    let manifest = Manifest::collect_from(tree, None, tree_reader)?;
    Ok(PrivatePathPlan {
        commit,
        manifest,
        root: MaterializeRoot::PrivateTree { readable },
    })
}

#[derive(Clone, Copy)]
enum MaterializeRoot {
    Create,
    Private,
    PrivateTree { readable: bool },
    PendingRepository,
}
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub(crate) fn extract_tag_tree(
    repo: &Repository,
    tree: ObjectId,
    into: &Path,
) -> io::Result<(usize, usize)> {
    let manifest =
        Manifest::collect_from(tree, None, |id| repo.pool().get_metadata(id, Kind::Tree))?;
    crate::bundle::restore_new(
        into,
        |private| {
            write_manifest(
                manifest,
                private,
                true,
                MaterializeRoot::PrivateTree { readable: false },
                |id, file| repo.pool().copy_blob(id, file),
            )
        },
        || {},
    )
}

fn write_materialized(
    commit: ObjectId,
    manifest: Manifest,
    into: &Path,
    grouped: bool,
    destination: MaterializeRoot,
    blob_writer: impl FnMut(ObjectId, &mut fs::File) -> io::Result<()>,
) -> io::Result<Materialized> {
    let (files, directories) = write_manifest(manifest, into, grouped, destination, blob_writer)?;
    Ok(Materialized {
        commit: commit.to_string(),
        files,
        directories,
    })
}

fn write_manifest(
    manifest: Manifest,
    into: &Path,
    grouped: bool,
    destination: MaterializeRoot,
    mut blob_writer: impl FnMut(ObjectId, &mut fs::File) -> io::Result<()>,
) -> io::Result<(usize, usize)> {
    write_path_manifest(manifest, into, grouped, destination, |_, id, file| {
        blob_writer(id, file)
    })
}

fn write_path_manifest(
    manifest: Manifest,
    into: &Path,
    grouped: bool,
    destination: MaterializeRoot,
    mut blob_writer: impl FnMut(&RepoPath, ObjectId, &mut fs::File) -> io::Result<()>,
) -> io::Result<(usize, usize)> {
    if matches!(destination, MaterializeRoot::Create) {
        fs::create_dir(into).map_err(|error| {
            io::Error::new(error.kind(), format!("{}: {error}", into.display()))
        })?;
    }
    let readable = matches!(destination, MaterializeRoot::PrivateTree { readable: true });
    let root = Dir::open_ambient_dir(into, ambient_authority())?;
    let add_marker = !matches!(destination, MaterializeRoot::PendingRepository);
    if add_marker {
        let mut flag = root.open_with(MARKER, OpenOptions::new().write(true).create_new(true))?;
        flag.write_all(b"Ravel materialization incomplete; do not use partial files.\n")?;
        flag.into_std().sync_all()?;
        sync_dir(&root)?;
    }
    let mut entries = manifest.entries.into_iter().peekable();
    while let Some((path, entry)) = entries.next() {
        let (parent, name) = entry_location(&path);
        let directory = if parent.is_empty() {
            root.try_clone()?
        } else {
            open_parent(root.try_clone()?, parent)?
        };
        install_materialized(&directory, &path, name, entry, readable, &mut blob_writer)?;
        if grouped {
            while entries
                .peek()
                .is_some_and(|(next, _)| entry_location(next).0 == parent)
            {
                let (next, entry) = entries.next().expect("materialization entry was peeked");
                install_materialized(
                    &directory,
                    &next,
                    entry_location(&next).1,
                    entry,
                    readable,
                    &mut blob_writer,
                )?;
            }
        }
        // Keep the marker until the last consecutive parent group has been synced.
        sync_dir(&directory)?;
    }
    if add_marker {
        root.remove_file(MARKER)?;
    }
    sync_dir(&root)?;
    #[cfg(unix)]
    fs::File::open(
        into.parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new(".")),
    )?
    .sync_all()?;
    Ok((manifest.files, manifest.directories))
}

fn install_materialized(
    directory: &Dir,
    path: &RepoPath,
    name: &str,
    entry: (Mode, ObjectId),
    readable: bool,
    blob_writer: &mut impl FnMut(&RepoPath, ObjectId, &mut fs::File) -> io::Result<()>,
) -> io::Result<()> {
    let (mode, id) = entry;
    if mode == Mode::Directory {
        return directory.create_dir(name);
    }
    let staged = format!(".ravel-materialize-{}", Uuid::new_v4());
    let mut file = directory
        .open_with(
            &staged,
            OpenOptions::new()
                .read(readable)
                .write(true)
                .create_new(true),
        )?
        .into_std();
    let install = (|| {
        blob_writer(path, id, &mut file)?;
        apply_mode(&file, mode)?;
        file.sync_all()?;
        drop(file);
        directory.hard_link(&staged, directory, name)
    })();
    let cleanup = directory.remove_file(staged);
    install.and(cleanup)?;
    #[cfg(test)]
    if std::env::var_os("RAVEL_MATERIALIZE_TEST_CUT").is_some() {
        std::process::exit(91);
    }
    Ok(())
}

/// Check the names returned by the destination filesystem. Some filesystems
/// can normalize a spelling even when file creation itself succeeds.
fn verify_exact_export_names(
    stage: &Path,
    mut expected: BTreeMap<RepoPath, bool>,
) -> io::Result<()> {
    fn visit(
        directory: &Dir,
        prefix: &str,
        expected: &mut BTreeMap<RepoPath, bool>,
    ) -> io::Result<()> {
        for item in directory.entries()? {
            let item = item?;
            let name = item.file_name();
            let name = name
                .to_str()
                .ok_or_else(|| invalid("destination returned a non-UTF-8 name"))?;
            let spelling = if prefix.is_empty() {
                name.to_owned()
            } else {
                format!("{prefix}/{name}")
            };
            let kind = item.file_type()?;
            if !(kind.is_file() || kind.is_dir())
                || expected.remove(spelling.as_str()) != Some(kind.is_dir())
            {
                return Err(invalid(
                    "destination did not preserve the exact selected names and file types",
                ));
            }
            if kind.is_dir() {
                let child = crate::restore::open_directory(directory.try_clone()?, name)?;
                visit(&child, &spelling, expected)?;
            }
        }
        Ok(())
    }
    let root = Dir::open_ambient_dir(stage, ambient_authority())?;
    visit(&root, "", &mut expected)?;
    if !expected.is_empty() {
        return Err(invalid(
            "destination omitted one or more exact selected names",
        ));
    }
    Ok(())
}

fn selected_paths(paths: &[RepoPath]) -> io::Result<BTreeSet<String>> {
    selected_paths_with_limit(paths, 1024)
}

fn selected_paths_with_limit(paths: &[RepoPath], limit: usize) -> io::Result<BTreeSet<String>> {
    if !(1..=limit).contains(&paths.len()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("sparse materialization requires 1–{limit} selected paths"),
        ));
    }
    let selected: BTreeSet<_> = paths.iter().map(|path| path.as_str().to_owned()).collect();
    if selected.len() != paths.len() {
        return Err(invalid("sparse materialization repeats a selected path"));
    }
    Ok(selected)
}

fn entry_location(path: &RepoPath) -> (&str, &str) {
    path.as_str()
        .rsplit_once('/')
        .unwrap_or(("", path.as_str()))
}

impl Manifest {
    fn collect(
        repo: &Repository,
        tree: ObjectId,
        selection: Option<&BTreeSet<String>>,
    ) -> io::Result<Self> {
        Self::collect_from(tree, selection, |id| {
            repo.pool().get_metadata(id, Kind::Tree)
        })
    }

    fn collect_from(
        tree: ObjectId,
        selection: Option<&BTreeSet<String>>,
        reader: impl FnMut(ObjectId) -> io::Result<MetadataObject>,
    ) -> io::Result<Self> {
        Self::collect_with_links(tree, selection, reader, false)
    }

    fn links_as_files(&mut self) -> usize {
        let mut links = 0;
        for (mode, _) in self.entries.values_mut() {
            if *mode == Mode::Symlink {
                *mode = Mode::File;
                links += 1;
            }
        }
        self.files += links;
        links
    }

    fn collect_with_links(
        tree: ObjectId,
        selection: Option<&BTreeSet<String>>,
        reader: impl FnMut(ObjectId) -> io::Result<MetadataObject>,
        allow_links: bool,
    ) -> io::Result<Self> {
        Self::collect_policy(tree, selection, reader, allow_links, false, false)
    }

    fn collect_policy(
        tree: ObjectId,
        selection: Option<&BTreeSet<String>>,
        mut reader: impl FnMut(ObjectId) -> io::Result<MetadataObject>,
        allow_links: bool,
        allow_gitlinks: bool,
        exact_case: bool,
    ) -> io::Result<Self> {
        let mut entries = BTreeMap::new();
        let mut pending = vec![(String::new(), tree, 0u16)];
        let mut files = 0;
        let mut directories = 0;
        let mut retained = 0usize;
        let mut visited = 0usize;
        let mut seen = BTreeSet::new();
        while let Some((prefix, tree, depth)) = pending.pop() {
            if depth >= 256 {
                return Err(invalid("snapshot exceeds directory depth"));
            }
            let MetadataObject::Tree(tree) = reader(tree)? else {
                return Err(invalid("snapshot root is not a Tree"));
            };
            let canonical_ascii = !exact_case && tree.len() >= 64 && sorted_folded_ascii(&tree);
            let mut names = BTreeSet::new();
            let mut child_path = prefix.clone();
            if !child_path.is_empty() {
                child_path.push('/');
            }
            let parent_len = child_path.len();
            for entry in tree {
                visited += 1;
                if visited > MAX_ENTRIES {
                    return Err(invalid("snapshot exceeds entry budget"));
                }
                let name = std::str::from_utf8(&entry.name).map_err(io::Error::other)?;
                if name.contains('/')
                    || (!exact_case
                        && !canonical_ascii
                        && !names.insert(crate::path::portable_spelling(name)))
                {
                    return Err(invalid("snapshot has an invalid or case-aliased name"));
                }
                let full = if parent_len == 0 {
                    name
                } else {
                    child_path.truncate(parent_len);
                    child_path.push_str(name);
                    child_path.as_str()
                };
                if let Some(picks) = selection {
                    if picks.contains(full) {
                        seen.insert(full.to_owned());
                    } else if !includes_selection(
                        picks,
                        full,
                        entry.mode == Mode::Directory
                            || (allow_gitlinks && entry.mode == Mode::Gitlink),
                    ) {
                        continue;
                    }
                }
                retained += full.len() + 96;
                if retained > PATH_BUDGET {
                    return Err(invalid("snapshot exceeds path memory budget"));
                }
                let path = full.parse().map_err(io::Error::other)?;
                match entry.mode {
                    Mode::Directory => {
                        directories += 1;
                        pending.push((full.to_owned(), entry.child, depth + 1));
                    }
                    Mode::File => files += 1,
                    Mode::Executable if cfg!(any(unix, windows)) => files += 1,
                    Mode::Symlink if allow_links => (),
                    Mode::Gitlink if allow_gitlinks => (),
                    mode => {
                        let unavailable = match mode {
                            Mode::Executable => "executable permissions",
                            Mode::Symlink => "symbolic links",
                            Mode::Gitlink => "unbound independent Git submodule pins",
                            _ => "this file mode",
                        };
                        return Err(io::Error::new(
                            io::ErrorKind::Unsupported,
                            format!(
                                "snapshot uses an unqualified native file mode at {full}: {unavailable} cannot be materialized on this host"
                            ),
                        ));
                    }
                }
                entries.insert(path, (entry.mode, entry.child));
            }
        }
        if let Some(picks) = selection {
            if let Some(absent) = picks.difference(&seen).find(|path| {
                !(allow_gitlinks
                    && path.match_indices('/').any(|(cut, _)| {
                        entries
                            .get(&path[..cut])
                            .is_some_and(|(mode, _)| *mode == Mode::Gitlink)
                    }))
            }) {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("sparse materialization path not found in snapshot: {absent}"),
                ));
            }
        }
        Ok(Self {
            entries,
            files,
            directories,
            #[cfg(unix)]
            path_weight: retained,
        })
    }
}

// For sorted, distinct, already-folded ASCII spellings the portable
// collision relation is identical to exact byte equality. Mixed case,
// Unicode, invalid or unsorted input keeps the ordinary per-directory set.
fn sorted_folded_ascii(entries: &[crate::format::TreeEntry]) -> bool {
    let mut previous: Option<&[u8]> = None;
    entries.iter().all(|entry| {
        let name = entry.name.as_slice();
        let unique = previous.is_none_or(|old| old < name);
        previous = Some(name);
        unique && name.iter().all(|b| b.is_ascii() && !b.is_ascii_uppercase())
    })
}

fn includes_selection(picks: &BTreeSet<String>, path: &str, directory: bool) -> bool {
    if path
        .match_indices('/')
        .any(|(cut, _)| picks.contains(&path[..cut]))
    {
        return true;
    }
    if !directory {
        return false;
    }
    let prefix = format!("{path}/");
    picks
        .range(prefix.clone()..)
        .next()
        .is_some_and(|choice| choice.starts_with(&prefix))
}

fn sync_dir(dir: &Dir) -> io::Result<()> {
    #[cfg(unix)]
    dir.open(".")?.into_std().sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod exact_export_inventory_tests {
    use super::*;

    #[test]
    fn receiver_checks_reported_spelling_and_entry_types_before_publication() {
        let stage = tempfile::tempdir().unwrap();
        fs::create_dir(stage.path().join("Docs")).unwrap();
        fs::write(stage.path().join("Docs/Guide.txt"), b"checked body").unwrap();
        let original = BTreeMap::from([
            ("Docs".parse().unwrap(), true),
            ("Docs/Guide.txt".parse().unwrap(), false),
        ]);
        verify_exact_export_names(stage.path(), original.clone()).unwrap();
        let misspelled = BTreeMap::from([
            ("docs".parse().unwrap(), true),
            ("docs/Guide.txt".parse().unwrap(), false),
        ]);
        assert!(verify_exact_export_names(stage.path(), misspelled).is_err());
        let wrong_type = BTreeMap::from([
            ("Docs".parse().unwrap(), true),
            ("Docs/Guide.txt".parse().unwrap(), true),
        ]);
        assert!(verify_exact_export_names(stage.path(), wrong_type).is_err());
        fs::write(stage.path().join("extra"), b"unlisted ordinary file").unwrap();
        assert!(verify_exact_export_names(stage.path(), original).is_err());
    }
}

#[cfg(all(test, unix))]
mod directory_sync_tests {
    use super::*;
    use crate::format::{Commit, Identity, TreeEntry};
    use std::{process::Command, time::Instant};

    #[test]
    fn wide_ascii_shortcut_requires_distinct_sorted_folded_names() {
        use crate::format::TreeEntry;
        let make = |name: &[u8]| TreeEntry {
            name: name.to_vec(),
            mode: Mode::File,
            child: ObjectId([7; 32]),
        };
        assert!(sorted_folded_ascii(&[make(b"file-009"), make(b"file-na")]));
        assert!(!sorted_folded_ascii(&[make(b"file"), make(b"file")]));
        assert!(!sorted_folded_ascii(&[make(b"later"), make(b"early")]));
        assert!(!sorted_folded_ascii(&[make(b"Case"), make(b"case")]));
        assert!(!sorted_folded_ascii(&[
            make("café".as_bytes()),
            make("café".as_bytes())
        ]));
        assert!(!sorted_folded_ascii(&[make(b"bad\xff")]));
    }

    #[test]
    fn wide_sibling_aliases_still_refuse_a_single_unrelated_selection() {
        let selected = BTreeSet::from(["good".to_string()]);
        let kind = Mode::File;
        let id = ObjectId([8; 32]);
        for (left, right) in [("ALIAS", "alias"), ("café", "café")] {
            let mut tree: Vec<_> = (0..128)
                .map(|i| TreeEntry {
                    name: format!("child-{i:04}").into_bytes(),
                    mode: kind,
                    child: id,
                })
                .collect();
            tree.push(TreeEntry {
                name: b"good".to_vec(),
                mode: kind,
                child: id,
            });
            for alias in [left, right] {
                tree.push(TreeEntry {
                    name: alias.as_bytes().to_vec(),
                    mode: kind,
                    child: id,
                });
            }
            tree.sort_by(|a, b| a.name.cmp(&b.name));
            let failure = Manifest::collect_from(id, Some(&selected), |_| {
                Ok(MetadataObject::Tree(tree.clone()))
            })
            .err()
            .expect("an omitted sibling still participates in alias safety");
            assert_eq!(failure.kind(), io::ErrorKind::InvalidData);
        }
    }

    fn build(root: &Path, files: usize) -> (Repository, ObjectId) {
        let repo = Repository::initialize(root).unwrap();
        let who = Identity {
            name: b"Fixture".to_vec(),
            email: b"fixture@example.test".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        };
        let data = b"exact durable payload";
        let leaf = repo
            .pool()
            .put_blob(data.as_slice(), data.len() as u64)
            .unwrap();
        let repo_tree = repo
            .pool()
            .put_metadata(&MetadataObject::Tree(
                (0..files)
                    .map(|i| TreeEntry {
                        name: format!("file-{i:04}").into_bytes(),
                        mode: if i == 0 { Mode::Executable } else { Mode::File },
                        child: leaf,
                    })
                    .collect(),
            ))
            .unwrap();
        let root = repo
            .pool()
            .put_metadata(&MetadataObject::Tree(vec![
                TreeEntry {
                    name: b"nested".to_vec(),
                    mode: Mode::Directory,
                    child: repo_tree,
                },
                TreeEntry {
                    name: b"z".to_vec(),
                    mode: Mode::File,
                    child: leaf,
                },
            ]))
            .unwrap();
        let commit = repo
            .pool()
            .put_metadata(&MetadataObject::Commit(Commit {
                git_witness: None,
                root,
                parents: Vec::new(),
                author: who.clone(),
                committer: who,
                message: b"fixture".to_vec(),
            }))
            .unwrap();
        (repo, commit)
    }

    #[test]
    fn interrupted_group_child() {
        let Some(path) = std::env::var_os("RAVEL_MATERIALIZE_TEST_SOURCE") else {
            return;
        };
        let repo = Repository::open(Path::new(&path)).unwrap();
        let root = std::env::var("RAVEL_MATERIALIZE_TEST_REVISION")
            .unwrap()
            .parse()
            .unwrap();
        let into = std::env::var_os("RAVEL_MATERIALIZE_TEST_DESTINATION").unwrap();
        repo.materialize(&Revision::Commit(root), Path::new(&into))
            .unwrap();
    }

    #[test]
    fn scoped_inputs_keep_exact_modes_and_ignore_omitted_siblings() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        fs::create_dir(&source).unwrap();
        let (repo, first) = build(&source, 3);
        let path = "nested/file-0001".parse().unwrap();
        let original = repo
            .scoped_inputs(first, std::slice::from_ref(&path))
            .unwrap();
        let mut commit = repo
            .inspect_revision(&Revision::Commit(first))
            .unwrap()
            .commit;
        let MetadataObject::Tree(mut root) =
            repo.pool().get_metadata(commit.root, Kind::Tree).unwrap()
        else {
            panic!("fixture root is not a Tree");
        };
        let note = root.iter_mut().find(|entry| entry.name == b"z").unwrap();
        note.child = repo
            .pool()
            .put_blob(&b"changed only an omitted file"[..], 28)
            .unwrap();
        commit.root = repo
            .pool()
            .put_metadata(&MetadataObject::Tree(root.clone()))
            .unwrap();
        let outside_only = repo
            .pool()
            .put_metadata(&MetadataObject::Commit(commit.clone()))
            .unwrap();
        let reusable = repo
            .scoped_inputs(outside_only, std::slice::from_ref(&path))
            .unwrap();
        assert_eq!(original.identity, reusable.identity);

        let nested = root
            .iter_mut()
            .find(|entry| entry.name == b"nested")
            .unwrap();
        let MetadataObject::Tree(mut files) =
            repo.pool().get_metadata(nested.child, Kind::Tree).unwrap()
        else {
            panic!("fixture nested entry is not a Tree");
        };
        files
            .iter_mut()
            .find(|entry| entry.name == b"file-0001")
            .unwrap()
            .mode = Mode::Executable;
        nested.child = repo
            .pool()
            .put_metadata(&MetadataObject::Tree(files))
            .unwrap();
        commit.root = repo
            .pool()
            .put_metadata(&MetadataObject::Tree(root))
            .unwrap();
        let changed_mode = repo
            .pool()
            .put_metadata(&MetadataObject::Commit(commit))
            .unwrap();
        assert_ne!(
            repo.scoped_inputs(changed_mode, &[path]).unwrap().identity,
            original.identity
        );

        let into = temp.path().join("scoped");
        repo.materialize_scoped_inputs(reusable, &into).unwrap();
        assert_eq!(
            fs::read(into.join("nested/file-0001")).unwrap(),
            b"exact durable payload"
        );
        assert!(!into.join("nested/file-0000").exists());
        assert!(!into.join("z").exists());
        assert!(!into.join(MARKER).exists());
    }

    #[test]
    fn process_cut_before_group_barrier_never_looks_complete() {
        use std::os::unix::fs::PermissionsExt;
        let fixture = tempfile::tempdir().unwrap();
        let source = fixture.path().join("source");
        fs::create_dir(&source).unwrap();
        let (repo, commit) = build(&source, 3);
        let partial = fixture.path().join("partial");
        let child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "materialize::directory_sync_tests::interrupted_group_child",
            ])
            .env("RAVEL_MATERIALIZE_TEST_SOURCE", &source)
            .env("RAVEL_MATERIALIZE_TEST_REVISION", commit.to_string())
            .env("RAVEL_MATERIALIZE_TEST_DESTINATION", &partial)
            .env("RAVEL_MATERIALIZE_TEST_CUT", "1")
            .status()
            .unwrap();
        assert_eq!(child.code(), Some(91));
        assert!(partial.join(MARKER).is_file());
        assert!(partial.join("nested/file-0000").is_file());
        assert!(!partial.join("z").exists());
        assert!(
            repo.materialize(&Revision::Commit(commit), &partial)
                .is_err()
        );
        assert!(partial.join(MARKER).is_file());
        let clean = fixture.path().join("clean");
        assert_eq!(
            repo.materialize(&Revision::Commit(commit), &clean)
                .unwrap()
                .files,
            4
        );
        assert!(!clean.join(MARKER).exists());
        let expected = b"exact durable payload";
        assert_eq!(fs::read(clean.join("nested/file-0002")).unwrap(), expected);
        assert_eq!(fs::read(clean.join("z")).unwrap(), expected);
        assert_ne!(
            fs::metadata(clean.join("nested/file-0000"))
                .unwrap()
                .permissions()
                .mode()
                & 0o111,
            0
        );
    }

    #[test]
    #[ignore = "physical materialization timing; set RAVEL_MATERIALIZE_BENCH_DIR"]
    fn directory_sync_comparison() {
        let parent = std::env::var_os("RAVEL_MATERIALIZE_BENCH_DIR").expect("explicit filesystem");
        let fixture = tempfile::tempdir_in(parent).unwrap();
        let source = fixture.path().join("source");
        fs::create_dir(&source).unwrap();
        let spread = std::env::var_os("RAVEL_MATERIALIZE_BENCH_SPREAD").is_some();
        let (repo, mut commit) = build(&source, if spread { 1 } else { 512 });
        if spread {
            let mut c = repo
                .inspect_revision(&Revision::Commit(commit))
                .unwrap()
                .commit;
            let MetadataObject::Tree(entries) =
                repo.pool().get_metadata(c.root, Kind::Tree).unwrap()
            else {
                panic!("fixture root is not a tree")
            };
            let nested = entries
                .iter()
                .find(|row| row.name == b"nested")
                .unwrap()
                .child;
            let mut fanout: Vec<_> = (0..512)
                .map(|i| TreeEntry {
                    name: format!("dir-{i:04}").into_bytes(),
                    mode: Mode::Directory,
                    child: nested,
                })
                .collect();
            fanout.push(entries.into_iter().find(|row| row.name == b"z").unwrap());
            c.root = repo
                .pool()
                .put_metadata(&MetadataObject::Tree(fanout))
                .unwrap();
            commit = repo
                .pool()
                .put_metadata(&MetadataObject::Commit(c))
                .unwrap();
        }
        let revision = Revision::Commit(commit);
        println!("round,grouped,files,micros");
        for round in 0..3 {
            for grouped in if round % 2 == 0 {
                [false, true]
            } else {
                [true, false]
            } {
                let into = fixture.path().join(format!("out-{round}-{grouped}"));
                let start = Instant::now();
                let receipt = repo
                    .materialize_with_directory_sync(&revision, &into, grouped)
                    .unwrap();
                let duration = start.elapsed().as_micros();
                assert_eq!(receipt.files, 513);
                assert!(!into.join(MARKER).exists());
                for i in 0..512 {
                    let name = if spread {
                        format!("dir-{i:04}/file-0000")
                    } else {
                        format!("nested/file-{i:04}")
                    };
                    assert_eq!(fs::read(into.join(name)).unwrap(), b"exact durable payload");
                }
                println!("{round},{grouped},{},{duration}", receipt.files);
                fs::remove_dir_all(into).unwrap();
            }
        }
    }

    #[test]
    fn preverified_copy_rechecks_payload_and_never_exposes_changed_bytes() {
        let fixture = tempfile::tempdir().unwrap();
        let source = fixture.path().join("source");
        fs::create_dir(&source).unwrap();
        let (repo, commit) = build(&source, 1);
        let tree = repo
            .inspect_revision(&Revision::Commit(commit))
            .unwrap()
            .commit
            .root;
        let token = repo.verify_export_pin(commit, tree).unwrap();
        let blob = crate::object::blob_id(b"exact durable payload").to_string();
        let record = source
            .join(".ravel/pool/objects")
            .join(&blob[..2])
            .join(&blob[2..]);
        let mut bad = fs::read(&record).unwrap();
        *bad.last_mut().unwrap() ^= 1;
        fs::write(record, bad).unwrap();
        let output = fixture.path().join("output");
        assert!(repo.materialize_verified(&token, &output).is_err());
        assert!(output.join(MARKER).exists());
        assert!(!output.join("nested/file-0000").exists());
        assert!(!output.join("z").exists());
        let standalone = fixture.path().join("standalone");
        assert!(
            repo.materialize(&Revision::Commit(commit), &standalone)
                .is_err()
        );
        assert!(!standalone.exists());
    }

    #[test]
    #[ignore = "physical Project export timing; set RAVEL_MATERIALIZE_BENCH_DIR"]
    fn compare_preverified_project_copy() {
        let parent = std::env::var_os("RAVEL_MATERIALIZE_BENCH_DIR").expect("explicit filesystem");
        let fixture = tempfile::tempdir_in(parent).unwrap();
        let src = fixture.path().join("repo");
        fs::create_dir(&src).unwrap();
        let repo = Repository::initialize(&src).unwrap();
        let mut entries = Vec::new();
        for n in 0u8..16 {
            let mut data = vec![0x49; 2 << 20];
            data[0] = n;
            let child = repo
                .pool()
                .put_blob(data.as_slice(), data.len() as u64)
                .unwrap();
            entries.push(TreeEntry {
                name: format!("part-{n:02}").into_bytes(),
                mode: Mode::File,
                child,
            });
        }
        let tree = repo
            .pool()
            .put_metadata(&MetadataObject::Tree(entries))
            .unwrap();
        let who = Identity {
            name: b"Fixture".to_vec(),
            email: b"fixture@example.test".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        };
        let commit = repo
            .pool()
            .put_metadata(&MetadataObject::Commit(Commit {
                git_witness: None,
                root: tree,
                parents: Vec::new(),
                author: who.clone(),
                committer: who,
                message: b"payloads".to_vec(),
            }))
            .unwrap();
        println!("round,preflight_token,files,bytes,micros");
        for round in 0..3 {
            for use_token in if round % 2 == 0 {
                [false, true]
            } else {
                [true, false]
            } {
                let dest = fixture.path().join(format!("out-{round}-{use_token}"));
                let start = Instant::now();
                let token = repo.verify_export_pin(commit, tree).unwrap();
                let report = if use_token {
                    repo.materialize_verified(&token, &dest)
                } else {
                    repo.materialize(&Revision::Commit(commit), &dest)
                }
                .unwrap();
                let elapsed = start.elapsed().as_micros();
                assert_eq!(report.files, 16);
                for n in 0u8..16 {
                    let output = fs::read(dest.join(format!("part-{n:02}"))).unwrap();
                    assert_eq!(output.len(), 2 << 20);
                    assert_eq!(output[0], n);
                    assert!(output[1..].iter().all(|x| *x == 0x49));
                }
                println!("{round},{use_token},16,33554432,{elapsed}");
                fs::remove_dir_all(dest).unwrap();
            }
        }
    }
}
