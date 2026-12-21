//! Compare a fresh, explicitly authorized Build against an offline release.
use super::*;
use crate::{artifacts::ArtifactEntry, path::RepoPath, run_store::RunReceipt};

pub struct ArchiveRebuild<'a> {
    pub location: Option<(&'a str, &'a RepoPath)>,
    pub services: &'a [String],
    pub docker: bool,
    pub artifact_budget: Option<u64>,
    pub output_budget: Option<u64>,
    pub source_budget: ReleaseSourceBudget,
    pub packed_source: bool,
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
pub struct ArchivePipelineLocation {
    pub component: String,
    pub path: String,
    /// Discovery proves a matching tracked file, not the Run's original path.
    pub selection: &'static str,
}

#[derive(Debug, Serialize)]
pub struct ArchiveRebuildPlan {
    pub archive: ReleaseArchiveReceipt,
    pub location: ArchivePipelineLocation,
    pub provider: &'static str,
    pub prerequisites: Vec<ArchiveTaskPrerequisite>,
    /// Provider support on this platform, not an installed-tool check.
    pub execution_supported_on_platform: bool,
    pub selected_services: Vec<String>,
    pub publication_eligible: bool,
}

#[derive(Debug, Serialize)]
pub struct ArchiveTaskPrerequisite {
    pub task: String,
    pub program: String,
    pub needs: Vec<String>,
    pub image: Option<String>,
    pub directory: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ArchiveSourceProjection {
    pub input_view: String,
    pub declared_paths: Vec<String>,
    pub source_bytes: u64,
}

#[derive(Debug, Serialize)]
pub struct ArchiveRebuildReceipt {
    pub archive: ReleaseArchiveReceipt,
    pub location: ArchivePipelineLocation,
    pub rebuilt: RunReceipt,
    pub services: Vec<ArchiveRebuiltService>,
    pub selected_services: Vec<String>,
    /// The whole archive was verified; only the execution capture was projected.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_projection: Option<ArchiveSourceProjection>,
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
    if spec.docker || !spec.services.is_empty() {
        return invalid(
            "Windows archive execution supports only trusted serial native tasks; inspect with --plan",
        );
    }
    let CheckedBuild {
        scratch,
        project,
        anchor,
        plan,
        manifest,
        archive,
        location,
        chosen,
        selection,
    } = checked_build(
        path,
        expected,
        spec.location,
        spec.services,
        ReleaseArchiveVerification {
            artifact_budget: spec.artifact_budget,
            source_budget: spec.source_budget,
            packed_source: spec.packed_source,
        },
        Some(spec.docker),
    )?;
    let ledger = scratch.path().join("ledger");
    fs::create_dir(&ledger)?;
    let store = RunStore::open(&ledger, true)?.with_artifact_byte_budget(spec.output_budget);
    #[cfg(unix)]
    let (projection, source_projection) =
        capture_declared_source(&project, &plan, selection.as_ref())
            .map_or((None, None), |(capture, receipt)| {
                (Some(capture), Some(receipt))
            });
    #[cfg(not(unix))]
    let source_projection = None;
    let rebuilt = store.run_archive_rebuild(&plan, expected, selection.as_ref(), |into| {
        #[cfg(unix)]
        if let Some(capture) = projection {
            return project.materialize_scoped_project_inputs(capture, into);
        }
        project.materialize_snapshot(&anchor, into).map(|_| ())
    })?;
    let expected_selection = selection
        .as_ref()
        .map(serde_json::to_value)
        .transpose()
        .map_err(io::Error::other)?;
    let reported_selection = rebuilt
        .impact
        .as_ref()
        .and_then(|scope| scope.get("archived_task_selection"));
    if reported_selection != expected_selection.as_ref()
        || rebuilt.full_coverage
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
        .filter(|service| chosen.contains(&service.name))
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
        location,
        rebuilt,
        services,
        selected_services: chosen.into_iter().collect(),
        source_projection,
        matches,
        publication_eligible: false,
    })
}

/// Isolated deterministic host tasks already receive only their declared
/// files/directories before dependency overlays. A common capture can be the
/// union of those inputs without widening or narrowing any admitted task.
#[cfg(unix)]
fn capture_declared_source(
    project: &Project,
    plan: &crate::pipeline::PipelinePlan,
    selection: Option<&crate::impact::Impact>,
) -> Option<(
    crate::project_projection::ProjectInputs,
    ArchiveSourceProjection,
)> {
    if plan.definition.isolated_jobs.is_none() || plan.definition.uses_oci() {
        return None;
    }
    let selected: Option<BTreeSet<&str>> = selection.map(|impact| {
        impact
            .tasks
            .iter()
            .filter(|task| task.selected)
            .map(|task| task.name.as_str())
            .collect()
    });
    let mut paths = BTreeSet::new();
    for task in &plan.definition.tasks {
        if selected
            .as_ref()
            .is_some_and(|names| !names.contains(task.name.as_str()))
        {
            continue;
        }
        if !task.deterministic_host_cache || task.inputs.is_empty() {
            return None;
        }
        for input in &task.inputs {
            let path = task
                .directory
                .as_ref()
                .map_or_else(|| input.clone(), |dir| format!("{dir}/{input}"));
            paths.insert(path.parse::<RepoPath>().ok()?);
        }
    }
    if !(1..=128).contains(&paths.len()) {
        return None;
    }
    let paths: Vec<_> = paths.into_iter().collect();
    // Missing or unsupported selections retain ordinary capture and its
    // existing independent-task diagnostics. Archive verification already
    // completed before this optimization; no partial proof grants authority.
    let capture = project.scoped_project_inputs(plan.history, &paths).ok()?;
    let mut remaining = u64::MAX;
    capture.admit_source_bytes(&mut remaining).ok()?;
    let receipt = ArchiveSourceProjection {
        input_view: capture.identity.to_string(),
        declared_paths: paths.iter().map(|path| path.as_str().to_owned()).collect(),
        source_bytes: u64::MAX - remaining,
    };
    Some((capture, receipt))
}

