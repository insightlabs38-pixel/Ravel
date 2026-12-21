//! Adopt receipt-pinned Git histories as fresh owners, never as restored authority.
use super::{GitHandoffComponent, ProjectGitHandoff, checked_target, invalid};
use crate::{
    git_exchange::{self, GitAlgorithm, GitImportOptions},
    object::{ObjectId, blob_id},
    project::{METADATA, Project, write_binding, write_exchange_binding},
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
    pub dependency_edges: usize,
    pub omitted_dependency_edges: usize,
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
    pub omitted_source_dependencies: Vec<Uuid>,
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
    let source_layout = validate_layout(name, &receipt)?;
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
            let mut repositories = BTreeMap::new();
            let mut adopted = Vec::with_capacity(receipt.components.len());
            let reference = "main".parse().map_err(io::Error::other)?;
            let new_ids: BTreeMap<_, _> = receipt
                .components
                .iter()
                .map(|row| (row.component, Uuid::new_v4()))
                .collect();
            let mut omitted_dependency_edges = 0;
            for row in &receipt.components {
                let (repo, commit) = import_component(&source, &area, row, &reference, options)?;
                let omitted_source_dependencies: Vec<_> = row
                    .requires
                    .iter()
                    .copied()
                    .filter(|old| !new_ids.contains_key(old))
                    .collect();
                omitted_dependency_edges += omitted_source_dependencies.len();
                adopted.push(AdoptedGitComponent {
                    name: row.name.clone(),
                    repository: repo.info().id,
                    git_head: row.git_head.clone(),
                    native_commit: commit.to_string(),
                    native_tree: row.native_tree.clone(),
                    exact_native_commit: commit.to_string() == row.native_commit,
                    omitted_source_dependencies,
                });
                repositories.insert(new_ids[&row.component], repo);
            }
            let mut layout = source_layout;
            layout.id = project.info().id;
            let mut dependency_edges = 0;
            for component in &mut layout.components {
                component.id = new_ids[&component.id];
                component.repository = repositories[&component.id].info().id;
                for edge in &mut component.requires {
                    *edge = new_ids[edge];
                }
                dependency_edges += component.requires.len();
            }
            let live = project.manifest()?;
            let final_layout = project.apply_manifest(live.id, layout)?.manifest;
            {
                let mut db = project.connection()?;
                let tx = db.transaction().map_err(sql_error)?;
                for component in &final_layout.components {
                    write_binding(&tx, component, &repositories[&component.id])?;
                }
                tx.commit().map_err(sql_error)?;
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
                dependency_edges,
                omitted_dependency_edges,
                components: adopted,
            };
            crate::io::publish_new(
                &stage.join(METADATA).join("GIT_ADOPTION.json"),
                &serde_json::to_vec_pretty(&adoption).map_err(io::Error::other)?,
            )?;
            let mut db = project.connection()?;
            let tx = db.transaction().map_err(sql_error)?;
            for component in &final_layout.components {
                write_exchange_binding(
                    &tx,
                    component,
                    &repositories[&component.id],
                    project.info().root.as_path(),
                    &into,
                )?;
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

fn validate_layout(name: &str, receipt: &ProjectGitHandoff) -> io::Result<Manifest> {
    if !matches!(receipt.schema, 1 | 2) || receipt.components.is_empty() || receipt.project.is_nil()
    {
        return Err(invalid("unsupported or empty Git handoff receipt"));
    }
    let _: ObjectId = receipt.snapshot.parse().map_err(io::Error::other)?;
    let ids: BTreeSet<_> = receipt.components.iter().map(|row| row.component).collect();
    if ids.len() != receipt.components.len() {
        return Err(invalid("Git handoff has duplicate component identities"));
    }
    let mut layout = Manifest {
        schema: 1,
        name: name.to_owned(),
        id: receipt.project,
        required_pipeline: None,
        components: Vec::with_capacity(receipt.components.len()),
    };
    for row in &receipt.components {
        if row.component.is_nil()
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
        let unique: BTreeSet<_> = row.requires.iter().copied().collect();
        if (receipt.schema == 1 && (row.role.is_some() || !unique.is_empty()))
            || (receipt.schema == 2 && row.role.is_none())
            || unique.len() != row.requires.len()
            || unique.contains(&row.component)
            || unique.contains(&Uuid::nil())
            || (receipt.complete_component_set && !unique.is_subset(&ids))
        {
            return Err(invalid("Git handoff has inconsistent dependency topology"));
        }
        layout.components.push(Component {
            id: row.component,
            repository: row.native_repository,
            name: row.name.clone(),
            mount: row.mount.clone(),
            role: row.role.clone().unwrap_or_else(|| "source".into()),
            requires: unique.intersection(&ids).copied().collect(),
            pipeline: None,
            deployment: None,
        });
    }
    layout.normalize()?;
    Ok(layout)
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

#[cfg(test)]
mod layout_tests {
    use super::*;

    fn fields(id: Uuid, other: Uuid, name: &str) -> GitHandoffComponent {
        GitHandoffComponent {
            name: name.into(),
            component: id,
            native_repository: Uuid::new_v4(),
            mount: name.into(),
            role: Some("source".into()),
            requires: vec![other],
            native_commit: "f".repeat(64),
            native_tree: "f".repeat(64),
            git_path: format!("components/{id}.git"),
            git_head: "f".repeat(40),
            git_algorithm: "sha1".into(),
            git_objects: 1,
        }
    }

    #[test]
    fn complete_topology_rejects_missing_edges_cycles_and_duplicate_edges() {
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let mut receipt = ProjectGitHandoff {
            schema: 2,
            project: Uuid::new_v4(),
            snapshot: "f".repeat(64),
            complete_component_set: true,
            components: vec![fields(a, b, "app"), fields(b, a, "lib")],
        };
        assert!(validate_layout("demo", &receipt).is_err());
        receipt.components[1].requires.clear();
        assert!(validate_layout("demo", &receipt).is_ok());
        receipt.components[0].requires.push(b);
        assert!(validate_layout("demo", &receipt).is_err());
        receipt.components[0].requires.pop();
        receipt.components.pop();
        assert!(validate_layout("demo", &receipt).is_err());
        receipt.complete_component_set = false;
        let partial = validate_layout("demo", &receipt).unwrap();
        assert!(partial.components[0].requires.is_empty());
    }
}
