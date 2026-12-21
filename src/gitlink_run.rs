//! Exact native Gitlink source preparation shared by owned host providers.
use crate::{
    path::RepoPath,
    run_store::{RunReceipt, RunStore},
};
use std::{fs, io, path::Path};

pub struct GitlinkRunOptions<'a> {
    pub pipeline: &'a RepoPath,
    pub commit: crate::object::ObjectId,
    pub bindings: &'a [crate::materialize::GitlinkBinding],
    pub donor_bytes: u64,
    pub large_bytes: Option<u64>,
    pub scratch: Option<&'a Path>,
    pub output_bytes: Option<u64>,
}

pub fn run_native_gitlink_inputs(
    repo: &crate::repository::Repository,
    request: GitlinkRunOptions<'_>,
) -> io::Result<RunReceipt> {
    use crate::{materialize::GitlinkExportOptions, selector::Revision};
    if request.bindings.is_empty() || request.donor_bytes == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Gitlink runs require explicit local bindings and a positive donor budget",
        ));
    }
    let revision = Revision::Commit(request.commit);
    let plan = repo.pipeline_plan(&revision, request.pipeline)?;
    if plan.definition.uses_oci() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Gitlink development Runs require trusted host tasks, not OCI tasks",
        ));
    }
    let owner = &repo.info().root;
    let scratch = request.scratch.or_else(|| owner.parent()).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "provide --scratch outside the repository on the same filesystem",
        )
    })?;
    let scratch = fs::canonicalize(scratch)?;
    if scratch.starts_with(owner) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Gitlink Run scratch must be independent of the repository",
        ));
    }
    let captured = tempfile::Builder::new()
        .prefix("ravel-gitlink-capture-")
        .tempdir_in(scratch)?;
    let source = captured.path().join("source");
    // Capture and verify all source bytes before recording the Run. The
    // runtime receives a fresh private directory, never a donor checkout.
    let export = repo.materialize_bound_gitlinks_with_options(
        &revision,
        request.bindings,
        &source,
        GitlinkExportOptions {
            donor_budget: request.donor_bytes,
            large_blob_budget: request.large_bytes,
            safe_links: false,
            literal_links: false,
        },
    )?;
    if export.tree.commit != request.commit.to_string()
        || export.bindings.is_empty()
        || export.bindings.iter().any(|row| row.projected)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Gitlink capture differs from the exact complete requested source",
        ));
    }
    let mut bindings = export.bindings;
    bindings.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    let encoded = serde_json::to_vec(&bindings).map_err(io::Error::other)?;
    let mut id = blake3::Hasher::new();
    id.update(b"RAVEL\0GITLINK-RUN-INPUTS\0v1");
    id.update(&request.commit.0);
    id.update(&plan.content.0);
    id.update(&(encoded.len() as u64).to_le_bytes());
    id.update(&encoded);
    let inputs = crate::run_store::GitlinkInputs {
        identity: id.finalize().to_hex().to_string(),
        history: request.commit.to_string(),
        bindings,
    };
    let store = RunStore::open(&owner.join(".ravel"), true)?
        .with_artifact_byte_budget(request.output_bytes);
    store.run_gitlink_scope(&plan, &inputs, |into| {
        crate::io::move_directory_new(&source, into).map_err(|error| {
            if error.kind() == io::ErrorKind::CrossesDevices {
                io::Error::new(
                    error.kind(),
                    "Gitlink Run scratch must be on the same filesystem as the repository Runtime",
                )
            } else {
                error
            }
        })
    })
}
