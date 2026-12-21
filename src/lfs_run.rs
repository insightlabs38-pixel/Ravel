//! Exact offline Git LFS overlays for a local development Run, not validation authority.
use crate::{
    object::ObjectId,
    path::RepoPath,
    repository::Repository,
    run_store::{LfsInputs, RunReceipt, RunStore},
    selector::Revision,
};
use std::{fs, io, path::Path};

pub struct LfsRunOptions<'a> {
    pub pipeline: &'a RepoPath,
    pub commit: ObjectId,
    pub paths: &'a [RepoPath],
    pub object_store: &'a Path,
    pub input_bytes: u64,
    pub output_bytes: Option<u64>,
    pub scratch: Option<&'a Path>,
}

pub fn run_native_lfs_inputs(
    repo: &Repository,
    request: LfsRunOptions<'_>,
) -> io::Result<RunReceipt> {
    let plan = repo.pipeline_plan(&Revision::Commit(request.commit), request.pipeline)?;
    if plan.definition.uses_oci() {
        return Err(invalid(
            "LFS development Runs require trusted host tasks, not OCI tasks",
        ));
    }
    let owner = &repo.info().root;
    let parent = request.scratch.or_else(|| owner.parent()).ok_or_else(|| {
        invalid("provide --scratch outside the repository on the same filesystem")
    })?;
    let parent = fs::canonicalize(parent)?;
    if parent.starts_with(owner) {
        return Err(invalid(
            "LFS Run scratch must be independent of the repository",
        ));
    }
    let private = tempfile::Builder::new()
        .prefix("ravel-lfs-run-")
        .tempdir_in(parent)?;
    let source = private.path().join("source");
    let (bytes, paths) = repo.capture_lfs_run_source(
        request.commit,
        request.paths,
        request.object_store,
        &source,
        request.input_bytes,
    )?;
    // Bind the logical hydration, not the machine-specific path of the
    // approved donor. Capture has already checked every selected byte.
    let encoded = serde_json::to_vec(&paths).map_err(io::Error::other)?;
    let mut identity = blake3::Hasher::new();
    identity.update(b"RAVEL\0LFS-RUN-INPUTS\0v1");
    identity.update(&request.commit.0);
    identity.update(&plan.content.0);
    identity.update(&(encoded.len() as u64).to_le_bytes());
    identity.update(&encoded);
    let scope = LfsInputs {
        identity: identity.finalize().to_hex().to_string(),
        history: request.commit.to_string(),
        bytes,
        paths,
    };
    let store = RunStore::open(&owner.join(".ravel"), true)?
        .with_artifact_byte_budget(request.output_bytes);
    store.run_lfs_scope(&plan, &scope, |into| {
        crate::io::move_directory_new(&source, into).map_err(|error| {
            if error.kind() == io::ErrorKind::CrossesDevices {
                invalid("LFS Run scratch and Runtime must be on the same filesystem")
            } else {
                error
            }
        })
    })
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
