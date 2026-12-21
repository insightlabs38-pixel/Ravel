//! A local filesystem remote. Filesystem permissions are its trust boundary.
//! Transfers copy verified native objects directly; refs move only by CAS.
use crate::{
    bundle::{self, BundleReceipt},
    format::Kind,
    local_project_remote::LocalProjectStore,
    materialize::Materialized,
    object::ObjectId,
    path::RepoPath,
    project::Project,
    project_exchange::ProjectExchangeReceipt,
    refs::BranchName,
    repository::Repository,
    selector::Revision,
    snapshots::SnapshotSelector,
};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

pub use crate::local_project_remote::LocalProjectRef;

const READY: &[u8] = b"RAVEL-LOCAL-REMOTE 1\n";

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteRelation {
    MissingRemoteBranch,
    Equal,
    Ahead,
    Behind,
    Diverged,
    Unrelated,
}

#[derive(Debug, Serialize)]
pub struct RemoteHistoryComparison {
    pub branch: String,
    pub local: String,
    pub remote: Option<String>,
    pub relation: RemoteRelation,
    pub local_only: Option<usize>,
    pub remote_only: Option<usize>,
    pub merge_bases: Vec<String>,
    pub scope: &'static str,
}

#[derive(Clone, Copy)]
pub struct PackedCloneOptions {
    pub byte_budget: Option<u64>,
    pub checkout: bool,
    pub reuse_blob_pack: bool,
}

/// Admission and representation of one selected filesystem Project component.
#[derive(Clone, Copy, Debug, Default)]
pub struct ComponentCloneOptions {
    pub byte_budget: Option<u64>,
    pub packed: bool,
}

impl Default for PackedCloneOptions {
    fn default() -> Self {
        Self {
            byte_budget: None,
            checkout: true,
            reuse_blob_pack: false,
        }
    }
}

pub enum LocalCloneOutcome {
    Loose(BundleReceipt),
    Packed(Box<bundle::PackedRestoreReceipt>),
}

type CloneInventory = BTreeMap<ObjectId, Kind>;

#[derive(Clone, Copy)]
struct LooseCloneAdmission {
    byte_budget: Option<u64>,
    checkout: bool,
}

