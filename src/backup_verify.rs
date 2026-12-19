//! Dry-run recovery checks. Inputs stay read-only; all restored state is disposable.
use crate::{
    bundle::{BundleReceipt, restore},
    project::Project,
    project_exchange::{ProjectExchangeReceipt, restore_snapshot_bundle},
    repository::Repository,
};
use std::{io, path::Path};
use tempfile::TempDir;

fn scratch(parent: Option<&Path>) -> io::Result<TempDir> {
    match parent {
        Some(parent) => tempfile::tempdir_in(parent),
        None => tempfile::tempdir(),
    }
}

pub fn verify_repository_archive(input: &Path, parent: Option<&Path>) -> io::Result<BundleReceipt> {
    let temp = scratch(parent)?;
    let destination = temp.path().join("repository");
    let receipt = restore(input, &destination)?;
    let repo = Repository::open(&destination)?;
    repo.verify(true)?;
    temp.close()?;
    Ok(receipt)
}

pub fn verify_project_archive(
    input: &Path,
    parent: Option<&Path>,
) -> io::Result<ProjectExchangeReceipt> {
    let temp = scratch(parent)?;
    let destination = temp.path().join("project");
    let reference = "recovered".parse().map_err(io::Error::other)?;
    let receipt = restore_snapshot_bundle(input, &destination, &reference)?;
    let project = Project::open(&destination)?;
    let checked = project.verify_snapshot(&receipt.snapshot.parse()?, true)?;
    if checked.snapshot != receipt.snapshot
        || checked.project != receipt.project
        || checked.snapshots != receipt.snapshots
        || checked.repositories != receipt.repositories
    {
        return Err(io::Error::other(
            "restored Project differs from its archive receipt",
        ));
    }
    temp.close()?;
    Ok(receipt)
}
