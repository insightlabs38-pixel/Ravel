//! Compare two independently pinned static release inventories without
//! opening their source capsule or output bodies.
use super::{Archive, ReleaseArchiveReceipt, read_archive_manifest_with};
use crate::{
    artifacts::{Artifact, ArtifactEntry},
    object::ObjectId,
    project_release::{ReleasePlan, ReleaseServiceChange, compare_plans},
};
use cap_std::{ambient_authority, fs::Dir};
use serde::Serialize;
use std::{collections::BTreeMap, io, path::Path};
use uuid::Uuid;

#[derive(Debug, Serialize)]
pub struct ReleaseArchiveEndpoint {
    pub archive: String,
    pub release: String,
    pub snapshot: String,
    pub content: String,
    pub generation: Uuid,
    pub run: Uuid,
}

#[derive(Debug, Serialize)]
pub struct ReleaseArchiveComparison {
    pub project: Uuid,
    pub before: ReleaseArchiveEndpoint,
    pub after: ReleaseArchiveEndpoint,
    pub source_content_changed: bool,
    pub pipeline_changed: bool,
    pub pipeline_config_changed: bool,
    pub services: Vec<ReleaseServiceChange>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service_output: Option<ReleaseArchiveServiceOutput>,
    pub source_verified: bool,
    pub artifact_bodies_verified: bool,
}

#[derive(Debug, Serialize)]
pub struct ReleaseArchiveServiceOutput {
    pub service: String,
    pub changes: Vec<ReleaseArchiveFileChange>,
}

#[derive(Debug, Serialize)]
pub struct ReleaseArchiveFileChange {
    pub path: String,
    pub changed: Vec<&'static str>,
    pub before: Option<ArtifactEntry>,
    pub after: Option<ArtifactEntry>,
}

/// Compare checked manifest evidence of two releases from the same Project.
/// The caller independently supplies both exact identities. This operation
/// does not infer ancestry or verify physical payloads.
pub fn compare_release_archives(
    before: &Path,
    expect_before: ObjectId,
    after: &Path,
    expect_after: ObjectId,
    service: Option<&str>,
) -> io::Result<ReleaseArchiveComparison> {
    let read = |path: &Path, expected: ObjectId| {
        let cap = Dir::open_ambient_dir(path, ambient_authority())?;
        // This is a metadata-only operation even on a host unable to
        // materialize executable modes from the older directory layout.
        let (archive, receipt, _) = read_archive_manifest_with(&cap, Some(expected), |manifest| {
            manifest.validate_inventory(Some(u64::MAX), u64::MAX, false)
        })?;
        Ok::<_, io::Error>((archive, receipt))
    };
    compare_checked(
        read(before, expect_before)?,
        read(after, expect_after)?,
        service,
    )
}

#[cfg(feature = "s3")]
pub(crate) fn compare_wire_release_archives(
    before: (&str, ObjectId),
    after: (&str, ObjectId),
    service: Option<&str>,
) -> io::Result<ReleaseArchiveComparison> {
    let read = |(manifest, expected): (&str, ObjectId)| {
        let (archive, receipt, _) = super::read_wire_archive_with(manifest, expected, |archive| {
            archive.validate_inventory(Some(u64::MAX), u64::MAX, false)
        })?;
        Ok::<_, io::Error>((archive, receipt))
    };
    compare_checked(read(before)?, read(after)?, service)
}

fn endpoint(receipt: ReleaseArchiveReceipt) -> ReleaseArchiveEndpoint {
    ReleaseArchiveEndpoint {
        archive: receipt.id,
        release: receipt.release,
        snapshot: receipt.snapshot,
        content: receipt.content,
        generation: receipt.generation,
        run: receipt.run,
    }
}

fn compare_checked(
    (old, old_receipt): (Archive, ReleaseArchiveReceipt),
    (new, new_receipt): (Archive, ReleaseArchiveReceipt),
    service: Option<&str>,
) -> io::Result<ReleaseArchiveComparison> {
    old.evidence.verify_service_order()?;
    new.evidence.verify_service_order()?;
    let project = old.evidence.project;
    if project != new.evidence.project {
        return super::invalid("release archives belong to different Projects");
    }
    let service_output = service
        .map(|name| compare_outputs(&old, &new, name))
        .transpose()?;
    let old_plan = ReleasePlan {
        id: old.release,
        evidence: old.evidence,
    };
    let new_plan = ReleasePlan {
        id: new.release,
        evidence: new.evidence,
    };
    let comparison = compare_plans(&old_plan, &new_plan);
    Ok(ReleaseArchiveComparison {
        project,
        before: endpoint(old_receipt),
        after: endpoint(new_receipt),
        source_content_changed: comparison.source_changed,
        pipeline_changed: comparison.pipeline_changed,
        pipeline_config_changed: comparison.pipeline_config_changed,
        services: comparison.services,
        service_output,
        source_verified: false,
        artifact_bodies_verified: false,
    })
}

fn service_artifact<'a>(archive: &'a Archive, name: &str) -> io::Result<Option<&'a Artifact>> {
    let Some(row) = archive
        .evidence
        .services
        .iter()
        .find(|row| row.name == name)
    else {
        return Ok(None);
    };
    let index = archive
        .artifacts
        .binary_search_by(|item| item.id.cmp(&row.artifact))
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "missing checked service artifact",
            )
        })?;
    Ok(Some(&archive.artifacts[index]))
}

fn compare_outputs(
    old: &Archive,
    new: &Archive,
    name: &str,
) -> io::Result<ReleaseArchiveServiceOutput> {
    let before = service_artifact(old, name)?;
    let after = service_artifact(new, name)?;
    if before.is_none() && after.is_none() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "selected service is absent from both release manifests",
        ));
    }
    let mut paths = BTreeMap::<&str, (Option<&ArtifactEntry>, Option<&ArtifactEntry>)>::new();
    for item in before.into_iter().flat_map(|artifact| &artifact.entries) {
        paths.entry(&item.path).or_default().0 = Some(item);
    }
    for item in after.into_iter().flat_map(|artifact| &artifact.entries) {
        paths.entry(&item.path).or_default().1 = Some(item);
    }
    let changes = paths
        .into_iter()
        .filter(|(_, (before, after))| before != after)
        .map(|(path, (before, after))| {
            let changed = match (before, after) {
                (None, _) => vec!["added"],
                (_, None) => vec!["removed"],
                (Some(before), Some(after)) => [
                    (before.blob != after.blob, "content"),
                    (before.bytes != after.bytes, "size"),
                    (before.mode != after.mode, "mode"),
                ]
                .into_iter()
                .filter_map(|(changed, name)| changed.then_some(name))
                .collect(),
            };
            ReleaseArchiveFileChange {
                path: path.into(),
                changed,
                before: before.cloned(),
                after: after.cloned(),
            }
        })
        .collect();
    Ok(ReleaseArchiveServiceOutput {
        service: name.into(),
        changes,
    })
}