pub struct LocalRemote {
    root: PathBuf,
    store: Repository,
}
impl LocalRemote {
    pub fn initialize(path: &Path) -> io::Result<Self> {
        fs::create_dir(path)?;
        let root = fs::canonicalize(path)?;
        let data = root.join("data");
        fs::create_dir(&data)?;
        let store = Repository::initialize(&data)?;
        crate::io::publish_new(&root.join("REMOTE"), READY)?;
        #[cfg(unix)]
        fs::File::open(&root)?.sync_all()?;
        Ok(Self { root, store })
    }
    /// Initialize a new packed remote from an exact local Commit, without
    /// publishing a worktree, copying live SQLite state, or sharing the pool.
    pub fn initialize_seeded(
        path: &Path,
        source: &Repository,
        tip: ObjectId,
        byte_budget: Option<u64>,
    ) -> io::Result<bundle::PackedRestoreReceipt> {
        if !cfg!(any(target_os = "linux", target_os = "macos", windows)) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "seeded packed remotes require atomic new-directory publication",
            ));
        }
        let parent = fs::canonicalize(clone_parent(path))?;
        if parent.starts_with(source.pool().root())
            || parent.starts_with(source.info().root.join(".ravel"))
        {
            return Err(invalid(
                "a seeded remote must be separate from source metadata",
            ));
        }
        bundle::restore_new(
            path,
            |stage| {
                let data = stage.join("data");
                fs::create_dir(&data)?;
                let mut seeded = None;
                let repo = Repository::initialize_bundle_restore(&data, None, |target| {
                    seeded = Some(bundle::copy_and_publish_private_packed_clone_with_budget(
                        source,
                        target,
                        tip,
                        byte_budget,
                    )?);
                    Ok(())
                })?;
                drop(repo);
                crate::io::publish_new(&stage.join("REMOTE"), READY)?;
                seeded.ok_or_else(|| invalid("a seeded remote lost its exact transfer receipt"))
            },
            || bundle::restore_cut("packed-remote-before-visible"),
        )
    }

    pub fn open(path: &Path) -> io::Result<Self> {
        let root = fs::canonicalize(path)?;
        let marker = root.join("REMOTE");
        if !fs::symlink_metadata(&marker)?.is_file()
            || crate::io::read_bounded(fs::File::open(marker)?, READY.len() as u64)? != READY
        {
            return Err(invalid("not a Ravel filesystem remote"));
        }
        let data = root.join("data");
        if !fs::symlink_metadata(&data)?.is_dir() {
            return Err(invalid(
                "remote native storage is not an ordinary directory",
            ));
        }
        Ok(Self {
            root,
            store: Repository::open(&data)?,
        })
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    /// Observe just the named ref without verifying or transferring its objects.
    pub fn head(&self, branch: &BranchName) -> io::Result<Option<ObjectId>> {
        self.store.read_branch(branch)
    }
    pub fn branches(&self) -> io::Result<Vec<(BranchName, ObjectId)>> {
        self.store.branches()
    }
    /// Compare bounded exact Commit histories without fetching objects or
    /// reading Tree and Blob payloads. No ref is created or updated.
    pub fn compare_history(
        &self,
        source: &Repository,
        revision: &Revision,
        branch: &BranchName,
    ) -> io::Result<RemoteHistoryComparison> {
        let local = source.inspect_revision(revision)?.id;
        let remote = self.store.read_branch(branch)?;
        let Some(head) = remote else {
            return Ok(RemoteHistoryComparison {
                branch: branch.as_str().to_owned(),
                local: local.to_string(),
                remote: None,
                relation: RemoteRelation::MissingRemoteBranch,
                local_only: None,
                remote_only: None,
                merge_bases: Vec::new(),
                scope: "captured_endpoints",
            });
        };
        let graph = crate::graph::compare_independent_histories(source, local, &self.store, head)?;
        let relation = match (graph.left_only, graph.right_only, graph.bases.is_empty()) {
            (0, 0, _) => RemoteRelation::Equal,
            (_, 0, _) => RemoteRelation::Ahead,
            (0, _, _) => RemoteRelation::Behind,
            (_, _, true) => RemoteRelation::Unrelated,
            _ => RemoteRelation::Diverged,
        };
        Ok(RemoteHistoryComparison {
            branch: branch.as_str().to_owned(),
            local: local.to_string(),
            remote: Some(head.to_string()),
            relation,
            local_only: Some(graph.left_only),
            remote_only: Some(graph.right_only),
            merge_bases: graph.bases.into_iter().map(|id| id.to_string()).collect(),
            scope: "verified_commit_ancestry",
        })
    }

    pub fn push(
        &self,
        source: &Repository,
        revision: &Revision,
        branch: &BranchName,
        expected: Option<ObjectId>,
    ) -> io::Result<BundleReceipt> {
        self.push_with_budget(source, revision, branch, expected, None)
    }

    pub fn push_with_budget(
        &self,
        source: &Repository,
        revision: &Revision,
        branch: &BranchName,
        expected: Option<ObjectId>,
        budget: Option<u64>,
    ) -> io::Result<BundleReceipt> {
        self.push_with(source, revision, branch, expected, budget, || {})
    }

    fn push_with(
        &self,
        source: &Repository,
        revision: &Revision,
        branch: &BranchName,
        expected: Option<ObjectId>,
        budget: Option<u64>,
        before_publish: impl FnOnce(),
    ) -> io::Result<BundleReceipt> {
        if source.info().root == self.store.info().root {
            return Err(invalid("remote store cannot publish to itself"));
        }
        if self.store.read_branch(branch)? != expected {
            return Err(stale("remote ref does not match expected value"));
        }
        let head = source.inspect_revision(revision)?.id;
        if expected == Some(head) {
            self.store.verify_commit_closure(head)?;
            return Ok(BundleReceipt {
                commit: head.to_string(),
                source_repository: source.info().id,
                base: Some(head.to_string()),
                objects: 0,
                payload_bytes: 0,
            });
        }
        let receipt =
            bundle::copy_local_objects_budgeted(source, &self.store, head, expected, budget)?;
        before_publish();
        bundle::publish(&self.store, branch, expected, head)?;
        Ok(receipt)
    }
    pub fn fetch(
        &self,
        branch: &BranchName,
        destination: &Repository,
        into: &BranchName,
        base: Option<ObjectId>,
    ) -> io::Result<BundleReceipt> {
        self.fetch_at(branch, destination, into, base, None)
    }

    pub fn fetch_at(
        &self,
        branch: &BranchName,
        destination: &Repository,
        into: &BranchName,
        base: Option<ObjectId>,
        expected: Option<ObjectId>,
    ) -> io::Result<BundleReceipt> {
        self.fetch_at_with_budget(branch, destination, into, base, expected, None)
    }

    pub fn fetch_at_with_budget(
        &self,
        branch: &BranchName,
        destination: &Repository,
        into: &BranchName,
        base: Option<ObjectId>,
        expected: Option<ObjectId>,
        budget: Option<u64>,
    ) -> io::Result<BundleReceipt> {
        if destination.info().root == self.store.info().root {
            return Err(invalid("remote store cannot fetch to itself"));
        }
        let remote = self.tip(branch)?;
        require_remote_commit(remote, expected)?;
        if destination.current_branch()? == *into || destination.read_branch(into)?.is_some() {
            return Err(invalid("fetch requires a new inactive branch"));
        }
        let receipt =
            bundle::copy_local_objects_budgeted(&self.store, destination, remote, base, budget)?;
        bundle::publish_tracking(destination, into, remote)?;
        Ok(receipt)
    }
    /// Export only exact selected paths; never creates a partial native repository.
    pub fn export_paths(
        &self,
        branch: &BranchName,
        paths: &[RepoPath],
        into: &Path,
    ) -> io::Result<Materialized> {
        self.export_paths_at(branch, paths, None, into)
    }

    /// Read paths only from the optional exact Commit observed on the named ref.
    pub fn export_paths_at(
        &self,
        branch: &BranchName,
        paths: &[RepoPath],
        expected: Option<ObjectId>,
        into: &Path,
    ) -> io::Result<Materialized> {
        self.export_paths_with(branch, paths, expected, into, || {})
    }

    fn export_paths_with(
        &self,
        branch: &BranchName,
        paths: &[RepoPath],
        expected: Option<ObjectId>,
        into: &Path,
        before_publish: impl FnOnce(),
    ) -> io::Result<Materialized> {
        let tip = self.tip(branch)?;
        require_remote_commit(tip, expected)?;
        bundle::restore_new(
            into,
            |private| self.store.materialize_private_paths(tip, paths, private),
            before_publish,
        )
    }

    pub fn clone_to(&self, branch: &BranchName, into: &Path) -> io::Result<BundleReceipt> {
        self.clone_to_at(branch, None, into)
    }

    /// Clone the exact Commit observed on the ref, refusing a stale expectation.
    pub fn clone_to_at(
        &self,
        branch: &BranchName,
        expected: Option<ObjectId>,
        into: &Path,
    ) -> io::Result<BundleReceipt> {
        self.clone_to_at_with_budget(branch, expected, into, None)
    }

    pub fn clone_to_at_with_budget(
        &self,
        branch: &BranchName,
        expected: Option<ObjectId>,
        into: &Path,
        budget: Option<u64>,
    ) -> io::Result<BundleReceipt> {
        self.clone_with(branch, expected, into, budget, || {}, || {})
    }

    /// Receive exact history without requiring materializable working paths.
    pub fn clone_history_at_with_budget(
        &self,
        branch: &BranchName,
        expected: Option<ObjectId>,
        into: &Path,
        budget: Option<u64>,
    ) -> io::Result<BundleReceipt> {
        require_clone_profile(false)?;
        let tip = self.tip(branch)?;
        require_remote_commit(tip, expected)?;
        self.clone_loose_at_tip(
            tip,
            into,
            LooseCloneAdmission {
                byte_budget: budget,
                checkout: false,
            },
            None,
            || {},
            || {},
        )
    }

    /// Choose packed only if an exact cover of complete source packs materially beats the
    /// raw logical Blob bodies and no selected Blob prefers a loose record.
    /// Either receiver publishes the same independently verified closure.
    pub fn clone_adaptively(
        &self,
        branch: &BranchName,
        expected: Option<ObjectId>,
        into: &Path,
        budget: Option<u64>,
    ) -> io::Result<LocalCloneOutcome> {
        self.clone_adaptively_with_checkout(branch, expected, into, budget, true)
    }

    /// Preserve automatic placement even for history-only clones.
    pub fn clone_adaptively_with_checkout(
        &self,
        branch: &BranchName,
        expected: Option<ObjectId>,
        into: &Path,
        budget: Option<u64>,
        checkout: bool,
    ) -> io::Result<LocalCloneOutcome> {
        require_clone_profile(checkout)?;
        let tip = self.tip(branch)?;
        let admission = LooseCloneAdmission {
            byte_budget: budget,
            checkout,
        };
        require_remote_commit(tip, expected)?;
        match fs::symlink_metadata(into) {
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "clone destination already exists",
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
        let pool = self.store.pool();
        let catalog = pool.root().join("packs/state.sqlite");
        if !cfg!(any(target_os = "linux", target_os = "macos", windows))
            || !fs::symlink_metadata(catalog).is_ok_and(|meta| meta.is_file())
        {
            return self
                .clone_loose_at_tip(tip, into, admission, None, || {}, || {})
                .map(LocalCloneOutcome::Loose);
        }
        let records = bundle::closure_for_full_emission(&self.store, &[tip])?;
        let blobs = || {
            records
                .iter()
                .filter(|(_, kind)| **kind == Kind::Blob)
                .map(|(&id, _)| id)
        };
        if let Some(pack) =
            crate::pack_catalog::adaptive_clone_packs(pool.root(), blobs(), blobs().count())?
        {
            let mut prefers_loose = false;
            for id in blobs() {
                if pool.contains_loose_record(id)? {
                    prefers_loose = true;
                    break;
                }
            }
            if !prefers_loose {
                let options = PackedCloneOptions {
                    byte_budget: budget,
                    checkout,
                    ..PackedCloneOptions::default()
                };
                let receipt =
                    self.clone_packed_at_tip(tip, into, options, Some((records, pack)))?;
                return Ok(LocalCloneOutcome::Packed(Box::new(receipt)));
            }
        }
        self.clone_loose_at_tip(tip, into, admission, Some(&records), || {}, || {})
            .map(LocalCloneOutcome::Loose)
    }

    /// Construct an independent packed working clone; no source pool or ref
    /// is modified. The fresh repository carries the packed reader fence.
    pub fn clone_to_packed(
        &self,
        branch: &BranchName,
        into: &Path,
    ) -> io::Result<bundle::PackedRestoreReceipt> {
        self.clone_to_packed_at(branch, None, into)
    }

    /// Publish a packed clone only for the optional exact Commit expectation.
    pub fn clone_to_packed_at(
        &self,
        branch: &BranchName,
        expected: Option<ObjectId>,
        into: &Path,
    ) -> io::Result<bundle::PackedRestoreReceipt> {
        self.clone_to_packed_at_with_options(branch, expected, into, PackedCloneOptions::default())
    }

    /// Explicit decoded budget for a local streaming packed clone. Defaults
    /// to the ordinary 2 GiB transfer limit when no budget is supplied.
    pub fn clone_to_packed_at_with_options(
        &self,
        branch: &BranchName,
        expected: Option<ObjectId>,
        into: &Path,
        options: PackedCloneOptions,
    ) -> io::Result<bundle::PackedRestoreReceipt> {
        if !cfg!(any(target_os = "linux", target_os = "macos", windows)) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "packed clone requires atomic new-directory publication",
            ));
        }
        let tip = self.tip(branch)?;
        require_remote_commit(tip, expected)?;
        self.clone_packed_at_tip(tip, into, options, None)
    }

    fn clone_packed_at_tip(
        &self,
        tip: ObjectId,
        into: &Path,
        options: PackedCloneOptions,
        reuse: Option<(CloneInventory, crate::pack_catalog::ExactClonePacks)>,
    ) -> io::Result<bundle::PackedRestoreReceipt> {
        match fs::symlink_metadata(into) {
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "packed clone destination already exists",
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let build = |target: &Path| {
            let mut receipt = None;
            let repo = Repository::initialize_bundle_restore(target, None, |repo| {
                let result = if let Some((records, pack)) = reuse {
                    bundle::copy_and_publish_private_packed_inventory_with_pack(
                        self.store.pool(),
                        self.store.info().id,
                        repo,
                        tip,
                        &records,
                        options.byte_budget,
                        Some(pack),
                    )?
                } else if options.reuse_blob_pack {
                    bundle::copy_and_publish_private_packed_clone_with_policy(
                        &self.store,
                        repo,
                        tip,
                        options.byte_budget,
                        true,
                    )?
                } else if options.byte_budget.is_some() {
                    bundle::copy_and_publish_private_packed_clone_with_budget(
                        &self.store,
                        repo,
                        tip,
                        options.byte_budget,
                    )?
                } else {
                    bundle::copy_and_publish_private_packed_clone(&self.store, repo, tip)?
                };
                bundle::restore_cut("packed-clone-before-ready");
                receipt = Some(result);
                Ok(())
            })?;
            let result =
                receipt.ok_or_else(|| invalid("packed clone lost its transfer receipt"))?;
            Ok::<_, io::Error>((repo, result))
        };
        if !options.checkout {
            return bundle::restore_new(
                into,
                |target| {
                    let (repo, receipt) = build(target)?;
                    drop(repo);
                    Ok(receipt)
                },
                || bundle::restore_cut("packed-clone-before-visible"),
            );
        }
        let scratch = clone_stage(into)?;
        let native = scratch.path().join("native");
        fs::create_dir(&native)?;
        let (repo, receipt) = build(&native)?;
        publish_complete_clone(repo, tip, &scratch, into, true, || {
            bundle::restore_cut("packed-clone-before-visible");
        })?;
        Ok(receipt)
    }

    fn clone_with(
        &self,
        branch: &BranchName,
        expected: Option<ObjectId>,
        into: &Path,
        budget: Option<u64>,
        before_ref: impl FnOnce(),
        before_visible: impl FnOnce(),
    ) -> io::Result<BundleReceipt> {
        let tip = self.tip(branch)?;
        require_remote_commit(tip, expected)?;
        self.clone_loose_at_tip(
            tip,
            into,
            LooseCloneAdmission {
                byte_budget: budget,
                checkout: true,
            },
            None,
            before_ref,
            before_visible,
        )
    }

    fn clone_loose_at_tip(
        &self,
        tip: ObjectId,
        into: &Path,
        admission: LooseCloneAdmission,
        inventory: Option<&CloneInventory>,
        before_ref: impl FnOnce(),
        before_visible: impl FnOnce(),
    ) -> io::Result<BundleReceipt> {
        let scratch = clone_stage(into)?;
        let native = scratch.path().join("native");
        fs::create_dir(&native)?;
        let mut receipt = None;
        let repo = Repository::initialize_restored(&native, uuid::Uuid::new_v4(), |repo| {
            receipt = Some(if let Some(inventory) = inventory {
                bundle::copy_provisional_clone_inventory(
                    &self.store,
                    repo,
                    tip,
                    inventory,
                    admission.byte_budget,
                )?
            } else {
                bundle::copy_provisional_clone_objects_budgeted(
                    &self.store,
                    repo,
                    tip,
                    admission.byte_budget,
                )?
            });
            before_ref();
            bundle::publish(repo, &"main".parse().map_err(io::Error::other)?, None, tip)
        })?;
        publish_complete_clone(
            repo,
            tip,
            &scratch,
            into,
            admission.checkout,
            before_visible,
        )?;
        receipt.ok_or_else(|| invalid("clone completed without a transfer receipt"))
    }
    #[cfg(any(unix, windows))]
    pub fn pull_fast_forward(
        &self,
        branch: &BranchName,
        destination: &Repository,
    ) -> io::Result<ObjectId> {
        self.pull_fast_forward_at(branch, destination, None)
    }

    #[cfg(any(unix, windows))]
    pub fn pull_fast_forward_at(
        &self,
        branch: &BranchName,
        destination: &Repository,
        expected: Option<ObjectId>,
    ) -> io::Result<ObjectId> {
        self.pull_fast_forward_at_with_budget(branch, destination, expected, None)
    }

    #[cfg(any(unix, windows))]
    pub fn pull_fast_forward_at_with_budget(
        &self,
        branch: &BranchName,
        destination: &Repository,
        expected: Option<ObjectId>,
        budget: Option<u64>,
    ) -> io::Result<ObjectId> {
        let tip = self.tip(branch)?;
        require_remote_commit(tip, expected)?;
        let active = destination.current_branch()?;
        let base = destination.read_branch(&active)?;
        if base == Some(tip) {
            return Ok(tip);
        }
        bundle::copy_local_objects_budgeted(&self.store, destination, tip, base, budget)?;
        // Use the original base as the CAS bound, rather than recomputing a
        // fresh merge that might absorb a competing local change.
        let operation = destination.record_advance_intent(&active, base, tip)?;
        destination.apply_pending_switch(operation)?;
        Ok(tip)
    }
    pub fn push_project(
        &self,
        project: &Project,
        from: &SnapshotSelector,
        branch: &BranchName,
        expected: Option<ObjectId>,
    ) -> io::Result<ProjectExchangeReceipt> {
        LocalProjectStore::open(&self.root).push(project, from, branch, expected)
    }

    pub fn push_project_with_budget(
        &self,
        project: &Project,
        from: &SnapshotSelector,
        branch: &BranchName,
        expected: Option<ObjectId>,
        byte_budget: Option<u64>,
    ) -> io::Result<ProjectExchangeReceipt> {
        LocalProjectStore::open(&self.root).push_with_byte_budget(
            project,
            from,
            branch,
            expected,
            byte_budget,
        )
    }

    /// Restore one exact published component as a standalone native repository.
    pub fn clone_project_component(
        &self,
        project: uuid::Uuid,
        branch: &BranchName,
        name: &str,
        into: &Path,
    ) -> io::Result<crate::project_exchange::ComponentProjection> {
        self.clone_project_component_at(project, branch, name, None, into)
    }

    /// Clone only if the observed ref matches the optional exact Snapshot.
    pub fn clone_project_component_at(
        &self,
        project: uuid::Uuid,
        branch: &BranchName,
        name: &str,
        expected: Option<ObjectId>,
        into: &Path,
    ) -> io::Result<crate::project_exchange::ComponentProjection> {
        self.clone_project_component_with_options(
            project,
            branch,
            name,
            expected,
            into,
            ComponentCloneOptions::default(),
        )
    }

    pub fn clone_project_component_with_options(
        &self,
        project: uuid::Uuid,
        branch: &BranchName,
        name: &str,
        expected: Option<ObjectId>,
        into: &Path,
        options: ComponentCloneOptions,
    ) -> io::Result<crate::project_exchange::ComponentProjection> {
        LocalProjectStore::open(&self.root)
            .clone_component(project, branch, name, expected, into, options)
    }

    /// Export only the selected working files of one exact published component.
    pub fn export_project_paths(
        &self,
        project: uuid::Uuid,
        branch: &BranchName,
        name: &str,
        paths: &[crate::path::RepoPath],
        into: &Path,
    ) -> io::Result<crate::project_exchange::ComponentPathExport> {
        self.export_project_paths_at(project, branch, name, paths, None, into)
    }

    /// Export only if the observed ref matches the optional exact Snapshot.
    pub fn export_project_paths_at(
        &self,
        project: uuid::Uuid,
        branch: &BranchName,
        name: &str,
        paths: &[crate::path::RepoPath],
        expected: Option<ObjectId>,
        into: &Path,
    ) -> io::Result<crate::project_exchange::ComponentPathExport> {
        LocalProjectStore::open(&self.root)
            .export_component_paths(project, branch, name, paths, expected, into)
    }

    /// Export selected verified working files, not a writable Project or clone.
    pub fn export_project_workspace(
        &self,
        project: uuid::Uuid,
        branch: &BranchName,
        request: &crate::project_exchange::RemoteWorkspaceSelection<'_>,
        into: &Path,
    ) -> io::Result<crate::project_exchange::RemoteWorkspaceExport> {
        LocalProjectStore::open(&self.root).export_workspace(
            project,
            branch,
            crate::project_exchange::BankWorkspaceScope::Components(request),
            request.expect_snapshot,
            into,
        )
    }

    /// Export exact composed paths into a new plain directory.
    pub fn export_project_workspace_paths(
        &self,
        project: uuid::Uuid,
        branch: &BranchName,
        paths: &[crate::path::RepoPath],
        expected: Option<ObjectId>,
        into: &Path,
    ) -> io::Result<crate::project_exchange::RemoteWorkspaceExport> {
        LocalProjectStore::open(&self.root).export_workspace(
            project,
            branch,
            crate::project_exchange::BankWorkspaceScope::Paths(paths),
            expected,
            into,
        )
    }

    /// Export a bounded pre-read file manifest of exact mounted paths.
    pub fn export_project_workspace_manifest(
        &self,
        project: uuid::Uuid,
        branch: &BranchName,
        paths: &[crate::path::RepoPath],
        expected: Option<ObjectId>,
        into: &Path,
    ) -> io::Result<crate::project_exchange::RemoteWorkspaceExport> {
        LocalProjectStore::open(&self.root).export_workspace(
            project,
            branch,
            crate::project_exchange::BankWorkspaceScope::PathManifest(paths),
            expected,
            into,
        )
    }

    pub fn clone_project(
        &self,
        project: uuid::Uuid,
        branch: &BranchName,
        into: &Path,
        reference: &BranchName,
    ) -> io::Result<ProjectExchangeReceipt> {
        self.clone_project_at(project, branch, into, reference, None)
    }

    /// Restore only the optionally pinned exact Snapshot observed on the remote ref.
    pub fn clone_project_at(
        &self,
        project: uuid::Uuid,
        branch: &BranchName,
        into: &Path,
        reference: &BranchName,
        expected: Option<ObjectId>,
    ) -> io::Result<ProjectExchangeReceipt> {
        LocalProjectStore::open(&self.root).clone_to(project, branch, reference, expected, into)
    }

    pub fn clone_project_with_budget(
        &self,
        project: uuid::Uuid,
        branch: &BranchName,
        into: &Path,
        reference: &BranchName,
        expected: Option<ObjectId>,
        byte_budget: Option<u64>,
    ) -> io::Result<ProjectExchangeReceipt> {
        LocalProjectStore::open(&self.root).clone_to_with_byte_budget(
            project,
            branch,
            reference,
            expected,
            into,
            byte_budget,
        )
    }

    /// Verify and describe the pinned metadata without opening the object pool.
    pub fn describe_project(
        &self,
        project: uuid::Uuid,
        branch: &BranchName,
    ) -> io::Result<crate::project_exchange::RemoteProjectInventory> {
        LocalProjectStore::open(&self.root).inspect(project, branch)
    }

    /// Receive exact published Project history into a separate tracking name.
    pub fn fetch_project(
        &self,
        project: &crate::project::Project,
        branch: &BranchName,
        tracking: &BranchName,
        expected_remote: ObjectId,
        expected_local: Option<ObjectId>,
    ) -> io::Result<crate::project_exchange::ProjectFetchReceipt> {
        self.fetch_project_with_budget(
            project,
            branch,
            tracking,
            expected_remote,
            expected_local,
            None,
        )
    }

    pub fn fetch_project_with_budget(
        &self,
        project: &crate::project::Project,
        branch: &BranchName,
        tracking: &BranchName,
        expected_remote: ObjectId,
        expected_local: Option<ObjectId>,
        byte_budget: Option<u64>,
    ) -> io::Result<crate::project_exchange::ProjectFetchReceipt> {
        crate::local_project_remote::LocalProjectStore::open(&self.root).fetch(
            project,
            self.store.info().id,
            branch,
            tracking,
            (expected_remote, expected_local),
            byte_budget,
        )
    }

    pub fn project_refs(&self, project: uuid::Uuid) -> io::Result<Vec<LocalProjectRef>> {
        LocalProjectStore::open(&self.root).list(project)
    }

    fn tip(&self, branch: &BranchName) -> io::Result<ObjectId> {
        self.store
            .read_branch(branch)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "remote branch does not exist"))
    }
}
pub(crate) fn require_remote_commit(
    actual: ObjectId,
    expected: Option<ObjectId>,
) -> io::Result<()> {
    if let Some(expected) = expected.filter(|expected| *expected != actual) {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            format!("remote repository ref points to Commit {actual}, expected {expected}"),
        ));
    }
    Ok(())
}

