//! Compare a fresh, explicitly authorized Build against an offline release.
use super::*;
use crate::{artifacts::ArtifactEntry, path::RepoPath, run_store::RunReceipt};

pub struct ArchiveRebuild<'a> {
    pub component: &'a str,
    pub pipeline_path: &'a RepoPath,
    pub docker: bool,
    pub artifact_budget: Option<u64>,
    pub output_budget: Option<u64>,
    pub source_budget: ReleaseSourceBudget,
    /// Maximum number of detailed path rows across all services; counts remain exact.
    pub max_output_differences: usize,
}

#[derive(Debug, Serialize)]
pub struct ArchiveRebuiltService {
    pub service: String,
    pub task: String,
    pub expected_artifact: String,
    pub rebuilt_artifact: Option<String>,
    pub matches: bool,
    /// None means the task did not produce a checked artifact.
    pub output_comparison: Option<ArchiveOutputComparison>,
}

#[derive(Debug, Default, Serialize)]
pub struct ArchiveOutputComparison {
    pub differences: usize,
    pub omitted: usize,
    pub files: Vec<ArchiveOutputDifference>,
}

#[derive(Debug, Serialize)]
pub struct ArchiveOutputDifference {
    pub path: String,
    pub change: &'static str,
    pub before: Option<ArchiveOutputIdentity>,
    pub after: Option<ArchiveOutputIdentity>,
}

#[derive(Debug, Serialize)]
pub struct ArchiveOutputIdentity {
    pub bytes: u64,
    pub mode: u8,
    pub blob: String,
}

fn compare_output_manifests(
    previous: &[ArtifactEntry],
    current: &[ArtifactEntry],
    remaining: &mut usize,
) -> ArchiveOutputComparison {
    let mut previous = previous.iter().peekable();
    let mut current = current.iter().peekable();
    let mut comparison = ArchiveOutputComparison::default();
    loop {
        use std::cmp::Ordering;
        let (before, after) = match (previous.peek(), current.peek()) {
            (None, None) => break,
            (Some(_), None) => (previous.next(), None),
            (None, Some(_)) => (None, current.next()),
            (Some(a), Some(b)) => match a.path.cmp(&b.path) {
                Ordering::Less => (previous.next(), None),
                Ordering::Greater => (None, current.next()),
                Ordering::Equal => (previous.next(), current.next()),
            },
        };
        let change = match (before, after) {
            (None, Some(_)) => "added",
            (Some(_), None) => "removed",
            (Some(a), Some(b)) => {
                match (a.blob != b.blob || a.bytes != b.bytes, a.mode != b.mode) {
                    (true, true) => "content_and_mode",
                    (true, false) => "content",
                    (false, true) => "mode",
                    (false, false) => continue,
                }
            }
            _ => unreachable!("a merge iteration always advances a checked entry"),
        };
        comparison.differences += 1;
        if *remaining == 0 {
            comparison.omitted += 1;
            continue;
        }
        *remaining -= 1;
        let anchor = |entry: &ArtifactEntry| ArchiveOutputIdentity {
            bytes: entry.bytes,
            mode: entry.mode,
            blob: entry.blob.clone(),
        };
        comparison.files.push(ArchiveOutputDifference {
            path: before.or(after).expect("changed path").path.clone(),
            change,
            before: before.map(anchor),
            after: after.map(anchor),
        });
    }
    comparison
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
            || outputs.insert(task, artifact).is_some()
        {
            return invalid("rebuilt artifact receipts disagreed");
        }
    }
    let expected: BTreeMap<_, _> = manifest
        .artifacts
        .iter()
        .map(|a| (a.id.as_str(), a))
        .collect();
    let mut remaining = spec.max_output_differences;
    let services = manifest
        .evidence
        .services
        .into_iter()
        .map(|service| {
            let archived = expected.get(service.artifact.as_str()).ok_or_else(|| {
                io::Error::other("archived release service lost its checked manifest")
            })?;
            let rebuilt = outputs.get(&service.task);
            let matches = rebuilt.is_some_and(|observed| observed.id == archived.id);
            let output_comparison = rebuilt.map(|observed| {
                if matches {
                    ArchiveOutputComparison::default()
                } else {
                    compare_output_manifests(&archived.entries, &observed.entries, &mut remaining)
                }
            });
            Ok(ArchiveRebuiltService {
                service: service.name,
                task: service.task,
                expected_artifact: service.artifact,
                rebuilt_artifact: rebuilt.map(|observed| observed.id.clone()),
                matches,
                output_comparison,
            })
        })
        .collect::<io::Result<Vec<_>>>()?;
    let matches = rebuilt.state == "succeeded" && services.iter().all(|service| service.matches);
    Ok(ArchiveRebuildReceipt {
        archive,
        rebuilt,
        services,
        matches,
        publication_eligible: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_diff_distinguishes_content_modes_and_globally_bounded_rows() {
        let row = |path: &str, mode, blob: &str| ArtifactEntry {
            path: path.to_owned(),
            mode,
            bytes: 1,
            blob: blob.to_owned(),
        };
        let archived = [
            row("changed", 1, "old"),
            row("gone", 1, "old"),
            row("mode", 1, "same"),
            row("unchanged", 1, "same"),
        ];
        let rebuilt = [
            row("added", 1, "new"),
            row("changed", 2, "new"),
            row("mode", 2, "same"),
            row("unchanged", 1, "same"),
        ];
        let mut remaining = 3;
        let diff = compare_output_manifests(&archived, &rebuilt, &mut remaining);
        assert_eq!((diff.differences, diff.omitted, remaining), (4, 1, 0));
        assert_eq!(
            diff.files
                .iter()
                .map(|f| (f.path.as_str(), f.change))
                .collect::<Vec<_>>(),
            [
                ("added", "added"),
                ("changed", "content_and_mode"),
                ("gone", "removed")
            ]
        );
        let summary = compare_output_manifests(&rebuilt, &archived, &mut remaining);
        assert_eq!((summary.differences, summary.omitted), (4, 4));
        assert!(summary.files.is_empty());
    }
}
