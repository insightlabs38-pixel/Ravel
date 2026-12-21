//! Exact offline Git LFS overlays for a local development Run, not validation authority.
use crate::{
    materialize::LfsRunPath,
    object::ObjectId,
    path::RepoPath,
    pipeline::PipelinePlan,
    project::{METADATA, Project},
    repository::Repository,
    run_store::{LfsInputs, RunReceipt, RunStore},
    selector::Revision,
    snapshots::SnapshotSelector,
};
use std::{fs, io, path::Path};
use uuid::Uuid;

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
    let private = private_source(&repo.info().root, request.scratch, &plan)?;
    let source = private.path().join("source");
    let (bytes, paths) = repo.capture_lfs_run_source(
        request.commit,
        request.paths,
        request.object_store,
        &source,
        request.input_bytes,
    )?;
    start_run(
        &repo.info().root.join(".ravel"),
        &plan,
        None,
        &source,
        bytes,
        paths,
        request.output_bytes,
    )
}

pub struct ProjectLfsRunOptions<'a> {
    pub pipeline: &'a RepoPath,
    pub snapshot: ObjectId,
    pub component: &'a str,
    pub paths: &'a [RepoPath],
    pub object_store: &'a Path,
    pub input_bytes: u64,
    pub output_bytes: Option<u64>,
    pub scratch: Option<&'a Path>,
}

pub fn run_project_lfs_inputs(
    project: &Project,
    request: ProjectLfsRunOptions<'_>,
) -> io::Result<RunReceipt> {
    let snapshot = project.resolve_snapshot(&SnapshotSelector::Id(request.snapshot))?;
    let plan = project.pipeline_from_snapshot(&snapshot, request.component, request.pipeline)?;
    let root = &project.info().root;
    let private = private_source(root, request.scratch, &plan)?;
    let (bytes, paths) = project.capture_lfs_run_source(
        &snapshot,
        request.paths,
        request.object_store,
        private.path(),
        request.input_bytes,
    )?;
    start_run(
        &root.join(METADATA),
        &plan,
        Some(project.info().id),
        &private.path().join("source"),
        bytes,
        paths,
        request.output_bytes,
    )
}

fn private_source(
    owner: &Path,
    scratch: Option<&Path>,
    plan: &PipelinePlan,
) -> io::Result<tempfile::TempDir> {
    if plan.definition.uses_oci() {
        return Err(invalid(
            "LFS development Runs require trusted host tasks, not OCI tasks",
        ));
    }
    let parent = scratch
        .or_else(|| owner.parent())
        .ok_or_else(|| invalid("provide --scratch outside the source on the same filesystem"))?;
    let parent = fs::canonicalize(parent)?;
    if parent.starts_with(owner) {
        return Err(invalid("LFS Run scratch must be independent of the source"));
    }
    tempfile::Builder::new()
        .prefix("ravel-lfs-run-")
        .tempdir_in(parent)
}

fn start_run(
    metadata: &Path,
    plan: &PipelinePlan,
    project: Option<Uuid>,
    source: &Path,
    bytes: u64,
    paths: Vec<LfsRunPath>,
    output_bytes: Option<u64>,
) -> io::Result<RunReceipt> {
    // Bind the logical hydration, not the machine-specific path of the
    // approved donor. Capture has already checked every selected byte.
    let encoded = serde_json::to_vec(&paths).map_err(io::Error::other)?;
    let mut identity = blake3::Hasher::new();
    identity.update(b"RAVEL\0LFS-RUN-INPUTS\0v1");
    identity.update(&plan.history.0);
    identity.update(&plan.content.0);
    if let Some(project) = project {
        identity.update(b"project\0");
        identity.update(project.as_bytes());
    }
    identity.update(&(encoded.len() as u64).to_le_bytes());
    identity.update(&encoded);
    let scope = LfsInputs {
        identity: identity.finalize().to_hex().to_string(),
        history: plan.history.to_string(),
        project,
        bytes,
        paths,
    };
    let store = RunStore::open(metadata, true)?.with_artifact_byte_budget(output_bytes);
    store.run_lfs_scope(plan, &scope, |into| {
        crate::io::move_directory_new(source, into).map_err(|error| {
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
