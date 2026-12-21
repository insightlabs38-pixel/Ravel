//! Adopt receipt-pinned Git histories as fresh owners, never as restored authority.
use super::{GitHandoffComponent, ProjectGitHandoff, checked_target, invalid};
use crate::{
    git_exchange::{self, GitAlgorithm, GitImportOptions},
    object::{ObjectId, blob_id},
    project::{ComponentSpec, METADATA, Project, write_exchange_binding},
    project_manifest::{Component, Manifest},
    repository::{Repository, sql_error},
    snapshots::SnapshotSelector,
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io,
    path::{Path, PathBuf},
};
use uuid::Uuid;

// A native Manifest permits at most 1024 components and is bounded to 1 MiB.
// A receipt has fixed-size IDs in addition to those same names and mounts.
const RECEIPT_LIMIT: u64 = 4 << 20;

#[derive(Debug, Default)]
pub struct GitAdoptOptions {
    pub object_budget: Option<usize>,
    pub large_blob_budget: Option<u64>,
}

#[derive(Debug, Serialize)]
pub struct GitAdoption {
    pub source_receipt: String,
    pub source_project: Uuid,
    pub source_snapshot: String,
    pub complete_source_components: bool,
    pub new_project: Uuid,
    pub new_snapshot: String,
    pub components: Vec<AdoptedGitComponent>,
}

#[derive(Debug, Serialize)]
pub struct AdoptedGitComponent {
    pub name: String,
    pub repository: Uuid,
    pub git_head: String,
    pub native_commit: String,
    pub native_tree: String,
    pub exact_native_commit: bool,
}

pub fn adopt_git_handoff(
    source: &Path,
    expected: ObjectId,
    into: &Path,
    name: &str,
    options: &GitAdoptOptions,
) -> io::Result<GitAdoption> {
    ordinary_dir(source)?;
    let source = source.canonicalize()?;
    let into = checked_target(into)?;
    if into.starts_with(&source) {
        return Err(invalid(
            "Git adoption destination must be outside the handoff",
        ));
    }
    let manifest = source.join("handoff.json");
    let attrs = fs::symlink_metadata(&manifest)?;
    if !attrs.is_file() || linked(&attrs) {
        return Err(invalid("expected an ordinary Git handoff receipt file"));
    }
    let raw = crate::io::read_bounded(File::open(manifest)?, RECEIPT_LIMIT)?;
    if blob_id(&raw) != expected {
        return Err(invalid(
            "Git handoff receipt does not match its expected ID",
        ));
    }
    let receipt: ProjectGitHandoff = serde_json::from_slice(&raw).map_err(io::Error::other)?;
    validate_layout(name, &receipt)?;
    let components = source.join("components");
    ordinary_dir(&components)?;
    for component in &receipt.components {
        ordinary_dir(&source.join(&component.git_path))?;
    }

    crate::bundle::restore_new(
        &into,
        |stage| {
            let project = Project::initialize(stage, name)?;
            let area = stage.join(METADATA).join("repositories");
            fs::create_dir(&area)?;
            let mut bound = Vec::with_capacity(receipt.components.len());
            let mut adopted = Vec::with_capacity(receipt.components.len());
            let reference = "main".parse().map_err(io::Error::other)?;
            for row in &receipt.components {
                let (repo, commit) = import_component(&source, &area, row, &reference, options)?;
                let component = project.add_component(
                    &repo,
                    ComponentSpec {
                        name: row.name.clone(),
                        mount: row.mount.clone(),
                        role: "source".into(),
                        requires: vec![],
                    },
                )?;
                adopted.push(AdoptedGitComponent {
                    name: row.name.clone(),
                    repository: repo.info().id,
                    git_head: row.git_head.clone(),
                    native_commit: commit.to_string(),
                    native_tree: row.native_tree.clone(),
                    exact_native_commit: commit.to_string() == row.native_commit,
                });
                bound.push((component, repo));
            }
            let intent =
                project.prepare_unprotected_snapshot(&reference, None, &BTreeMap::new())?;
            let snapshot = project
                .resume_snapshot_with_object_budget(intent.operation, options.object_budget)?;
            project.verify_snapshot_with_object_budget(
                &SnapshotSelector::Id(snapshot.id),
                true,
                options.object_budget,
            )?;
            let adoption = GitAdoption {
                source_receipt: expected.to_string(),
                source_project: receipt.project,
                source_snapshot: receipt.snapshot,
                complete_source_components: receipt.complete_component_set,
                new_project: project.info().id,
                new_snapshot: snapshot.id.to_string(),
                components: adopted,
            };
            crate::io::publish_new(
                &stage.join(METADATA).join("GIT_ADOPTION.json"),
                &serde_json::to_vec_pretty(&adoption).map_err(io::Error::other)?,
            )?;
            let mut db = project.connection()?;
            let tx = db.transaction().map_err(sql_error)?;
            for (component, repo) in &bound {
                write_exchange_binding(&tx, component, repo, project.info().root.as_path(), &into)?;
            }
            tx.commit().map_err(sql_error)?;
            #[cfg(unix)]
            {
                File::open(&area)?.sync_all()?;
                File::open(stage.join(METADATA))?.sync_all()?;
            }
            Ok(adoption)
        },
        || crate::bundle::restore_cut("before-project-git-adoption"),
    )
}

