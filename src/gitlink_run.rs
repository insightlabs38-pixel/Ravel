//! Exact native Gitlink source preparation shared by owned host providers.
use crate::{
    materialize::{
        GitlinkBinding, GitlinkExportOptions, MaterializedGitlink, MaterializedGitlinks,
    },
    object::ObjectId,
    path::RepoPath,
    pipeline::PipelinePlan,
    project::{METADATA, Project, bindings},
    repository::Repository,
    run_store::{GitlinkInputs, RunReceipt, RunStore},
    selector::Revision,
    snapshots::{SnapshotSelector, bound_repository},
};
use std::{collections::BTreeMap, fs, io, path::Path};
use uuid::Uuid;

pub struct GitlinkRunOptions<'a> {
    pub pipeline: &'a RepoPath,
    pub commit: ObjectId,
    pub bindings: &'a [GitlinkBinding],
    pub donor_bytes: u64,
    pub large_bytes: Option<u64>,
    pub scratch: Option<&'a Path>,
    pub output_bytes: Option<u64>,
}

pub struct ProjectGitlinkRunOptions<'a> {
    pub pipeline: &'a RepoPath,
    pub snapshot: ObjectId,
    pub component: &'a str,
    pub bindings: &'a [GitlinkBinding],
    pub donor_bytes: u64,
    pub large_bytes: Option<u64>,
    pub scratch: Option<&'a Path>,
    pub output_bytes: Option<u64>,
}

pub fn run_native_gitlink_inputs(
    repo: &Repository,
    request: GitlinkRunOptions<'_>,
) -> io::Result<RunReceipt> {
    let revision = Revision::Commit(request.commit);
    let plan = repo.pipeline_plan(&revision, request.pipeline)?;
    let owner = &repo.info().root;
    let captured = private_source(
        owner,
        request.scratch,
        &plan,
        request.bindings,
        request.donor_bytes,
    )?;
    let source = captured.path().join("source");
    let export = repo.materialize_bound_gitlinks_with_options(
        &revision,
        request.bindings,
        &source,
        export_options(request.donor_bytes, request.large_bytes),
    )?;
    checked(&export, request.commit)?;
    execute(
        &owner.join(".ravel"),
        &source,
        &plan,
        None,
        export.bindings,
        request.output_bytes,
    )
}

pub fn run_project_gitlink_inputs(
    project: &Project,
    request: ProjectGitlinkRunOptions<'_>,
) -> io::Result<RunReceipt> {
    let selected = project.resolve_snapshot(&SnapshotSelector::Id(request.snapshot))?;
    let plan = project.pipeline_from_snapshot(&selected, request.component, request.pipeline)?;
    let root = &project.info().root;
    let private = private_source(
        root,
        request.scratch,
        &plan,
        request.bindings,
        request.donor_bytes,
    )?;
    let manifest = project.snapshot_manifest(selected.manifest)?.manifest;
    if manifest.components.len() != selected.pins.len() {
        return Err(invalid(
            "Gitlink Run source has incomplete exact Project pins",
        ));
    }
    let mut mounted: BTreeMap<Uuid, Vec<GitlinkBinding>> = BTreeMap::new();
    for item in request.bindings {
        let (component, relative) = manifest
            .components
            .iter()
            .find_map(|component| {
                item.path
                    .as_str()
                    .strip_prefix(&component.mount)
                    .and_then(|suffix| suffix.strip_prefix('/'))
                    .map(|relative| (component, relative))
            })
            .ok_or_else(|| {
                invalid("Gitlink donor path is not within an exact Project component mount")
            })?;
        mounted
            .entry(component.id)
            .or_default()
            .push(GitlinkBinding {
                path: relative.parse().map_err(io::Error::other)?,
                donor: item.donor.clone(),
            });
    }
    let source = private.path().join("source");
    fs::create_dir(&source)?;
    let local = bindings(&project.connection()?)?;
    let mut receipts = Vec::new();
    let mut remaining = request.donor_bytes;
    let mut large = request.large_bytes;
    for (component, pin) in manifest.components.iter().zip(&selected.pins) {
        if pin.component != component.id || pin.repository != component.repository {
            return Err(invalid(
                "Gitlink Run source differs from its exact Project Manifest",
            ));
        }
        let repo = bound_repository(&local, component.id, component.repository)?;
        let mount = source.join(&component.mount);
        if let Some((prefix, _)) = component.mount.rsplit_once('/') {
            fs::create_dir_all(source.join(prefix))?;
        }
        if let Some(bindings) = mounted.remove(&component.id) {
            if crate::history::load_commit(&repo, pin.commit)?.root != pin.tree {
                return Err(invalid(
                    "Gitlink Run source tree differs from its exact Snapshot pin",
                ));
            }
            let export = repo.materialize_bound_gitlinks_with_options(
                &Revision::Commit(pin.commit),
                &bindings,
                &mount,
                export_options(remaining, large),
            )?;
            checked(&export, pin.commit)?;
            remaining = remaining
                .checked_sub(export.decoded_donor_bytes)
                .ok_or_else(|| invalid("Gitlink donors exceed the combined Project byte budget"))?;
            if let Some(streamed) = export.streamed_donor_bytes {
                large = Some(large.unwrap_or(0).checked_sub(streamed).ok_or_else(|| {
                    invalid("Gitlink donors exceed the Project large Blob allowance")
                })?);
            }
            receipts.extend(export.bindings.into_iter().map(|mut row| {
                row.path = format!("{}/{}", component.mount, row.path);
                row
            }));
        } else {
            let proof = repo.verify_export_pin(pin.commit, pin.tree)?;
            repo.materialize_verified(&proof, &mount)?;
        }
    }
    if !mounted.is_empty() || receipts.is_empty() {
        return Err(invalid(
            "Gitlink captures do not cover the requested Project donor bindings",
        ));
    }
    execute(
        &root.join(METADATA),
        &source,
        &plan,
        Some(project.info().id),
        receipts,
        request.output_bytes,
    )
}