pub(crate) fn clone_stage(into: &Path) -> io::Result<tempfile::TempDir> {
    tempfile::Builder::new()
        .prefix(".ravel-clone-")
        .tempdir_in(clone_parent(into))
}

fn clone_parent(into: &Path) -> &Path {
    into.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

pub(crate) fn require_clone_profile(checkout: bool) -> io::Result<()> {
    if !checkout && !cfg!(any(target_os = "linux", target_os = "macos", windows)) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "history-only clone requires atomic new-directory publication",
        ));
    }
    Ok(())
}

pub(crate) fn publish_complete_clone(
    repo: Repository,
    tip: ObjectId,
    scratch: &tempfile::TempDir,
    into: &Path,
    checkout: bool,
    before_visible: impl FnOnce(),
) -> io::Result<()> {
    require_clone_profile(checkout)?;
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    {
        let prepared = if checkout {
            let prepared = repo.materialize_atomic_clone_stage(tip, scratch)?;
            move_clone_metadata(repo, &prepared)?;
            prepared
        } else {
            // The fully verified repository is already a private root.
            // Close the object/catalog handles before its one final rename.
            let prepared = repo.info().root.clone();
            drop(repo);
            prepared
        };
        before_visible();
        crate::io::move_directory_new(&prepared, into)?;
        #[cfg(unix)]
        {
            fs::File::open(scratch.path())?.sync_all()?;
            fs::File::open(clone_parent(into))?.sync_all()?;
        }
        Ok(())
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        let _ = scratch;
        before_visible();
        materialize_verified_clone(repo, tip, into)
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn materialize_verified_clone(repo: Repository, tip: ObjectId, into: &Path) -> io::Result<()> {
    // A clone is discoverable only after verified bytes have been written
    // to a new destination and the already-ready metadata is moved in.
    repo.materialize(&Revision::Commit(tip), into)?;
    move_clone_metadata(repo, into)
}

/// Populate an independent Project workspace member from its exact verified
/// native pin. Its private checkout accepts checked relative links, just as
/// a full detached Project source does. Ordinary standalone clones retain
/// their existing plain-materialization profile.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub(crate) fn materialize_verified_workspace_member(
    repo: Repository,
    tip: ObjectId,
    into: &Path,
) -> io::Result<()> {
    repo.materialize_run_source(&Revision::Commit(tip), into)?;
    move_clone_metadata(repo, into)
}

fn move_clone_metadata(repo: Repository, into: &Path) -> io::Result<()> {
    let metadata = repo.info().root.join(".ravel");
    // A packed checkout can keep an indexed pack reader and a SQLite
    // catalog cached in its Repository. Close the private pool before
    // renaming its metadata directory, including on Windows.
    drop(repo);
    fs::rename(metadata, into.join(".ravel")).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("could not move verified clone metadata: {error}"),
        )
    })?;
    #[cfg(unix)]
    fs::File::open(into)?.sync_all()?;
    Ok(())
}
fn invalid(s: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, s)
}
fn stale(s: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::WouldBlock, s)
}

