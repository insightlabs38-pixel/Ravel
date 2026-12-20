//! Hydrate a sparse view of exact Project pins without consulting live refs,
//! changing source objects, or running a Git LFS filter.
use super::*;
use crate::{
    materialize::{LfsPlan, open_lfs_store},
    path::RepoPath,
    project_exchange::{WorkspaceExport, export_banked_workspace, select_local_workspace_paths},
};

#[derive(Debug, Serialize)]
pub struct ProjectLfsExport {
    pub export: WorkspaceExport,
    pub payload_bytes: u64,
}

impl Project {
    /// Every selected path must be a canonical Git LFS pointer. Validate all
    /// selected owners, pins and declared output cost before opening the donor
    /// or publishing any directory. Unselected owners may be offline.
    pub fn materialize_lfs_paths(
        &self,
        source: &SnapshotSelector,
        paths: &[RepoPath],
        store: &Path,
        into: &Path,
        byte_budget: u64,
    ) -> io::Result<ProjectLfsExport> {
        let snapshot = self.resolve_snapshot(source)?;
        let manifest = self.snapshot_manifest(snapshot.manifest)?;
        let selected = select_local_workspace_paths(&snapshot, &manifest, paths)?;
        let local = bindings(&self.connection()?)?;
        let mut ready = BTreeMap::<Uuid, LfsPlan>::new();
        let mut remaining = byte_budget;
        for (component, relative) in selected.exact_file_scopes() {
            let relative = relative
                .ok_or_else(|| invalid("select exact Git LFS files, not a whole Project mount"))?;
            let (id, repository) = component.owner_identity();
            let (commit, tree) = component.exact_pin();
            let repo = bound_repository(&local, id, repository)?;
            if crate::history::load_commit(&repo, commit)?.root != tree {
                return Err(invalid(
                    "Git LFS source disagrees with its exact Snapshot pin",
                ));
            }
            let plan = repo.plan_lfs(commit, tree, relative, remaining)?;
            remaining -= plan.payload_bytes;
            ready.insert(id, plan);
        }
        let store = open_lfs_store(store)?;
        let mut export = export_banked_workspace(selected, into, |component, _, destination| {
            let plan = ready
                .remove(&component.owner_identity().0)
                .ok_or_else(|| invalid("missing verified Git LFS projection plan"))?;
            std::fs::create_dir(destination)?;
            let result = plan.write(&store, destination)?;
            Ok(component.path_receipt(result.tree))
        })?;
        export.scope = "verified_git_lfs_path_projection";
        Ok(ProjectLfsExport {
            export,
            payload_bytes: byte_budget - remaining,
        })
    }
}
