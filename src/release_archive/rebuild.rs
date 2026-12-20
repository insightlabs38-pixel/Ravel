//! Compare a fresh, explicitly authorized Build against an offline release.
use super::*;
use crate::{path::RepoPath, run_store::RunReceipt};

pub struct ArchiveRebuild<'a> {
    pub component: &'a str,
    pub pipeline_path: &'a RepoPath,
    pub docker: bool,
    pub artifact_budget: Option<u64>,
    pub output_budget: Option<u64>,
    pub source_budget: ReleaseSourceBudget,
}

#[derive(Debug, Serialize)]
pub struct ArchiveRebuiltService {
    pub service: String,
    pub task: String,
    pub expected_artifact: String,
    pub rebuilt_artifact: Option<String>,
    pub matches: bool,
}

#[derive(Debug, Serialize)]
pub struct ArchiveRebuildReceipt {
    pub archive: ReleaseArchiveReceipt,
    pub rebuilt: RunReceipt,
    pub services: Vec<ArchiveRebuiltService>,
    pub matches: bool,
    pub publication_eligible: bool,
}

/// Executes archived source on the caller-selected trusted local provider.
/// The caller must explicitly authorize this; an archive ID is not trust.
pub fn rebuild_static_generation_archive(
    path: &Path,
    expected: ObjectId,
    spec: ArchiveRebuild<'_>,
) -> io::Result<ArchiveRebuildReceipt> {
    platform()?;
    #[cfg(windows)]
    if spec.docker {
        return invalid("Windows archive rebuild supports only trusted serial native tasks");
    }
    let root = fs::canonicalize(path)?;
    let cap = Dir::open_ambient_dir(&root, ambient_authority())?;
    let (manifest, archive) = read_archive(
        &cap,
        Some(expected),
        spec.artifact_budget,
        spec.source_budget,
    )?;
    if manifest.pipeline.uses_oci() != spec.docker {
        return invalid("the approved provider differs from the archived pipeline");
    }
    if manifest.body_bank {
        bank::verify(&cap, &manifest.artifacts)?;
    } else {
        verify_artifacts(&cap, &manifest.artifacts)?;
    }
    let scratch = tempfile::Builder::new()
        .prefix(".ravel-archive-rebuild-")
        .tempdir()?;
    let source = scratch.path().join("source");
    let archive =
        verify_archive_source(&cap, &manifest, archive, Some(&source), spec.source_budget)?;
    let project = Project::open(&source)?;
    let anchor = SnapshotSelector::Id(archive.snapshot.parse().map_err(io::Error::other)?);
    let plan = project.pipeline_plan(&anchor, spec.component, spec.pipeline_path)?;
    if plan.history.to_string() != archive.snapshot
        || plan.content.to_string() != archive.content
        || plan.pipeline.to_string() != manifest.evidence.pipeline
        || plan.config.to_string() != manifest.evidence.config
        || plan.definition != manifest.pipeline
    {
        return invalid("selected pipeline does not match the exact archived build inputs");
    }
    let ledger = scratch.path().join("ledger");
    fs::create_dir(&ledger)?;
    let store = RunStore::open(&ledger, true)?.with_artifact_byte_budget(spec.output_budget);
    let rebuilt = store.run_archive_rebuild(&plan, expected, |into| {
        project.materialize_snapshot(&anchor, into).map(|_| ())
    })?;
    if rebuilt.full_coverage
        || rebuilt.id == archive.run
        || rebuilt.history != archive.snapshot
        || rebuilt.content != archive.content
        || rebuilt.pipeline != manifest.evidence.pipeline
        || rebuilt.config != manifest.evidence.config
        || rebuilt
            .impact
            .as_ref()
            .and_then(|scope| scope.get("archive_rebuild"))
            .and_then(serde_json::Value::as_str)
            != Some(archive.id.as_str())
    {
        return invalid(
            "archive rebuild must have a fresh non-authoritative Run with the exact inputs",
        );
    }
    let mut outputs = BTreeMap::new();
    let mut verified = BTreeSet::new();
    for (task, artifact) in store.run_artifacts(rebuilt.id)? {
        let id = artifact.id.parse().map_err(io::Error::other)?;
        if (verified.insert(id) && store.verify_artifact(id)? != artifact)
            || outputs.insert(task, artifact.id).is_some()
        {
            return invalid("rebuilt artifact receipts disagreed");
        }
    }
    let services: Vec<_> = manifest
        .evidence
        .services
        .into_iter()
        .map(|service| {
            let rebuilt_artifact = outputs.get(&service.task).cloned();
            let matches = rebuilt_artifact.as_deref() == Some(&service.artifact);
            ArchiveRebuiltService {
                service: service.name,
                task: service.task,
                expected_artifact: service.artifact,
                rebuilt_artifact,
                matches,
            }
        })
        .collect();
    let matches = rebuilt.state == "succeeded" && services.iter().all(|service| service.matches);
    Ok(ArchiveRebuildReceipt {
        archive,
        rebuilt,
        services,
        matches,
        publication_eligible: false,
    })
}