fn private_source(
    owner: &Path,
    scratch: Option<&Path>,
    plan: &PipelinePlan,
    bindings: &[GitlinkBinding],
    donor_bytes: u64,
) -> io::Result<tempfile::TempDir> {
    if bindings.is_empty() || donor_bytes == 0 {
        return Err(invalid(
            "Gitlink Runs need explicit local bindings and a positive donor budget",
        ));
    }
    if plan.definition.uses_oci() {
        return Err(invalid(
            "Gitlink development Runs require trusted host tasks, not OCI tasks",
        ));
    }
    let scratch = scratch
        .or_else(|| owner.parent())
        .ok_or_else(|| invalid("provide --scratch outside the source on the same filesystem"))?;
    let scratch = fs::canonicalize(scratch)?;
    if scratch.starts_with(owner) {
        return Err(invalid(
            "Gitlink Run scratch must be independent of the source",
        ));
    }
    tempfile::Builder::new()
        .prefix("ravel-gitlink-capture-")
        .tempdir_in(scratch)
}

fn export_options(donor_budget: u64, large_blob_budget: Option<u64>) -> GitlinkExportOptions {
    GitlinkExportOptions {
        donor_budget,
        large_blob_budget,
        safe_links: false,
        literal_links: false,
    }
}

fn checked(export: &MaterializedGitlinks, commit: ObjectId) -> io::Result<()> {
    if export.tree.commit != commit.to_string()
        || export.bindings.is_empty()
        || export.bindings.iter().any(|row| row.projected)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Gitlink capture differs from the exact complete requested source",
        ));
    }
    Ok(())
}

fn execute(
    metadata: &Path,
    source: &Path,
    plan: &PipelinePlan,
    project: Option<Uuid>,
    mut bindings: Vec<MaterializedGitlink>,
    output: Option<u64>,
) -> io::Result<RunReceipt> {
    bindings.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    let encoded = serde_json::to_vec(&bindings).map_err(io::Error::other)?;
    let mut id = blake3::Hasher::new();
    id.update(b"RAVEL\0GITLINK-RUN-INPUTS\0v1");
    id.update(&plan.history.0);
    id.update(&plan.content.0);
    if let Some(project) = project {
        id.update(b"project\0");
        id.update(project.as_bytes());
    }
    id.update(&(encoded.len() as u64).to_le_bytes());
    id.update(&encoded);
    let inputs = GitlinkInputs {
        identity: id.finalize().to_hex().to_string(),
        history: plan.history.to_string(),
        project,
        bindings,
    };
    let store = RunStore::open(metadata, true)?.with_artifact_byte_budget(output);
    store.run_gitlink_scope(plan, &inputs, |into| {
        crate::io::move_directory_new(source, into).map_err(|error| {
            if error.kind() == io::ErrorKind::CrossesDevices {
                io::Error::new(
                    error.kind(),
                    "Gitlink Run scratch must be on the Runtime filesystem",
                )
            } else {
                error
            }
        })
    })
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
