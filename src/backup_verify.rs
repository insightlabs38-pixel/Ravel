//! Dry-run recovery checks. Inputs stay read-only; all restored state is disposable.
use crate::{
    bundle::{BundleReceipt, restore},
    project::Project,
    project_exchange::{
        ProjectArchiveBudget, ProjectExchangeReceipt, restore_archive_with_admission,
        restore_ref_delta_with_packing,
    },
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
    drop(repo);
    temp.close()?;
    Ok(receipt)
}

#[derive(Debug, serde::Serialize)]
pub struct VerifiedArchiveChain {
    pub base: BundleReceipt,
    pub increments: Vec<BundleReceipt>,
}

pub fn verify_repository_chain(
    base: &Path,
    increments: &[&Path],
    parent: Option<&Path>,
) -> io::Result<VerifiedArchiveChain> {
    if !(1..=64).contains(&increments.len()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "backup chain needs 1–64 increments",
        ));
    }
    let temp = scratch(parent)?;
    let destination = temp.path().join("repository");
    let root = restore(base, &destination)
        .map_err(|error| io::Error::new(error.kind(), format!("base archive {base:?}: {error}")))?;
    let repo = Repository::open(&destination)?;
    let mut expected = root.commit.parse().map_err(io::Error::other)?;
    let mut receipts = Vec::with_capacity(increments.len());
    for (n, input) in increments.iter().enumerate() {
        let reference = format!("archive-check-{:02}", n + 1)
            .parse()
            .map_err(io::Error::other)?;
        let receipt = repo
            .receive_bundle(input, &reference, Some(expected))
            .map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!(
                        "increment {} of {} {input:?}: {error}",
                        n + 1,
                        increments.len()
                    ),
                )
            })?;
        expected = receipt.commit.parse().map_err(io::Error::other)?;
        receipts.push(receipt);
    }
    repo.verify(true).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("final verification of restored archive chain at {expected}: {error}"),
        )
    })?;
    drop(repo);
    temp.close()?;
    Ok(VerifiedArchiveChain {
        base: root,
        increments: receipts,
    })
}

pub fn verify_project_archive(
    input: &Path,
    parent: Option<&Path>,
) -> io::Result<ProjectExchangeReceipt> {
    verify_project_archive_with_budget(input, parent, None)
}

pub fn verify_project_archive_with_budget(
    input: &Path,
    parent: Option<&Path>,
    byte_budget: Option<u64>,
) -> io::Result<ProjectExchangeReceipt> {
    verify_project_archive_with_admission(input, parent, false, false, byte_budget.into())
}

pub fn verify_packed_project_archive(
    input: &Path,
    parent: Option<&Path>,
    named_refs: bool,
    byte_budget: Option<u64>,
) -> io::Result<ProjectExchangeReceipt> {
    verify_project_archive_with_admission(input, parent, named_refs, true, byte_budget.into())
}

pub fn verify_project_archive_with_admission(
    input: &Path,
    parent: Option<&Path>,
    named_refs: bool,
    packed: bool,
    admission: ProjectArchiveBudget,
) -> io::Result<ProjectExchangeReceipt> {
    if named_refs {
        verify_project_refs(parent, admission.objects, |destination| {
            restore_archive_with_admission(input, destination, None, packed, admission)
        })
    } else {
        verify_project_snapshot(parent, admission.objects, |destination, reference| {
            restore_archive_with_admission(input, destination, Some(reference), packed, admission)
        })
    }
}

fn verify_project_snapshot(
    parent: Option<&Path>,
    object_budget: Option<usize>,
    restore: impl FnOnce(&Path, &crate::refs::BranchName) -> io::Result<ProjectExchangeReceipt>,
) -> io::Result<ProjectExchangeReceipt> {
    let temp = scratch(parent)?;
    let destination = temp.path().join("project");
    let reference = "recovered".parse().map_err(io::Error::other)?;
    let receipt = restore(&destination, &reference)?;
    let project = Project::open(&destination)?;
    let checked = project.verify_snapshot_with_object_budget(
        &receipt.snapshot.parse()?,
        true,
        object_budget,
    )?;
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

pub fn verify_project_ref_archive(
    input: &Path,
    parent: Option<&Path>,
) -> io::Result<ProjectExchangeReceipt> {
    verify_project_ref_archive_with_budget(input, parent, None)
}

pub fn verify_project_ref_archive_with_budget(
    input: &Path,
    parent: Option<&Path>,
    byte_budget: Option<u64>,
) -> io::Result<ProjectExchangeReceipt> {
    verify_project_archive_with_admission(input, parent, true, false, byte_budget.into())
}

pub fn verify_project_ref_delta(
    base: &Path,
    input: &Path,
    parent: Option<&Path>,
) -> io::Result<ProjectExchangeReceipt> {
    verify_project_ref_delta_with_budgets(base, input, parent, Default::default())
}

pub fn verify_project_ref_delta_with_budgets(
    base: &Path,
    input: &Path,
    parent: Option<&Path>,
    admission: crate::project_exchange::delta::DeltaBudgets,
) -> io::Result<ProjectExchangeReceipt> {
    verify_project_ref_delta_with_packing(base, input, parent, admission, false)
}

pub fn verify_project_ref_delta_with_packing(
    base: &Path,
    input: &Path,
    parent: Option<&Path>,
    admission: crate::project_exchange::delta::DeltaBudgets,
    packed: bool,
) -> io::Result<ProjectExchangeReceipt> {
    verify_project_refs(parent, admission.target_objects, |destination| {
        restore_ref_delta_with_packing(base, input, destination, admission, packed)
    })
}

fn verify_project_refs(
    parent: Option<&Path>,
    object_budget: Option<usize>,
    restore: impl FnOnce(&Path) -> io::Result<ProjectExchangeReceipt>,
) -> io::Result<ProjectExchangeReceipt> {
    let temp = scratch(parent)?;
    let destination = temp.path().join("project");
    let receipt = restore(&destination)?;
    let project = Project::open(&destination)?;
    let checked = project.verify_published_refs_with_object_budget(true, object_budget)?;
    if checked.refs != receipt.refs
        || checked.project != receipt.project
        || checked.snapshots != receipt.snapshots
        || checked.repositories != receipt.repositories
        || checked.objects.commits + checked.objects.trees + checked.objects.blobs
            != receipt.objects
    {
        return Err(io::Error::other(
            "restored Project refs differ from their archive receipt",
        ));
    }
    temp.close()?;
    Ok(receipt)
}