fn validate_layout(name: &str, receipt: &ProjectGitHandoff) -> io::Result<()> {
    if receipt.schema != 1 || receipt.components.is_empty() || receipt.project.is_nil() {
        return Err(invalid("unsupported or empty Git handoff receipt"));
    }
    let _: ObjectId = receipt.snapshot.parse().map_err(io::Error::other)?;
    let mut ids = BTreeSet::new();
    let mut layout = Manifest {
        schema: 1,
        name: name.to_owned(),
        id: receipt.project,
        required_pipeline: None,
        components: Vec::with_capacity(receipt.components.len()),
    };
    for row in &receipt.components {
        if !ids.insert(row.component)
            || row.component.is_nil()
            || row.native_repository.is_nil()
            || row.git_path != format!("components/{}.git", row.component)
        {
            return Err(invalid(
                "invalid or duplicate Git handoff component location",
            ));
        }
        let algorithm: GitAlgorithm = row.git_algorithm.parse()?;
        let len = if algorithm == GitAlgorithm::Sha1 {
            40
        } else {
            64
        };
        if row.git_head.len() != len
            || !row
                .git_head
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(invalid("Git handoff Commit has the wrong object format"));
        }
        let _: ObjectId = row.native_commit.parse().map_err(io::Error::other)?;
        let _: ObjectId = row.native_tree.parse().map_err(io::Error::other)?;
        layout.components.push(Component {
            id: row.component,
            repository: row.native_repository,
            name: row.name.clone(),
            mount: row.mount.clone(),
            role: "source".into(),
            requires: vec![],
            pipeline: None,
            deployment: None,
        });
    }
    layout.normalize()
}

fn import_component(
    root: &Path,
    area: &Path,
    row: &GitHandoffComponent,
    reference: &crate::refs::BranchName,
    options: &GitAdoptOptions,
) -> io::Result<(Repository, ObjectId)> {
    let temporary = area.join("incoming");
    if temporary.exists() {
        return Err(invalid("Git handoff import staging path is occupied"));
    }
    let from: PathBuf = root.join(&row.git_path);
    let exact = git_exchange::import_exact_commit(
        &from,
        &temporary,
        &row.git_head,
        GitImportOptions {
            preserve_signed: true,
            preserve_gitlinks: true,
            preserve_encoding: true,
            preserve_device_names: true,
            compact_blobs: true,
            group_metadata: true,
            object_budget: options.object_budget,
            large_blob_budget: options.large_blob_budget,
            ..Default::default()
        },
    )?;
    if exact.algorithm != row.git_algorithm || exact.mapped_objects != row.git_objects {
        return Err(invalid(
            "imported Git object closure differs from the handoff receipt",
        ));
    }
    let incoming = Repository::open(&temporary)?;
    let commit = incoming
        .read_branch(reference)?
        .ok_or_else(|| invalid("Git handoff import has no exact native Commit"))?;
    if crate::history::load_commit(&incoming, commit)?
        .root
        .to_string()
        != row.native_tree
    {
        return Err(invalid(
            "imported native Tree differs from the handoff receipt",
        ));
    }
    let final_path = area.join(incoming.info().id.to_string());
    drop(incoming);
    fs::rename(temporary, &final_path)?;
    Ok((Repository::open(&final_path)?, commit))
}

fn ordinary_dir(path: &Path) -> io::Result<()> {
    let attrs = fs::symlink_metadata(path)?;
    if !attrs.is_dir() || linked(&attrs) {
        return Err(invalid("expected an ordinary Git handoff directory"));
    }
    Ok(())
}

fn linked(attrs: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        attrs.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    attrs.file_type().is_symlink()
}