#[cfg(test)]
mod transfer_interruption_tests {
    use super::*;
    use crate::format::Identity;
    use std::process::Command;

    #[test]
    fn seeded_remote_cut_child() {
        let Some(source) = std::env::var_os("RAVEL_SEED_TEST_SOURCE") else {
            return;
        };
        let target = std::env::var_os("RAVEL_SEED_TEST_REMOTE").unwrap();
        let tip = std::env::var("RAVEL_SEED_TEST_PIN")
            .unwrap()
            .parse()
            .unwrap();
        let repo = Repository::open(Path::new(&source)).unwrap();
        LocalRemote::initialize_seeded(Path::new(&target), &repo, tip, Some(1 << 20)).unwrap();
        panic!("seed did not hit the selected pre-publication cut");
    }

    #[test]
    fn packed_remote_seed_moves_only_an_exact_history_and_never_a_partial_destination() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let seeded = temp.path().join("seeded");
        fs::create_dir(&source).unwrap();
        let repo = Repository::initialize(&source).unwrap();
        let pin = commit(&repo, "file", b"retained original");
        let later = commit(&repo, "file", b"different later state");
        fs::write(source.join("file"), b"dirty bytes").unwrap();
        let main = "main".parse().unwrap();
        let error = LocalRemote::initialize_seeded(&seeded, &repo, pin, Some(1)).unwrap_err();
        assert!(error.to_string().contains("decoded byte budget"));
        assert!(!seeded.exists());
        for boundary in ["packed-clone-before-verify", "packed-remote-before-visible"] {
            let child = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "local_remote::transfer_interruption_tests::seeded_remote_cut_child",
                ])
                .env("RAVEL_SEED_TEST_SOURCE", &source)
                .env("RAVEL_SEED_TEST_REMOTE", &seeded)
                .env("RAVEL_SEED_TEST_PIN", pin.to_string())
                .env("RAVEL_TEST_BUNDLE_CUT", boundary)
                .output()
                .unwrap();
            assert_eq!(child.status.code(), Some(81), "{boundary}: {child:?}");
            assert!(!seeded.exists());
            assert_eq!(repo.read_branch(&main).unwrap(), Some(later));
        }
        let receipt = LocalRemote::initialize_seeded(&seeded, &repo, pin, Some(1 << 20)).unwrap();
        assert_eq!(receipt.bundle.commit, pin.to_string());
        assert_eq!(repo.read_branch(&main).unwrap(), Some(later));
        assert_eq!(fs::read(source.join("file")).unwrap(), b"dirty bytes");
        assert_eq!(fs::read_dir(seeded.join("data")).unwrap().count(), 1);
        drop(repo);
        fs::rename(&source, temp.path().join("source-absent")).unwrap();
        let remote = LocalRemote::open(&seeded).unwrap();
        assert_eq!(remote.branches().unwrap(), vec![(main.clone(), pin)]);
        let clone = temp.path().join("fresh");
        remote.clone_to_at(&main, Some(pin), &clone).unwrap();
        assert_eq!(fs::read(clone.join("file")).unwrap(), b"retained original");
        Repository::open(&clone).unwrap().verify(true).unwrap();
        let advancing = Repository::open(&temp.path().join("source-absent")).unwrap();
        remote
            .push(&advancing, &Revision::Commit(later), &main, Some(pin))
            .unwrap();
        assert_eq!(remote.branches().unwrap(), vec![(main, later)]);
    }

    #[test]
    fn adaptive_clone_reuses_only_the_exact_admitted_pack_without_a_loose_owner() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let seeded = temp.path().join("seeded");
        fs::create_dir(&source).unwrap();
        let repo = Repository::initialize(&source).unwrap();
        let input = vec![b'a'; 8 << 20];
        let first = commit(&repo, "database.txt", &input);
        let next = commit(&repo, "successor", b"not in original pack");
        let seed = LocalRemote::initialize_seeded(&seeded, &repo, first, None).unwrap();
        let remote = LocalRemote::open(&seeded).unwrap();
        let main: BranchName = "main".parse().unwrap();

        let output = temp.path().join("automatic");
        let LocalCloneOutcome::Packed(result) = remote
            .clone_adaptively(&main, Some(first), &output, None)
            .unwrap()
        else {
            panic!("materially smaller exact pack was not reused")
        };
        assert!(result.reused_blob_pack);
        assert_eq!(result.pack.pack, seed.pack.pack);
        assert_eq!(fs::read(output.join("database.txt")).unwrap(), input);
        assert_eq!(
            Repository::open(&output)
                .unwrap()
                .read_branch(&main)
                .unwrap(),
            Some(first)
        );
        assert!(
            Repository::open(&output)
                .unwrap()
                .verify(true)
                .unwrap()
                .objects
                .blobs
                > 0
        );

        let refused = temp.path().join("refused");
        assert!(
            remote
                .clone_adaptively(
                    &main,
                    Some(first),
                    &refused,
                    Some(result.bundle.payload_bytes - 1)
                )
                .is_err()
        );
        assert!(!refused.exists());
        assert!(
            remote
                .clone_adaptively(&main, Some(next), &refused, None)
                .is_err()
        );
        assert!(!refused.exists());

        // A loose record has priority in ordinary storage even when the
        // exact compact pack is present. Do not bypass that route.
        remote
            .store
            .pool()
            .put_blob(input.as_slice(), input.len() as u64)
            .unwrap();
        let with_loose = temp.path().join("loose-priority");
        assert!(matches!(
            remote
                .clone_adaptively(&main, Some(first), &with_loose, None)
                .unwrap(),
            LocalCloneOutcome::Loose(_)
        ));
        assert_eq!(fs::read(with_loose.join("database.txt")).unwrap(), input);

        // New history with additional Blobs cannot reuse the earlier pack.
        remote
            .push(&repo, &Revision::Commit(next), &main, Some(first))
            .unwrap();
        let later = temp.path().join("extension");
        assert!(matches!(
            remote
                .clone_adaptively(&main, Some(next), &later, None)
                .unwrap(),
            LocalCloneOutcome::Loose(_)
        ));
        assert_eq!(
            fs::read(later.join("successor")).unwrap(),
            b"not in original pack"
        );
    }

    #[test]
    fn adaptive_clone_covers_several_exact_primary_packs_without_looking_at_other_packs() {
        use crate::blob_pack::{BlobPack, PackEncoding};
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        let source = root.join("source");
        let seeded = root.join("seeded");
        fs::create_dir(&source).unwrap();
        let repo = Repository::initialize(&source).unwrap();
        let body = vec![b'q'; 8 << 20];
        let first = commit(&repo, "earlier", &body);
        let extension = vec![b'w'; 8 << 20];
        let next = commit(&repo, "extension", &extension);
        let main: BranchName = "main".parse().unwrap();
        let seed = LocalRemote::initialize_seeded(&seeded, &repo, first, None).unwrap();
        let remote = LocalRemote::open(&seeded).unwrap();

        let attach = |name, records: Vec<ObjectId>| {
            let file = root.join(name);
            BlobPack::write_encoded(repo.pool(), records, &file, PackEncoding::Compact).unwrap();
            crate::pack_catalog::install(remote.store.pool().root(), &file).unwrap()
        };
        let same_input = repo
            .pool()
            .put_blob(body.as_slice(), body.len() as u64)
            .unwrap();
        let needed = repo
            .pool()
            .put_blob(extension.as_slice(), extension.len() as u64)
            .unwrap();
        let other = repo
            .pool()
            .put_blob(&b"unselected companion"[..], 20)
            .unwrap();
        let unrelated = attach("unrelated.rvp", vec![same_input, other]);
        assert_eq!(unrelated.newly_registered, 1);
        let second = attach("extension.rvp", vec![needed]);
        assert_eq!(second.newly_registered, 1);
        remote
            .push(&repo, &Revision::Commit(next), &main, Some(first))
            .unwrap();
        assert!(!remote.store.pool().contains_loose_record(needed).unwrap());

        let cut_target = root.join("interrupted");
        let cut = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "local_remote::transfer_interruption_tests::packed_clone_cut_child",
            ])
            .env("RAVEL_LOCAL_PACKED_CLONE_REMOTE", &seeded)
            .env("RAVEL_LOCAL_PACKED_CLONE_TARGET", &cut_target)
            .env("RAVEL_LOCAL_PACKED_CLONE_ADAPTIVE", "1")
            .env("RAVEL_TEST_BUNDLE_CUT", "packed-clone-between-reused-packs")
            .output()
            .unwrap();
        assert_eq!(cut.status.code(), Some(81), "{cut:?}");
        assert!(!cut_target.exists());
        assert_eq!(remote.branches().unwrap(), vec![(main.clone(), next)]);

        let output = root.join("independent");
        let LocalCloneOutcome::Packed(result) = remote
            .clone_adaptively(&main, Some(next), &output, None)
            .unwrap()
        else {
            panic!("the two complete, primary-route packs did not qualify");
        };
        assert!(result.reused_blob_pack);
        let packs = std::iter::once(&result.pack)
            .chain(&result.additional_packs)
            .map(|p| p.pack.as_str())
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(
            packs,
            [seed.pack.pack.as_str(), second.pack.as_str()]
                .into_iter()
                .collect()
        );
        let receiver = Repository::open(&output).unwrap();
        assert!(receiver.pool().blob_length(other).is_err());
        assert_eq!(receiver.read_branch(&main).unwrap(), Some(next));
        assert_eq!(fs::read(output.join("earlier")).unwrap(), body);
        assert_eq!(fs::read(output.join("extension")).unwrap(), extension);
        receiver.verify(true).unwrap();

        let refused = root.join("one-byte-short");
        assert!(
            remote
                .clone_adaptively(
                    &main,
                    Some(next),
                    &refused,
                    Some(result.bundle.payload_bytes - 1)
                )
                .is_err()
        );
        assert!(!refused.exists());

        // The earlier valid pack becomes an exact one-pack cover again;
        // unrelated positive catalog entries must not veto it.
        let old_ref: BranchName = "old".parse().unwrap();
        remote
            .store
            .compare_and_set_branch(&old_ref, None, first)
            .unwrap();
        let LocalCloneOutcome::Packed(old) = remote
            .clone_adaptively(&old_ref, Some(first), &root.join("old-clone"), None)
            .unwrap()
        else {
            panic!("an unrelated registered pack vetoed an exact cover");
        };
        assert_eq!(old.pack.pack, seed.pack.pack);
        assert!(old.additional_packs.is_empty());

        // When the ordinary first route has an unselected body, a later
        // physically exact pack cannot override the ordinary semantics.
        let superseded = repo.pool().put_blob(&b"has earlier owner"[..], 17).unwrap();
        let superset = attach("larger.rvp", vec![superseded, other]);
        assert_eq!(superset.newly_registered, 1);
        let shadow = attach("shadow.rvp", vec![superseded]);
        assert_eq!(shadow.newly_registered, 0);
        let third = commit(&repo, "third", b"has earlier owner");
        remote
            .push(&repo, &Revision::Commit(third), &main, Some(next))
            .unwrap();
        assert!(
            !remote
                .store
                .pool()
                .contains_loose_record(superseded)
                .unwrap()
        );
        let fallback = root.join("cover-not-exact");
        assert!(matches!(
            remote
                .clone_adaptively(&main, Some(third), &fallback, None)
                .unwrap(),
            LocalCloneOutcome::Loose(_)
        ));
        assert_eq!(
            fs::read(fallback.join("third")).unwrap(),
            b"has earlier owner"
        );
        let replacement = remote
            .store
            .pool()
            .repack_blobs(
                &[
                    seed.pack.pack.parse().unwrap(),
                    second.pack.parse().unwrap(),
                ],
                PackEncoding::Compact,
            )
            .unwrap()
            .target
            .unwrap();
        let replaced_ref: BranchName = "repacked".parse().unwrap();
        remote
            .store
            .compare_and_set_branch(&replaced_ref, None, next)
            .unwrap();
        let LocalCloneOutcome::Packed(repacked) = remote
            .clone_adaptively(&replaced_ref, Some(next), &root.join("replacement"), None)
            .unwrap()
        else {
            panic!("the exact active replacement pack was not reused");
        };
        assert_eq!(repacked.pack.pack, replacement);
        assert!(repacked.additional_packs.is_empty());
    }

    #[test]
    fn local_push_reuses_checked_receiver_pack_without_skipping_source_or_budget_proof() {
        use crate::blob_pack::{BlobPack, PackEncoding};
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let source = root.join("source");
        fs::create_dir(&source).unwrap();
        let repo = Repository::initialize(&source).unwrap();
        let branch: BranchName = "main".parse().unwrap();
        let base = commit(&repo, "before.txt", b"prior immutable text");
        let body = vec![b'R'; 8 << 20];
        let tip = commit(&repo, "retained.bin", &body);
        let packed = root.join("packed");
        let plain = root.join("plain");
        let receiver = LocalRemote::initialize(&packed).unwrap();
        let control = LocalRemote::initialize(&plain).unwrap();
        for remote in [&receiver, &control] {
            remote
                .push(&repo, &Revision::Commit(base), &branch, None)
                .unwrap();
        }
        let exact = control
            .push(&repo, &Revision::Commit(tip), &branch, Some(base))
            .unwrap();
        let id = crate::object::blob_id(&body);
        let donor = root.join("donor.pack");
        BlobPack::write_encoded(repo.pool(), vec![id], &donor, PackEncoding::Raw).unwrap();
        let attached = receiver.store.pool().attach_blob_pack(&donor).unwrap();
        let installed = receiver
            .store
            .pool()
            .root()
            .join("packs")
            .join(format!("{}.pack", attached.pack));
        assert!(!receiver.store.pool().contains_loose_record(id).unwrap());
        let assert_unchanged = || {
            assert_eq!(receiver.head(&branch).unwrap(), Some(base));
            assert!(!receiver.store.pool().contains_loose_record(id).unwrap());
        };
        let push = |budget| {
            receiver.push_with_budget(&repo, &Revision::Commit(tip), &branch, Some(base), budget)
        };

        assert!(push(Some(exact.payload_bytes - 1)).is_err());
        assert_unchanged();
        let text = id.to_string();
        let loose = repo
            .pool()
            .root()
            .join("objects")
            .join(&text[..2])
            .join(&text[2..]);
        let original = fs::read(&loose).unwrap();
        let mut damage = original.clone();
        *damage.last_mut().unwrap() ^= 1;
        fs::write(&loose, damage).unwrap();
        assert!(push(None).is_err());
        assert_unchanged();
        fs::write(&loose, original).unwrap();

        let original = fs::read(&installed).unwrap();
        let mut damage = original.clone();
        let offset = original
            .windows(32)
            .position(|bytes| bytes == [b'R'; 32])
            .unwrap();
        damage[offset + 4] ^= 1;
        fs::write(&installed, damage).unwrap();
        assert!(push(None).is_err());
        assert_unchanged();
        fs::write(&installed, original).unwrap();

        let proof = push(Some(exact.payload_bytes)).unwrap();
        assert_eq!(proof.payload_bytes, exact.payload_bytes);
        assert_eq!(proof.objects, exact.objects);
        assert_eq!(proof.commit, exact.commit);
        assert_eq!(proof.base, exact.base);
        assert_eq!(receiver.head(&branch).unwrap(), Some(tip));
        assert!(!receiver.store.pool().contains_loose_record(id).unwrap());
        repo.verify(true).unwrap();
        receiver.store.verify(true).unwrap();
    }

    fn commit(repo: &Repository, file: &str, data: &[u8]) -> ObjectId {
        fs::write(repo.info().root.join(file), data).unwrap();
        repo.stage_files(vec![file.parse().unwrap()]).unwrap();
        repo.commit_staged(
            &"main".parse().unwrap(),
            Identity {
                name: b"Fixture".to_vec(),
                email: b"fixture@example.test".to_vec(),
                seconds: 901,
                offset_minutes: 0,
            },
            b"local push process cut".to_vec(),
        )
        .unwrap()
    }

    #[test]
    fn sparse_export_cut_child() {
        let Some(source) = std::env::var_os("RAVEL_LOCAL_SPARSE_REMOTE") else {
            return;
        };
        let output = std::env::var_os("RAVEL_LOCAL_SPARSE_OUTPUT").unwrap();
        LocalRemote::open(Path::new(&source))
            .unwrap()
            .export_paths(
                &"main".parse().unwrap(),
                &["keep".parse().unwrap()],
                Path::new(&output),
            )
            .unwrap();
        panic!("sparse export did not reach the no-replacement boundary");
    }

    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    #[test]
    fn sparse_export_uses_only_selected_paths_and_retries_the_exact_location_after_cut() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("source");
        fs::create_dir(&path).unwrap();
        let repo = Repository::initialize(&path).unwrap();
        let previous = b"older content";
        let omitted = b"irrelevant sibling";
        let earlier = commit(&repo, "keep", previous);
        commit(&repo, "omitted", omitted);
        let head = commit(&repo, "keep", b"exact selected content");
        let main = "main".parse().unwrap();
        let remote_path = t.path().join("remote");
        let remote = LocalRemote::initialize(&remote_path).unwrap();
        remote
            .push(&repo, &Revision::Commit(head), &main, None)
            .unwrap();
        for bytes in [previous.as_slice(), omitted.as_slice()] {
            let id = crate::object::blob_id(bytes).to_string();
            fs::remove_file(
                remote_path
                    .join("data/.ravel/pool/objects")
                    .join(&id[..2])
                    .join(&id[2..]),
            )
            .unwrap();
        }
        let stale = t.path().join("refused-old-head");
        let missing_path = vec!["omitted".parse().unwrap()];
        for failure in [
            remote
                .clone_to_at(&main, Some(earlier), &stale)
                .unwrap_err(),
            remote
                .clone_to_packed_at(&main, Some(earlier), &stale)
                .unwrap_err(),
            remote
                .export_paths_at(&main, &missing_path, Some(earlier), &stale)
                .unwrap_err(),
        ] {
            assert_eq!(failure.kind(), io::ErrorKind::WouldBlock);
        }
        assert!(!stale.exists());
        let output = t.path().join("output");
        let cut = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "local_remote::transfer_interruption_tests::sparse_export_cut_child",
            ])
            .env("RAVEL_LOCAL_SPARSE_REMOTE", &remote_path)
            .env("RAVEL_LOCAL_SPARSE_OUTPUT", &output)
            .env("RAVEL_TEST_BUNDLE_CUT", "before-directory")
            .status()
            .unwrap();
        assert_eq!(cut.code(), Some(81));
        assert!(!output.exists());
        let late = t.path().join("late-path");
        let refused =
            remote.export_paths_with(&main, &["keep".parse().unwrap()], None, &late, || {
                fs::create_dir(&late).unwrap();
                fs::write(late.join("owner"), b"late occupant").unwrap();
            });
        assert!(refused.is_err());
        assert_eq!(fs::read(late.join("owner")).unwrap(), b"late occupant");
        assert!(!late.join("keep").exists());

        assert!(
            remote
                .clone_to(&main, &t.path().join("must-prove-full"))
                .is_err()
        );
        let result = remote
            .export_paths_at(&main, &["keep".parse().unwrap()], Some(head), &output)
            .unwrap();
        assert_eq!(result.commit, head.to_string());
        assert_eq!(result.files, 1);
        assert_eq!(
            fs::read(output.join("keep")).unwrap(),
            b"exact selected content"
        );
        assert!(!output.join("omitted").exists());
        assert!(!output.join(".ravel").exists());
        assert!(
            remote
                .export_paths(&main, &["keep".parse().unwrap()], &output)
                .is_err()
        );
        let bad = t.path().join("missing-data");
        assert!(
            remote
                .export_paths(&main, &["omitted".parse().unwrap()], &bad)
                .is_err()
        );
        assert!(!bad.exists());
        assert_eq!(remote.branches().unwrap(), vec![(main, head)]);
    }

    #[test]
    fn packed_clone_cut_child() {
        let Some(source) = std::env::var_os("RAVEL_LOCAL_PACKED_CLONE_REMOTE") else {
            return;
        };
        let target = std::env::var_os("RAVEL_LOCAL_PACKED_CLONE_TARGET").unwrap();
        if std::env::var_os("RAVEL_LOCAL_PACKED_CLONE_ADAPTIVE").is_some() {
            LocalRemote::open(Path::new(&source))
                .unwrap()
                .clone_adaptively(&"main".parse().unwrap(), None, Path::new(&target), None)
                .unwrap();
            panic!("adaptive clone did not reach the requested private cut");
        }
        let reuse_blob_pack = std::env::var_os("RAVEL_LOCAL_PACKED_CLONE_REUSE").is_some();
        LocalRemote::open(Path::new(&source))
            .unwrap()
            .clone_to_packed_at_with_options(
                &"main".parse().unwrap(),
                None,
                Path::new(&target),
                PackedCloneOptions {
                    reuse_blob_pack,
                    ..Default::default()
                },
            )
            .unwrap();
        panic!("packed clone did not reach the requested private cut");
    }

    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    #[test]
    fn wide_packed_clone_declares_exact_metadata_before_publication_and_can_reopen() {
        use crate::format::{Commit, MetadataObject, Mode, TreeEntry};
        let t = tempfile::tempdir().unwrap();
        let source = t.path().join("wide-source");
        fs::create_dir(&source).unwrap();
        let repo = Repository::initialize(&source).unwrap();
        let main = "main".parse().unwrap();
        let content = b"ordinary grouped-clone test body";
        let pool = repo.pool();
        let blob = pool
            .put_blob(content.as_slice(), content.len() as u64)
            .unwrap();
        let entries = vec![TreeEntry {
            name: b"path".to_vec(),
            mode: Mode::File,
            child: blob,
        }];
        let root = pool
            .put_metadata(&MetadataObject::Tree(entries.clone()))
            .unwrap();
        let id = Identity {
            name: b"Fixture".to_vec(),
            email: b"fixture@example.test".to_vec(),
            seconds: 901,
            offset_minutes: 0,
        };
        let mut tip = None;
        for n in 0..513 {
            tip = Some(
                pool.put_metadata(&MetadataObject::Commit(Commit {
                    git_witness: None,
                    root,
                    parents: tip.into_iter().collect(),
                    author: id.clone(),
                    committer: id.clone(),
                    message: format!("exact fixture ancestry {n}").into_bytes(),
                }))
                .unwrap(),
            );
        }
        let tip = tip.unwrap();
        crate::bundle::publish(&repo, &main, None, tip).unwrap();
        let src = t.path().join("wide-remote");
        let remote = LocalRemote::initialize(&src).unwrap();
        remote
            .push(&repo, &Revision::Commit(tip), &main, None)
            .unwrap();
        let visible = t.path().join("wide-packed-clone");
        for boundary in [
            "packed-clone-after-metadata-storage",
            "packed-clone-before-ready",
        ] {
            let child = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "local_remote::transfer_interruption_tests::packed_clone_cut_child",
                ])
                .env("RAVEL_LOCAL_PACKED_CLONE_REMOTE", &src)
                .env("RAVEL_LOCAL_PACKED_CLONE_TARGET", &visible)
                .env("RAVEL_TEST_BUNDLE_CUT", boundary)
                .output()
                .unwrap();
            assert_eq!(child.status.code(), Some(81), "{boundary}: {child:?}");
            assert!(!visible.exists());
            assert_eq!(remote.branches().unwrap(), vec![(main.clone(), tip)]);
        }
        let receipt = remote
            .clone_to_packed_at(&main, Some(tip), &visible)
            .unwrap();
        assert_eq!(
            receipt.minimum_repository_schema,
            crate::repository::GROUPED_METADATA_SCHEMA
        );
        assert_eq!(receipt.metadata_pack.unwrap().records, 514);
        assert_eq!(receipt.bundle.commit, tip.to_string());
        assert_eq!(receipt.pack.entries, 1);
        let exact = receipt.bundle.payload_bytes;
        let mirror = t.path().join("history-only");
        let options = |limit| PackedCloneOptions {
            byte_budget: Some(limit),
            checkout: false,
            reuse_blob_pack: false,
        };
        for low in [0, exact - 1] {
            assert!(
                remote
                    .clone_to_packed_at_with_options(&main, Some(tip), &mirror, options(low))
                    .unwrap_err()
                    .to_string()
                    .contains("decoded byte budget")
            );
            assert!(!mirror.exists());
        }
        let copied = remote
            .clone_to_packed_at_with_options(&main, Some(tip), &mirror, options(exact))
            .unwrap();
        assert_eq!(copied.bundle.payload_bytes, exact);
        let mirror_repo = Repository::open(&mirror).unwrap();
        assert_eq!(mirror_repo.read_branch(&main).unwrap(), Some(tip));
        assert_eq!(mirror_repo.verify(true).unwrap().objects.commits, 513);
        assert!(!mirror.join("path").exists());
        let packed = Repository::open(&visible).unwrap();
        assert_eq!(packed.read_branch(&main).unwrap(), Some(tip));
        assert_eq!(packed.verify(true).unwrap().objects.commits, 513);
        assert_eq!(fs::read(visible.join("path")).unwrap(), content);
        let root_text = root.to_string();
        let group = visible.join(".ravel/pool/objects/metadata-v1.pack");
        let observation = packed.pool().observe_bound_storage().unwrap();
        let metadata = observation.grouped_metadata.unwrap();
        assert_eq!(metadata.records, 514);
        assert_eq!(metadata.file_bytes, fs::metadata(&group).unwrap().len());
        assert_eq!(observation.loose.ordinary_files, 0);
        assert_eq!(observation.loose.other_entries, 0);
        assert_eq!(observation.blob_packs.unwrap().distinct_blobs, 1);

        assert!(
            !visible
                .join(".ravel/pool/objects")
                .join(&root_text[..2])
                .join(&root_text[2..])
                .exists()
        );
        assert_eq!(packed.pool().put_replayed_tree(entries).unwrap(), root);
        drop(packed);

        let aside = t.path().join("owned-metadata.pack");
        fs::rename(&group, &aside).unwrap();
        assert!(Repository::open(&visible).is_err());
        fs::rename(&aside, &group).unwrap();
        let packed = Repository::open(&visible).unwrap();
        let updated = commit(
            &packed,
            "path",
            b"new loose tree & commit on this packed parent",
        );
        drop(packed);
        let packed = Repository::open(&visible).unwrap();
        assert_eq!(packed.verify(true).unwrap().objects.commits, 514);
        let observation = packed.pool().observe_bound_storage().unwrap();
        assert_eq!(observation.loose.ordinary_files, 3);
        assert_eq!(observation.grouped_metadata.unwrap().records, 514);

        let remote2 = LocalRemote::initialize(&t.path().join("second-remote")).unwrap();
        remote2
            .push(&packed, &Revision::Commit(updated), &main, None)
            .unwrap();
        let plain = t.path().join("standalone-loose-clone");
        remote2.clone_to_at(&main, Some(updated), &plain).unwrap();
        assert_eq!(
            Repository::open(&plain)
                .unwrap()
                .verify(true)
                .unwrap()
                .objects
                .commits,
            514
        );
        assert_eq!(
            fs::read(plain.join("path")).unwrap(),
            b"new loose tree & commit on this packed parent"
        );
    }

    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    #[test]
    fn packed_clone_streams_from_a_packed_source_and_publishes_only_the_exact_target() {
        let t = tempfile::tempdir().unwrap();
        let source = t.path().join("source");
        fs::create_dir(&source).unwrap();
        let repo = Repository::initialize(&source).unwrap();
        let old = b"prior body must survive the new layout";
        let current = vec![57; 128 << 10];
        let another = b"independent file at this same tip";
        let oldest = commit(&repo, "path", old);
        commit(&repo, "path", &current);
        let tip = commit(&repo, "sibling", another);
        let src = t.path().join("remote");
        let main = "main".parse().unwrap();
        let remote = LocalRemote::initialize(&src).unwrap();
        remote
            .push(&repo, &Revision::Commit(tip), &main, None)
            .unwrap();
        let plain = t.path().join("ordinary-clone");
        let standard = remote.clone_to(&main, &plain).unwrap();

        let ids =
            [old.as_slice(), current.as_slice(), another.as_slice()].map(crate::object::blob_id);
        let donor = t.path().join("remote-blobs.pack");
        crate::blob_pack::BlobPack::write_encoded(
            remote.store.pool(),
            ids.to_vec(),
            &donor,
            crate::blob_pack::PackEncoding::Compact,
        )
        .unwrap();
        let attached = remote.store.pool().attach_blob_pack(&donor).unwrap();
        for id in &ids {
            let text = id.to_string();
            fs::remove_file(
                src.join("data/.ravel/pool/objects")
                    .join(&text[..2])
                    .join(&text[2..]),
            )
            .unwrap();
        }
        let visible = t.path().join("packed-clone");
        for (variable, value, code) in [
            ("RAVEL_TEST_LIVE_PACK_CUT", "before-catalog-commit", 77),
            ("RAVEL_TEST_BUNDLE_CUT", "packed-clone-before-verify", 81),
            ("RAVEL_TEST_BUNDLE_CUT", "packed-clone-before-ready", 81),
            ("RAVEL_TEST_BUNDLE_CUT", "packed-clone-before-visible", 81),
        ] {
            let child = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "local_remote::transfer_interruption_tests::packed_clone_cut_child",
                ])
                .env("RAVEL_LOCAL_PACKED_CLONE_REMOTE", &src)
                .env("RAVEL_LOCAL_PACKED_CLONE_TARGET", &visible)
                .env(variable, value)
                .output()
                .unwrap();
            assert_eq!(child.status.code(), Some(code), "{value}: {child:?}");
            assert!(!visible.exists());
            assert_eq!(remote.branches().unwrap(), vec![(main.clone(), tip)]);
        }
        let packed = LocalRemote::open(&src)
            .unwrap()
            .clone_to_packed(&main, &visible)
            .unwrap();
        assert_eq!(packed.bundle.commit, standard.commit);
        assert_eq!(packed.bundle.objects, standard.objects);
        assert_eq!(packed.bundle.payload_bytes, standard.payload_bytes);
        assert_eq!(packed.bundle.source_repository, standard.source_repository);
        assert_eq!(packed.minimum_repository_schema, 17);
        assert_eq!(packed.pack.entries, 3);
        for id in &ids {
            let text = id.to_string();
            assert!(
                !visible
                    .join(".ravel/pool/objects")
                    .join(&text[..2])
                    .join(&text[2..])
                    .exists()
            );
        }
        let result = Repository::open(&visible).unwrap();
        assert_eq!(result.read_branch(&main).unwrap(), Some(tip));
        assert_eq!(result.verify(true).unwrap().objects.blobs, 3);
        assert_eq!(fs::read(visible.join("path")).unwrap(), current);
        assert_eq!(fs::read(visible.join("sibling")).unwrap(), another);
        assert_eq!(remote.branches().unwrap(), vec![(main.clone(), tip)]);
        let options = PackedCloneOptions {
            byte_budget: Some(standard.payload_bytes),
            checkout: false,
            reuse_blob_pack: true,
        };
        let reused_path = t.path().join("reused");
        let cut = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "local_remote::transfer_interruption_tests::packed_clone_cut_child",
            ])
            .env("RAVEL_LOCAL_PACKED_CLONE_REMOTE", &src)
            .env("RAVEL_LOCAL_PACKED_CLONE_TARGET", &reused_path)
            .env("RAVEL_LOCAL_PACKED_CLONE_REUSE", "1")
            .env("RAVEL_TEST_LIVE_PACK_CUT", "after-catalog-commit")
            .output()
            .unwrap();
        assert_eq!(cut.status.code(), Some(77), "{cut:?}");
        assert!(!reused_path.exists());
        assert_eq!(remote.branches().unwrap(), vec![(main.clone(), tip)]);
        let reused = remote
            .clone_to_packed_at_with_options(&main, Some(tip), &reused_path, options)
            .unwrap();
        assert!(reused.reused_blob_pack);
        assert_eq!(reused.pack.pack, attached.pack);
        assert_eq!(reused.bundle.payload_bytes, standard.payload_bytes);
        assert_eq!(
            Repository::open(&reused_path)
                .unwrap()
                .verify(true)
                .unwrap()
                .objects
                .blobs,
            3
        );
        assert!(!reused_path.join("path").exists());

        let prior = "prior".parse().unwrap();
        remote
            .push(&repo, &Revision::Commit(oldest), &prior, None)
            .unwrap();
        let subset_path = t.path().join("subset");
        let subset = remote
            .clone_to_packed_at_with_options(&prior, Some(oldest), &subset_path, options)
            .unwrap();
        assert!(!subset.reused_blob_pack);
        assert_ne!(subset.pack.pack, attached.pack);
        assert_eq!(
            Repository::open(&subset_path)
                .unwrap()
                .verify(true)
                .unwrap()
                .objects
                .blobs,
            1
        );
    }

    #[test]
    fn direct_push_child() {
        let Some(source) = std::env::var_os("RAVEL_LOCAL_PUSH_CUT_SOURCE") else {
            return;
        };
        let target = std::env::var_os("RAVEL_LOCAL_PUSH_CUT_REMOTE").unwrap();
        let base = std::env::var("RAVEL_LOCAL_PUSH_CUT_BASE")
            .unwrap()
            .parse()
            .unwrap();
        let remote = LocalRemote::open(Path::new(&target)).unwrap();
        let repo = Repository::open(Path::new(&source)).unwrap();
        remote
            .push_with(
                &repo,
                &Revision::Current,
                &"main".parse().unwrap(),
                Some(base),
                None,
                || {
                    std::process::exit(85);
                },
            )
            .unwrap();
        panic!("did not reach local push publication boundary");
    }

    #[test]
    fn direct_push_can_reuse_installed_objects_after_a_cut_without_advancing_the_ref() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("source");
        fs::create_dir(&source).unwrap();
        let repo = Repository::initialize(&source).unwrap();
        let before = commit(&repo, "base", b"retained base");
        let root = tmp.path().join("remote");
        let remote = LocalRemote::initialize(&root).unwrap();
        let main = "main".parse().unwrap();
        remote
            .push(&repo, &Revision::Commit(before), &main, None)
            .unwrap();
        let after = commit(&repo, "incoming", &vec![19; 128 * 1024]);
        let cut = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "local_remote::transfer_interruption_tests::direct_push_child",
            ])
            .env("RAVEL_LOCAL_PUSH_CUT_SOURCE", &source)
            .env("RAVEL_LOCAL_PUSH_CUT_REMOTE", &root)
            .env("RAVEL_LOCAL_PUSH_CUT_BASE", before.to_string())
            .status()
            .unwrap();
        assert_eq!(cut.code(), Some(85));
        assert_eq!(remote.branches().unwrap(), vec![(main.clone(), before)]);
        remote.store.verify_commit_closure(after).unwrap();
        let children: std::collections::BTreeSet<_> = fs::read_dir(&root)
            .unwrap()
            .map(|item| item.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            children,
            ["REMOTE".to_owned(), "data".to_owned()]
                .into_iter()
                .collect()
        );
        let reopened = LocalRemote::open(&root).unwrap();
        let retry = reopened
            .push(&repo, &Revision::Commit(after), &main, Some(before))
            .unwrap();
        assert_eq!(retry.commit, after.to_string());
        assert_eq!(reopened.branches().unwrap(), vec![(main, after)]);
        reopened.store.verify(true).unwrap();
    }
    #[test]
    fn direct_push_never_replaces_a_competing_verified_ref() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("source");
        fs::create_dir(&source).unwrap();
        let repo = Repository::initialize(&source).unwrap();
        let before = commit(&repo, "base", b"base retained by both paths");
        let remote = LocalRemote::initialize(&tmp.path().join("remote")).unwrap();
        let main = "main".parse().unwrap();
        let other = "other".parse().unwrap();
        remote
            .push(&repo, &Revision::Commit(before), &main, None)
            .unwrap();
        let intended = commit(&repo, "intended", b"intended");
        let winner = commit(&repo, "other", b"independent ref publication");
        remote
            .push(&repo, &Revision::Commit(winner), &other, None)
            .unwrap();
        let error = remote
            .push_with(
                &repo,
                &Revision::Commit(intended),
                &main,
                Some(before),
                None,
                || bundle::publish(&remote.store, &main, Some(before), winner).unwrap(),
            )
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        assert_eq!(remote.store.read_branch(&main).unwrap(), Some(winner));
        assert_eq!(remote.store.read_branch(&other).unwrap(), Some(winner));
        assert_eq!(repo.read_branch(&main).unwrap(), Some(winner));
    }
    #[test]
    #[cfg(any(unix, windows))]
    fn explicit_local_budgets_bound_push_fetch_clone_and_pull_publication() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("source");
        fs::create_dir(&root).unwrap();
        let source = Repository::initialize(&root).unwrap();
        let base = commit(&source, "base.txt", b"original");
        let remote = LocalRemote::initialize(&t.path().join("remote")).unwrap();
        let main = "main".parse().unwrap();
        let start = remote
            .push(&source, &Revision::Commit(base), &main, None)
            .unwrap();
        let working_path = t.path().join("working");
        remote
            .clone_to_at_with_budget(&main, Some(base), &working_path, Some(start.payload_bytes))
            .unwrap();
        let working = Repository::open(&working_path).unwrap();
        let target = commit(&source, "next.txt", &vec![b'B'; 128 << 10]);
        let at_target = Revision::Commit(target);

        assert!(
            remote
                .push_with_budget(&source, &at_target, &main, Some(base), Some(1))
                .is_err()
        );
        assert_eq!(remote.head(&main).unwrap(), Some(base));
        let pushed = remote
            .push_with_budget(&source, &at_target, &main, Some(base), Some(1 << 20))
            .unwrap();
        let decoded = pushed.payload_bytes;
        assert!(decoded >= 128 << 10);
        assert_eq!(remote.head(&main).unwrap(), Some(target));
        let incoming = "incoming".parse().unwrap();
        assert!(
            remote
                .fetch_at_with_budget(
                    &main,
                    &working,
                    &incoming,
                    Some(base),
                    Some(target),
                    Some(decoded - 1)
                )
                .is_err()
        );
        assert!(working.read_branch(&incoming).unwrap().is_none());
        let pulled = remote
            .fetch_at_with_budget(
                &main,
                &working,
                &incoming,
                Some(base),
                Some(target),
                Some(decoded),
            )
            .unwrap();
        assert_eq!(pulled.payload_bytes, decoded);
        assert_eq!(working.read_branch(&incoming).unwrap(), Some(target));
        assert_eq!(working.read_branch(&main).unwrap(), Some(base));
        assert!(!working_path.join("next.txt").exists());

        assert!(
            remote
                .pull_fast_forward_at_with_budget(&main, &working, Some(target), Some(decoded - 1))
                .is_err()
        );
        assert_eq!(working.read_branch(&main).unwrap(), Some(base));
        assert!(!working_path.join("next.txt").exists());
        assert_eq!(
            remote
                .pull_fast_forward_at_with_budget(&main, &working, Some(target), Some(decoded))
                .unwrap(),
            target
        );
        assert_eq!(
            fs::read(working_path.join("next.txt")).unwrap(),
            vec![b'B'; 128 << 10]
        );

        let fresh = t.path().join("fresh");
        assert!(
            remote
                .clone_to_at_with_budget(&main, Some(target), &fresh, Some(decoded - 1))
                .is_err()
        );
        assert!(!fresh.exists());
        remote
            .clone_to_at_with_budget(&main, Some(target), &fresh, Some(1 << 20))
            .unwrap();
        assert_eq!(
            Repository::open(&fresh)
                .unwrap()
                .read_branch(&main)
                .unwrap(),
            Some(target)
        );
        Repository::open(&fresh).unwrap().verify(true).unwrap();
    }

    #[test]
    fn local_clone_child() {
        let Some(remote) = std::env::var_os("RAVEL_LOCAL_CLONE_CUT_REMOTE") else {
            return;
        };
        let into = std::env::var_os("RAVEL_LOCAL_CLONE_CUT_OUTPUT").unwrap();
        let remote = LocalRemote::open(Path::new(&remote)).unwrap();
        remote
            .clone_with(
                &"main".parse().unwrap(),
                None,
                Path::new(&into),
                None,
                || {
                    if std::env::var_os("RAVEL_LOCAL_FINAL_CLONE_CUT").is_none() {
                        std::process::exit(86);
                    }
                },
                || {
                    if std::env::var_os("RAVEL_LOCAL_FINAL_CLONE_CUT").is_some() {
                        std::process::exit(87);
                    }
                },
            )
            .unwrap();
        panic!("did not reach provisional local clone boundary");
    }

    #[test]
    fn interrupted_grouped_clone_never_exposes_unready_native_data() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("source");
        fs::create_dir(&source).unwrap();
        let repo = Repository::initialize(&source).unwrap();
        let head = commit(&repo, "source", b"exact clone source");
        let remote_root = tmp.path().join("remote");
        let remote = LocalRemote::initialize(&remote_root).unwrap();
        let main = "main".parse().unwrap();
        remote
            .push(&repo, &Revision::Commit(head), &main, None)
            .unwrap();
        let output = tmp.path().join("clone");
        let cut = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "local_remote::transfer_interruption_tests::local_clone_child",
            ])
            .env("RAVEL_LOCAL_CLONE_CUT_REMOTE", &remote_root)
            .env("RAVEL_LOCAL_CLONE_CUT_OUTPUT", &output)
            .status()
            .unwrap();
        assert_eq!(cut.code(), Some(86));
        assert!(!output.exists());
        assert_eq!(
            remote.clone_to(&main, &output).unwrap().commit,
            head.to_string()
        );
        let fresh = Repository::open(&output).unwrap();
        assert_eq!(fresh.read_branch(&main).unwrap(), Some(head));
        assert_ne!(fresh.info().id, repo.info().id);
        assert_eq!(
            fs::read(output.join("source")).unwrap(),
            b"exact clone source"
        );
        fresh.verify(true).unwrap();
    }

    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    #[test]
    fn atomic_clone_hides_and_drops_a_late_invalid_blob_after_a_good_file() {
        let tmp = tempfile::tempdir().unwrap();
        let output = tmp.path().join("never-visible");
        let scratch = clone_stage(&output).unwrap();
        let exact_scratch = scratch.path().to_owned();
        let native = exact_scratch.join("native");
        fs::create_dir(&native).unwrap();
        let repo = Repository::initialize(&native).unwrap();
        commit(&repo, "a-first", b"first checked and synced payload");
        let last = b"second payload whose object will be made invalid";
        let tip = commit(&repo, "z-last", last);
        // The exact reachable closure was already verified for publication.
        repo.verify_commit_closure(tip).unwrap();
        let bad = crate::object::blob_id(last).to_string();
        let object = native
            .join(".ravel/pool/objects")
            .join(&bad[..2])
            .join(&bad[2..]);
        fs::write(object, b"bad native record in the private staging fixture").unwrap();
        let attempt = publish_complete_clone(repo, tip, &scratch, &output, true, || {
            panic!("a bad Blob must not get to the publication barrier")
        });
        assert!(attempt.is_err());
        assert!(!output.exists());
        let stage = exact_scratch.join("verified-checkout");
        assert_eq!(
            fs::read(stage.join("a-first")).unwrap(),
            b"first checked and synced payload"
        );
        assert!(!stage.join("z-last").exists());
        drop(scratch);
        assert!(!exact_scratch.exists());
    }

    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    #[test]
    fn fully_prepared_clone_is_hidden_until_no_replace_publication() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("source");
        fs::create_dir(&source).unwrap();
        let repo = Repository::initialize(&source).unwrap();
        let payload = b"native bytes with \0 and \xff";
        let head = commit(&repo, "file", payload);
        let remote_path = tmp.path().join("remote");
        let remote = LocalRemote::initialize(&remote_path).unwrap();
        let branch = "main".parse().unwrap();
        remote
            .push(&repo, &Revision::Commit(head), &branch, None)
            .unwrap();
        let output = tmp.path().join("fresh");

        let cut = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "local_remote::transfer_interruption_tests::local_clone_child",
            ])
            .env("RAVEL_LOCAL_CLONE_CUT_REMOTE", &remote_path)
            .env("RAVEL_LOCAL_CLONE_CUT_OUTPUT", &output)
            .env("RAVEL_LOCAL_FINAL_CLONE_CUT", "1")
            .status()
            .unwrap();
        assert_eq!(cut.code(), Some(87));
        assert!(!output.exists());
        let prepared = fs::read_dir(tmp.path())
            .unwrap()
            .map(|item| item.unwrap().path())
            .find(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(".ravel-clone-")
            })
            .unwrap()
            .join("verified-checkout");
        assert_eq!(fs::read(prepared.join("file")).unwrap(), payload);
        Repository::open(&prepared).unwrap().verify(true).unwrap();

        let late = remote
            .clone_with(
                &branch,
                None,
                &output,
                None,
                || {},
                || {
                    assert!(!output.exists());
                    fs::create_dir(&output).unwrap();
                },
            )
            .unwrap_err();
        assert!(
            matches!(
                late.kind(),
                io::ErrorKind::AlreadyExists | io::ErrorKind::PermissionDenied
            ),
            "{late}"
        );
        assert_eq!(fs::read_dir(&output).unwrap().count(), 0);
        fs::remove_dir(&output).unwrap();
        assert_eq!(
            remote.clone_to(&branch, &output).unwrap().commit,
            head.to_string()
        );
        assert_eq!(fs::read(output.join("file")).unwrap(), payload);
        let clone = Repository::open(&output).unwrap();
        assert_eq!(clone.read_branch(&branch).unwrap(), Some(head));
        assert_ne!(clone.info().id, repo.info().id);
        clone.verify(true).unwrap();
        assert_eq!(remote.branches().unwrap(), vec![(branch, head)]);
    }

    #[test]
    fn wide_private_clone_joins_verified_copy_before_ref_publication() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("source");
        fs::create_dir(&source).unwrap();
        let repo = Repository::initialize(&source).unwrap();
        let branch = "main".parse().unwrap();
        let mut paths = Vec::new();
        for index in 0..520 {
            let name = format!("f-{index:04}");
            fs::write(source.join(&name), name.as_bytes()).unwrap();
            paths.push(name.parse().unwrap());
        }
        repo.stage_files(paths).unwrap();
        let head = repo
            .commit_staged(
                &branch,
                Identity {
                    name: b"Fixture".to_vec(),
                    email: b"fixture@example.test".to_vec(),
                    seconds: 904,
                    offset_minutes: 0,
                },
                b"many exact records".to_vec(),
            )
            .unwrap();
        let remote_root = tmp.path().join("remote");
        let remote = LocalRemote::initialize(&remote_root).unwrap();
        let push = remote
            .push(&repo, &Revision::Commit(head), &branch, None)
            .unwrap();
        let output = tmp.path().join("clone");
        let cut = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "local_remote::transfer_interruption_tests::local_clone_child",
            ])
            .env("RAVEL_LOCAL_CLONE_CUT_REMOTE", &remote_root)
            .env("RAVEL_LOCAL_CLONE_CUT_OUTPUT", &output)
            .status()
            .unwrap();
        assert_eq!(cut.code(), Some(86));
        assert!(!output.exists());
        let clone = remote.clone_to(&branch, &output).unwrap();
        assert_eq!(clone.objects, 522);
        assert_eq!(clone.objects, push.objects);
        assert_eq!(clone.payload_bytes, push.payload_bytes);
        assert_eq!(clone.commit, head.to_string());
        assert_eq!(fs::read(output.join("f-0519")).unwrap(), b"f-0519");
        Repository::open(&output).unwrap().verify(true).unwrap();
        assert_eq!(remote.branches().unwrap(), vec![(branch, head)]);
    }
}