/// Verify archived inputs and report prerequisites without starting a Run,
/// checking availability by executing commands, or publishing any state.
pub fn plan_static_generation_rebuild(
    path: &Path,
    expected: ObjectId,
    location: Option<(&str, &RepoPath)>,
    services: &[String],
    artifact_budget: Option<u64>,
    source_budget: ReleaseSourceBudget,
) -> io::Result<ArchiveRebuildPlan> {
    plan_static_generation_rebuild_profile(
        path,
        expected,
        location,
        services,
        ReleaseArchiveVerification {
            artifact_budget,
            source_budget,
            packed_source: false,
        },
    )
}

pub fn plan_static_generation_rebuild_profile(
    path: &Path,
    expected: ObjectId,
    location: Option<(&str, &RepoPath)>,
    services: &[String],
    verification: ReleaseArchiveVerification,
) -> io::Result<ArchiveRebuildPlan> {
    let checked = checked_build(path, expected, location, services, verification, None)?;
    let task_set = checked.selection.as_ref().map(|impact| {
        impact
            .tasks
            .iter()
            .filter(|task| task.selected)
            .map(|task| task.name.as_str())
            .collect::<BTreeSet<_>>()
    });
    let execution_supported_on_platform = cfg!(unix)
        || (!checked.plan.definition.uses_oci() && checked.plan.definition.isolated_jobs.is_none());
    let provider = if checked.plan.definition.uses_oci() {
        "pinned_oci"
    } else {
        "trusted_host"
    };
    let mut tasks: BTreeMap<_, _> = checked
        .plan
        .definition
        .tasks
        .into_iter()
        .map(|task| (task.name.clone(), task))
        .collect();
    let prerequisites = checked
        .plan
        .order
        .iter()
        .filter(|name| {
            task_set
                .as_ref()
                .is_none_or(|set| set.contains(name.as_str()))
        })
        .map(|name| {
            let task = tasks
                .remove(name)
                .ok_or_else(|| io::Error::other("archive plan lost a task"))?;
            let program = task
                .argv
                .into_iter()
                .next()
                .ok_or_else(|| io::Error::other("archived task does not name an executable"))?;
            Ok(ArchiveTaskPrerequisite {
                task: task.name,
                program,
                needs: task.needs,
                image: task.image,
                directory: task.directory,
            })
        })
        .collect::<io::Result<_>>()?;
    Ok(ArchiveRebuildPlan {
        archive: checked.archive,
        location: checked.location,
        provider,
        prerequisites,
        execution_supported_on_platform,
        selected_services: checked.chosen.into_iter().collect(),
        publication_eligible: false,
    })
}

fn select_archived_services(
    manifest: &Archive,
    picks: &[String],
) -> io::Result<(BTreeSet<String>, Option<crate::impact::Impact>)> {
    let by_service: BTreeMap<_, _> = manifest
        .evidence
        .services
        .iter()
        .map(|row| (row.name.as_str(), row.task.as_str()))
        .collect();
    if picks.is_empty() {
        return Ok((
            by_service.keys().map(|key| (*key).to_owned()).collect(),
            None,
        ));
    }
    if manifest.pipeline.isolated_jobs.is_none() {
        return invalid("selective archive rebuild requires isolated Pipeline task checkouts");
    }
    let selected: BTreeSet<_> = picks.iter().cloned().collect();
    if selected.len() != picks.len() {
        return invalid("archive rebuild repeats a selected service");
    }
    let roots = picks
        .iter()
        .map(|name| {
            by_service.get(name.as_str()).copied().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("archived release does not contain service {name:?}"),
                )
            })
        })
        .collect::<io::Result<Vec<_>>>()?;
    let impact = crate::impact::required_tasks(
        &manifest.pipeline,
        manifest.evidence.snapshot.clone(),
        manifest.evidence.pipeline.clone(),
        roots,
        "selected_archived_service_dependency",
        "outside_selected_archive_services",
    )?;
    Ok((selected, Some(impact)))
}

struct CheckedBuild {
    scratch: tempfile::TempDir,
    project: Project,
    anchor: SnapshotSelector,
    plan: crate::pipeline::PipelinePlan,
    manifest: Archive,
    archive: ReleaseArchiveReceipt,
    location: ArchivePipelineLocation,
    chosen: BTreeSet<String>,
    selection: Option<crate::impact::Impact>,
}

