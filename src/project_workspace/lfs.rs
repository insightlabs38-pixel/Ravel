//! Hydrate a sparse view of exact Project pins without consulting live refs,
//! changing source objects, or running a Git LFS filter.
use super::*;
use crate::{
    materialize::{LfsPlan, LfsRunPath, open_lfs_store},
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
        self.materialize_lfs_projection(&snapshot, paths, store, into, byte_budget, None)
    }

    fn materialize_lfs_projection(
        &self,
        snapshot: &Snapshot,
        paths: &[RepoPath],
        store: &Path,
        into: &Path,
        byte_budget: u64,
        mut proofs: Option<&mut Vec<LfsRunPath>>,
    ) -> io::Result<ProjectLfsExport> {
        let manifest = self.snapshot_manifest(snapshot.manifest)?;
        let selected = select_local_workspace_paths(snapshot, &manifest, paths)?;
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
            if let Some(proofs) = proofs.as_mut() {
                let mount = &manifest
                    .manifest
                    .components
                    .iter()
                    .find(|candidate| candidate.id == id)
                    .ok_or_else(|| invalid("LFS projection owner is absent from exact Manifest"))?
                    .mount;
                for mut proof in plan.run_paths()? {
                    proof.path = format!("{mount}/{}", proof.path);
                    proofs.push(proof);
                }
            }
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

    #[cfg(any(
        target_os = "linux",
        target_os = "macos",
        all(windows, feature = "windows-host")
    ))]
    pub(crate) fn capture_lfs_run_source(
        &self,
        snapshot: &Snapshot,
        paths: &[RepoPath],
        store: &Path,
        scratch: &Path,
        byte_budget: u64,
    ) -> io::Result<(u64, Vec<LfsRunPath>)> {
        use cap_std::{ambient_authority, fs::Dir};
        let donor = scratch.join("hydrated");
        let source = scratch.join("source");
        let mut proofs = Vec::new();
        let export = self.materialize_lfs_projection(
            snapshot,
            paths,
            store,
            &donor,
            byte_budget,
            Some(&mut proofs),
        )?;
        proofs.sort_unstable_by(|a, b| a.path.cmp(&b.path));
        let expected = paths.iter().map(RepoPath::as_str).collect::<BTreeSet<_>>();
        if proofs.len() != paths.len()
            || proofs.iter().map(|proof| proof.path.as_str()).ne(expected)
        {
            return Err(invalid(
                "LFS Run hydration does not cover the exact requested mounted files",
            ));
        }
        self.materialize_exact(snapshot, &source)?;

        // Both trees were privately created and independently verified.
        // Do not follow links in the overlay or consume any path from a
        // live checkout. The complete captured tree is handed to Runtime
        // only after every explicit replacement succeeds.
        let from = Dir::open_ambient_dir(donor, ambient_authority())?;
        let to = Dir::open_ambient_dir(source, ambient_authority())?;
        for proof in &proofs {
            let path = proof.path.parse::<RepoPath>().map_err(io::Error::other)?;
            let (mut src, mut dst) = (from.try_clone()?, to.try_clone()?);
            let mut parts = path.as_str().split('/').peekable();
            let leaf = loop {
                let part = parts
                    .next()
                    .ok_or_else(|| invalid("LFS Run path has no leaf"))?;
                if parts.peek().is_none() {
                    break part;
                }
                src = crate::restore::open_directory(src, part)?;
                dst = crate::restore::open_directory(dst, part)?;
            };
            let overlay = crate::io::open_regular_at(&src, Path::new(leaf))?;
            let original = crate::io::open_regular_at(&dst, Path::new(leaf))?;
            if overlay.metadata()?.len() != proof.bytes || original.metadata()?.len() >= 1024 {
                return Err(invalid(
                    "private LFS Run inputs no longer match their planned overlay",
                ));
            }
            drop((overlay, original));
            src.rename(leaf, &dst, leaf)?;
            #[cfg(unix)]
            {
                dst.open(".")?.into_std().sync_all()?;
                src.open(".")?.into_std().sync_all()?;
            }
        }
        Ok((export.payload_bytes, proofs))
    }
}