fn checked_build(
    path: &Path,
    expected: ObjectId,
    location: Option<(&str, &RepoPath)>,
    services: &[String],
    verification: ReleaseArchiveVerification,
    approved_docker: Option<bool>,
) -> io::Result<CheckedBuild> {
    let ReleaseArchiveVerification {
        artifact_budget,
        source_budget,
        packed_source,
    } = verification;
    platform()?;
    let root = fs::canonicalize(path)?;
    let cap = Dir::open_ambient_dir(&root, ambient_authority())?;
    let (manifest, archive) = read_archive(&cap, Some(expected), artifact_budget, source_budget)?;
    if approved_docker.is_some_and(|docker| manifest.pipeline.uses_oci() != docker) {
        return invalid("the approved provider differs from the archived pipeline");
    }
    let (chosen, selection) = select_archived_services(&manifest, services)?;
    if manifest.body_bank {
        bank::verify(&cap, &manifest.artifacts)?;
    } else {
        verify_artifacts(&cap, &manifest.artifacts)?;
    }
    let scratch = tempfile::Builder::new()
        .prefix(".ravel-archive-rebuild-")
        .tempdir()?;
    let source = scratch.path().join("source");
    let archive = verify_archive_source(
        &cap,
        &manifest,
        archive,
        Some(&source),
        source_budget,
        packed_source,
    )?;
    let project = Project::open(&source)?;
    let anchor = SnapshotSelector::Id(archive.snapshot.parse().map_err(io::Error::other)?);
    let (component, path, location_selection) = match location {
        Some((component, path)) => (component.to_owned(), path.clone(), "explicit"),
        None => {
            let config = manifest.evidence.config.parse().map_err(io::Error::other)?;
            let (component, path) = find_exact_config(&project, &anchor, config)?;
            (component, path, "discovered_by_exact_config_blob")
        }
    };
    let plan = project.pipeline_plan(&anchor, &component, &path)?;
    if plan.history.to_string() != archive.snapshot
        || plan.content.to_string() != archive.content
        || plan.pipeline.to_string() != manifest.evidence.pipeline
        || plan.config.to_string() != manifest.evidence.config
        || plan.definition != manifest.pipeline
    {
        return invalid("selected pipeline does not match the exact archived build inputs");
    }
    let location = ArchivePipelineLocation {
        component,
        path: path.as_str().to_owned(),
        selection: location_selection,
    };
    Ok(CheckedBuild {
        scratch,
        project,
        anchor,
        plan,
        manifest,
        archive,
        location,
        chosen,
        selection,
    })
}

fn find_exact_config(
    project: &Project,
    anchor: &SnapshotSelector,
    config: ObjectId,
) -> io::Result<(String, RepoPath)> {
    use crate::format::{Kind, MetadataObject, Mode};
    let snapshot = project.resolve_snapshot(anchor)?;
    let manifest = project.snapshot_manifest(snapshot.manifest)?;
    let mut components = manifest.manifest.components;
    components.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    let local = crate::project::bindings(&project.connection()?)?;
    let pins: BTreeMap<_, _> = snapshot
        .pins
        .iter()
        .map(|pin| (pin.component, pin))
        .collect();
    for owner in components {
        let pin = pins
            .get(&owner.id)
            .ok_or_else(|| io::Error::other("archive component is not pinned"))?;
        let repo = crate::snapshots::bound_repository(&local, owner.id, pin.repository)?;
        if crate::history::load_commit(&repo, pin.commit)?.root != pin.tree {
            return invalid("archive component tree differs from its exact Snapshot");
        }
        let ordinary_tree = |id| match repo.pool().get_metadata(id, Kind::Tree)? {
            MetadataObject::Tree(entries) => Ok(entries.into_iter()),
            _ => invalid("archive config search expected an exact Tree"),
        };
        // Store only active iterators, not a string per pending sibling.
        // Shared Tree bodies can be searched once per verified owner.
        let mut seen = BTreeSet::from([pin.tree]);
        let mut prefix = String::new();
        let mut pending = vec![(0, ordinary_tree(pin.tree)?)];
        while let Some((length, entries)) = pending.last_mut() {
            prefix.truncate(*length);
            let Some(entry) = entries.next() else {
                pending.pop();
                continue;
            };
            let mode = entry.mode;
            if mode == Mode::Directory {
                if !seen.insert(entry.child) {
                    continue;
                }
            } else if !matches!(mode, Mode::File | Mode::Executable) || entry.child != config {
                continue;
            }
            let name = std::str::from_utf8(&entry.name).map_err(io::Error::other)?;
            prefix.push_str(name);
            if mode == Mode::Directory {
                prefix.push('/');
                pending.push((prefix.len(), ordinary_tree(entry.child)?));
            } else if let Ok(path) = prefix.parse() {
                return Ok((owner.name, path));
            }
        }
    }
    invalid("archived pipeline config Blob has no ordinary path in the exact source")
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
