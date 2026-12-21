//! Portable, non-authoritative recovery of a recorded static release.
use crate::{
    artifacts::Artifact,
    io::{publish_new, read_bounded, require_canonical_json},
    object::{ObjectId, blob_hasher},
    pipeline::Pipeline,
    project::{METADATA, Project},
    project_exchange::{
        PackedArchiveRepository, ProjectArchiveBudget, open_sealed_family_archive,
        restore_verified_snapshot_input,
    },
    project_release::{Migration, ReleaseEvidence},
    project_rollout::{generation, status},
    repository::sql_error,
    run_store::RunStore,
    snapshots::SnapshotSelector,
};
use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Read, Seek},
    path::Path,
};
use uuid::Uuid;

mod bank;
mod comparison;
pub use bank::{OutputProof, export_outputs};
#[cfg(feature = "s3")]
pub(crate) use comparison::compare_wire_release_archives;
pub use comparison::{ReleaseArchiveComparison, compare_release_archives};
mod preview;
#[cfg(any(unix, all(windows, feature = "windows-host")))]
mod rebuild;
pub use preview::{ArchivePreview, ArchivePreviewProof, preview_static_generation_archive};
#[cfg(any(unix, all(windows, feature = "windows-host")))]
pub use rebuild::{
    ArchiveFailedTaskLog, ArchiveLogSuffix, ArchiveOutputComparison, ArchiveOutputDifference,
    ArchiveOutputIdentity, ArchivePipelineLocation, ArchiveRebuild, ArchiveRebuildPlan,
    ArchiveRebuildReceipt, ArchiveRebuiltService, ArchiveSourceProjection, ArchiveTaskPrerequisite,
    ArchivedOutputCheck, plan_static_generation_rebuild, plan_static_generation_rebuild_profile,
    rebuild_static_generation_archive,
};

const MANIFEST: &str = "REPRODUCTION.json";
const SOURCE: &str = "source.rvp";
const BODY_BANK: &str = "blobs";
const OUTPUT_TREES: &str = "artifacts";

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Clone, Copy, Default)]
pub struct ReleaseArchiveOptions {
    pub artifact_budget: Option<u64>,
    pub body_bank: bool,
    /// Emit the older compact source representation for older archive readers.
    pub compact_source: bool,
    pub source: ReleaseSourceBudget,
}

/// Each receiver admits sealed source bytes, decoded Project bytes and typed
/// source objects independently. An archive never grants itself more work.
#[derive(Clone, Copy, Default)]
pub struct ReleaseSourceBudget {
    pub decoded: Option<u64>,
    pub wire: Option<u64>,
    pub objects: Option<usize>,
}

impl ReleaseSourceBudget {
    fn wire_limit(self) -> u64 {
        self.wire.unwrap_or(MAX_SOURCE)
    }

    fn project_admission(self) -> ProjectArchiveBudget {
        ProjectArchiveBudget {
            payload_bytes: self.decoded,
            objects: self.objects,
        }
    }
}
const MAX_MANIFEST: u64 = 4 << 20;
const MAX_SOURCE: u64 = 3 << 30;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Archive {
    schema: u8,
    rollout: String,
    generation: Uuid,
    release: String,
    evidence: ReleaseEvidence,
    pipeline: Pipeline,
    source_bytes: u64,
    source_digest: String,
    #[serde(default, skip_serializing_if = "is_false")]
    family_source: bool,
    artifacts: Vec<Artifact>,
    #[serde(skip_serializing_if = "Option::is_none")]
    logical_artifact_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "is_false")]
    body_bank: bool,
}

#[derive(Debug, Serialize)]
pub struct ReleaseArchiveReceipt {
    pub id: String,
    pub project: Uuid,
    pub snapshot: String,
    pub content: String,
    pub generation: Uuid,
    pub release: String,
    pub run: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archived_native_programs: Option<crate::run_store::NativeProgramProof>,
    pub artifacts: usize,
    pub files: usize,
    pub source_bytes: u64,
    #[serde(skip_serializing_if = "is_false")]
    pub family_source: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logical_artifact_bytes: Option<u64>,
    #[serde(skip_serializing_if = "is_false")]
    pub body_bank: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub packed_source_repositories: Vec<PackedArchiveRepository>,
}

impl Archive {
    fn validate(&self, artifact_budget: Option<u64>, max_source_wire: u64) -> io::Result<u64> {
        self.validate_inventory(artifact_budget, max_source_wire, true)
    }

    fn validate_inventory(
        &self,
        artifact_budget: Option<u64>,
        max_source_wire: u64,
        check_receiver_modes: bool,
    ) -> io::Result<u64> {
        if !(1..=max_source_wire).contains(&self.source_bytes) {
            return invalid("release source archive exceeds its wire byte budget or is empty");
        }
        let budget = match (self.schema, self.logical_artifact_bytes, self.body_bank) {
            (1, None, false) | (3, None, true) => artifact_budget
                .map_or(crate::preview::MAX_SITE, |n| {
                    n.min(crate::preview::MAX_SITE)
                }),
            (2, Some(bytes), false) | (3, Some(bytes), true)
                if bytes > crate::preview::MAX_SITE =>
            {
                let supplied = artifact_budget.ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "large release archive requires an explicit artifact byte budget",
                    )
                })?;
                if bytes > supplied {
                    return invalid("release archive exceeds the supplied artifact byte budget");
                }
                bytes
            }
            _ => return invalid("release archive schema and size declarations do not match"),
        };
        if self.generation.is_nil()
            || self.evidence.project.is_nil()
            || self.evidence.migration != Migration::None
            || self.evidence.schema != 1
            || self.evidence.identity()? != self.release
            || self.pipeline.identity()?.to_string() != self.evidence.pipeline
            || !(1..=64).contains(&self.evidence.services.len())
            || !crate::project_manifest::valid_name(&self.rollout)
        {
            return invalid("release archive identity or bounds do not match");
        }
        if self
            .evidence
            .native_programs
            .as_ref()
            .is_some_and(|p| !p.matches(&self.pipeline))
        {
            return invalid("archived native commands do not match the exact Pipeline");
        }
        #[cfg(feature = "backend")]
        if self
            .evidence
            .services
            .iter()
            .any(|row| row.backend.is_some())
        {
            return invalid("static release archives do not export backend environment settings");
        }
        for id in [
            &self.source_digest,
            &self.evidence.snapshot,
            &self.evidence.content,
            &self.evidence.config,
        ] {
            if id
                .parse::<ObjectId>()
                .map_err(io::Error::other)?
                .to_string()
                != *id
            {
                return invalid("release archive ID is not canonical");
            }
        }
        let needed: BTreeSet<_> = self.evidence.services.iter().map(|r| &r.artifact).collect();
        if !self.artifacts.windows(2).all(|w| w[0].id < w[1].id)
            || self
                .artifacts
                .iter()
                .map(|a| &a.id)
                .collect::<BTreeSet<_>>()
                != needed
        {
            return invalid("release archive artifact membership does not match its release");
        }
        let actual = validate_static_inventory(
            &self.evidence,
            &self.artifacts,
            budget,
            self.body_bank || !check_receiver_modes,
        )?;
        if self
            .logical_artifact_bytes
            .is_some_and(|declared| declared != actual)
        {
            return invalid("release archive logical artifact bytes do not match the inventory");
        }
        Ok(actual)
    }
    fn receipt(&self, bytes: &[u8]) -> ReleaseArchiveReceipt {
        let kind = match self.schema {
            3 => "ravel static release content bank v3",
            2 => "ravel static release archive v2",
            _ => "ravel static release archive v1",
        };
        let mut hash = blake3::Hasher::new_derive_key(kind);
        hash.update(bytes);
        ReleaseArchiveReceipt {
            id: hash.finalize().to_hex().to_string(),
            project: self.evidence.project,
            snapshot: self.evidence.snapshot.clone(),
            content: self.evidence.content.clone(),
            generation: self.generation,
            release: self.release.clone(),
            run: self.evidence.run,
            archived_native_programs: self.evidence.native_programs.clone(),
            artifacts: self.artifacts.len(),
            files: self.artifacts.iter().map(|a| a.entries.len()).sum(),
            source_bytes: self.source_bytes,
            family_source: self.family_source,
            logical_artifact_bytes: self.logical_artifact_bytes,
            body_bank: self.body_bank,
            packed_source_repositories: Vec::new(),
        }
    }
}

fn validate_static_inventory(
    evidence: &ReleaseEvidence,
    artifacts: &[Artifact],
    budget: u64,
    portable_modes: bool,
) -> io::Result<u64> {
    let mut manifests = BTreeMap::new();
    for artifact in artifacts {
        artifact.validate_manifest_content()?;
        if !portable_modes {
            crate::artifacts::require_output_modes(artifact)?;
        }
        manifests.insert(artifact.id.as_str(), artifact);
    }
    // Multiple routes sharing an artifact are charged just as at activation.
    let mut remaining = budget;
    for entry in &evidence.services {
        let artifact = manifests
            .get(entry.artifact.as_str())
            .ok_or_else(|| io::Error::other("static release is missing a declared artifact"))?;
        crate::preview::charge(
            &mut remaining,
            artifact,
            "release archive exceeds the static release byte budget",
        )?;
    }
    Ok(budget - remaining)
}

impl Project {
    /// Create a new archive; capture source and outputs without exporting a live Runtime.
    pub fn export_static_generation(
        &self,
        name: &str,
        id: Uuid,
        into: &Path,
    ) -> io::Result<ReleaseArchiveReceipt> {
        self.export_static_generation_with_artifact_budget(name, id, into, None)
    }

    pub fn export_static_generation_with_artifact_budget(
        &self,
        name: &str,
        id: Uuid,
        into: &Path,
        artifact_budget: Option<u64>,
    ) -> io::Result<ReleaseArchiveReceipt> {
        self.export_static_generation_profile(
            name,
            id,
            into,
            ReleaseArchiveOptions {
                artifact_budget,
                body_bank: false,
                compact_source: false,
                source: ReleaseSourceBudget::default(),
            },
        )
    }

    pub fn export_static_generation_profile(
        &self,
        name: &str,
        id: Uuid,
        into: &Path,
        options: ReleaseArchiveOptions,
    ) -> io::Result<ReleaseArchiveReceipt> {
        platform()?;
        let ReleaseArchiveOptions {
            artifact_budget,
            body_bank,
            compact_source,
            source: source_budget,
        } = options;
        let metadata = self.info().root.join(METADATA);
        let store = RunStore::open_read_only(&metadata)?;
        let mut c = store.connection()?;
        let tx = c.transaction().map_err(sql_error)?;
        let active = status(&tx, name)?;
        if active.backend {
            return invalid("static release archives do not export backend environment settings");
        }
        let (release, evidence) = generation(&tx, &active.name, id)?;
        // Reuse the exact generation-to-Snapshot, Run and attempt checks.
        let trace = self.rollout_trace(name, Some(id), false)?;
        if trace
            .generations
            .first()
            .is_none_or(|row| row.release != release)
        {
            return invalid("static generation changed before archival");
        }
        let pipeline = store.definition(evidence.run)?;
        let selected = SnapshotSelector::Id(evidence.snapshot.parse().map_err(io::Error::other)?);
        let parent = into
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let target_parent = fs::canonicalize(parent)?;
        // An archive is independent work, not repository metadata.
        let snapshot = self.resolve_snapshot(&selected)?;
        let members = crate::project::bindings(&self.connection()?)?;
        if target_parent.starts_with(&metadata) {
            return invalid("release archive cannot be placed inside Project metadata");
        }
        for pin in &snapshot.pins {
            let repo = crate::snapshots::bound_repository(&members, pin.component, pin.repository)?;
            if target_parent.starts_with(repo.pool().root())
                || target_parent.starts_with(repo.info().root.join(".ravel"))
            {
                return invalid(
                    "release archive cannot be placed inside repository metadata or a pool",
                );
            }
        }
        let ids: BTreeSet<ObjectId> = evidence
            .services
            .iter()
            .map(|row| row.artifact.parse().map_err(io::Error::other))
            .collect::<io::Result<_>>()?;
        let manifests = ids
            .iter()
            .map(|&id| store.artifact(id))
            .collect::<io::Result<Vec<_>>>()?;
        let logical = validate_static_inventory(
            &evidence,
            &manifests,
            artifact_budget.unwrap_or(crate::preview::MAX_SITE),
            body_bank,
        )?;
        let logical_artifact_bytes = (logical > crate::preview::MAX_SITE).then_some(logical);
        crate::bundle::restore_new(
            into,
            |stage| {
                let source_path = stage.join(SOURCE);
                let source = self.write_snapshot_bundle_with_admission(
                    &selected,
                    &source_path,
                    true,
                    source_budget.project_admission(),
                )?;
                if source.project != evidence.project || source.snapshot != evidence.snapshot {
                    return invalid("archived source differs from the recorded release");
                }
                let candidate = stage.join(".family-source-candidate");
                let family_source = !compact_source
                    && crate::project_exchange::family_frames::try_release_family(
                        &source_path,
                        &candidate,
                        source_budget.project_admission(),
                        &source,
                    )?;
                if family_source {
                    // Both files are still inside the exclusively owned
                    // release stage. No public directory or manifest exists.
                    fs::remove_file(&source_path)?;
                    fs::rename(&candidate, &source_path)?;
                }
                let cap = Dir::open_ambient_dir(stage, ambient_authority())?;
                let (source_bytes, source_digest) =
                    hash_file(&cap, SOURCE, source_budget.wire_limit())?;
                let manifest = Archive {
                    schema: if body_bank {
                        3
                    } else if logical_artifact_bytes.is_some() {
                        2
                    } else {
                        1
                    },
                    rollout: active.name,
                    generation: id,
                    release,
                    evidence,
                    pipeline,
                    source_bytes,
                    source_digest,
                    family_source,
                    artifacts: manifests,
                    logical_artifact_bytes,
                    body_bank,
                };
                manifest.validate(artifact_budget, source_budget.wire_limit())?;
                let raw = serde_json::to_vec(&manifest).map_err(io::Error::other)?;
                if raw.len() as u64 > MAX_MANIFEST {
                    return invalid("release archive manifest exceeds its limit");
                }
                // Complete manifest admission before opening any artifact body.
                // Materialization independently checks the exact stored outputs.
                if body_bank {
                    bank::install(&store, stage, &manifest.artifacts)?;
                } else {
                    let target = stage.join(OUTPUT_TREES);
                    fs::create_dir(&target)?;
                    let pool =
                        crate::pool::LoosePool::open_existing(&store.root().join("artifact-pool"))?;
                    for expected in &manifest.artifacts {
                        crate::artifacts::materialize_from_exact_bodies(
                            expected.clone(),
                            &target.join(&expected.id),
                            |id, bytes, output| pool.copy_blob_sized(id, bytes, output),
                        )?;
                    }
                }
                publish_new(&stage.join(MANIFEST), &raw)?;
                Ok(manifest.receipt(&raw))
            },
            || {},
        )
    }
}

/// Verify independently with the sender entirely offline. The only optional
/// restore is a fresh native source Project; outputs remain in the archive.
pub fn verify_static_generation_archive(
    path: &Path,
    expected: Option<ObjectId>,
    restore: Option<&Path>,
) -> io::Result<ReleaseArchiveReceipt> {
    verify_static_generation_archive_with_artifact_budget(path, expected, restore, None)
}

pub fn verify_static_generation_archive_with_artifact_budget(
    path: &Path,
    expected: Option<ObjectId>,
    restore: Option<&Path>,
    artifact_budget: Option<u64>,
) -> io::Result<ReleaseArchiveReceipt> {
    verify_static_generation_archive_with_budgets(
        path,
        expected,
        restore,
        artifact_budget,
        ReleaseSourceBudget::default(),
    )
}

/// Local receipt and restore policy. Packing does not change the release ID,
/// admitted source, archive bytes, or exact closure verification.
#[derive(Clone, Copy, Default)]
pub struct ReleaseArchiveVerification {
    pub artifact_budget: Option<u64>,
    pub source_budget: ReleaseSourceBudget,
    pub packed_source: bool,
}

pub fn verify_static_generation_archive_with_budgets(
    path: &Path,
    expected: Option<ObjectId>,
    restore: Option<&Path>,
    artifact_budget: Option<u64>,
    source_budget: ReleaseSourceBudget,
) -> io::Result<ReleaseArchiveReceipt> {
    verify_static_generation_archive_profile(
        path,
        expected,
        restore,
        ReleaseArchiveVerification {
            artifact_budget,
            source_budget,
            packed_source: false,
        },
    )
}

pub fn verify_static_generation_archive_profile(
    path: &Path,
    expected: Option<ObjectId>,
    restore: Option<&Path>,
    options: ReleaseArchiveVerification,
) -> io::Result<ReleaseArchiveReceipt> {
    let ReleaseArchiveVerification {
        artifact_budget,
        source_budget,
        packed_source,
    } = options;
    platform()?;
    let root = fs::canonicalize(path)?;
    if let Some(into) = restore {
        require_source_destination(&root, into)?;
    }
    let cap = Dir::open_ambient_dir(&root, ambient_authority())?;
    let (manifest, receipt) = read_archive(&cap, expected, artifact_budget, source_budget)?;
    if manifest.body_bank {
        bank::verify(&cap, &manifest.artifacts)?;
    } else {
        verify_artifacts(&cap, &manifest.artifacts)?;
    }
    verify_archive_source(
        &cap,
        &manifest,
        receipt,
        restore,
        source_budget,
        packed_source,
    )
}

fn require_source_destination(root: &Path, into: &Path) -> io::Result<()> {
    let leaf = into
        .file_name()
        .ok_or_else(|| io::Error::other("restore requires a directory name"))?;
    let parent = into
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let dest = fs::canonicalize(parent)?.join(leaf);
    if dest.starts_with(root) || root.starts_with(&dest) {
        return invalid("restored Project must be separate from the release archive");
    }
    match fs::symlink_metadata(&dest) {
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "restore destination is occupied",
            ));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    Ok(())
}

#[derive(Debug, Serialize)]
pub struct ReleaseSourceRecovery {
    pub archive: String,
    pub source_wire_bytes: u64,
    pub source: crate::project_exchange::ProjectExchangeReceipt,
    pub artifact_bodies_verified: bool,
    pub publication_eligible: bool,
}

fn release_source_recovery(
    source: impl Read,
    manifest: &Archive,
    receipt: &ReleaseArchiveReceipt,
    into: &Path,
    admission: ReleaseSourceBudget,
    packed: bool,
) -> io::Result<ReleaseSourceRecovery> {
    let restored =
        restore_verified_release_source_body(source, manifest, receipt, into, admission, packed)?;
    Ok(ReleaseSourceRecovery {
        archive: receipt.id.clone(),
        source_wire_bytes: manifest.source_bytes,
        source: restored,
        artifact_bodies_verified: false,
        publication_eligible: false,
    })
}

/// Restore only the independently pinned source. Output files are neither
/// required nor read, and the resulting Project has no runtime authority.
pub fn restore_release_source(
    path: &Path,
    expected: ObjectId,
    into: &Path,
    admission: ReleaseSourceBudget,
    packed: bool,
) -> io::Result<ReleaseSourceRecovery> {
    platform()?;
    let root = fs::canonicalize(path)?;
    require_source_destination(&root, into)?;
    let cap = Dir::open_ambient_dir(&root, ambient_authority())?;
    let (manifest, receipt) = read_archive_manifest_bounded(
        &cap,
        Some(expected),
        Some(u64::MAX),
        admission.wire_limit(),
    )?;
    let stream = open_sealed_source(&cap, manifest.source_bytes)?;
    release_source_recovery(stream, &manifest, &receipt, into, admission, packed)
}

/// A bounded manifest-only admission estimate. Neither the source archive
/// nor any output body is opened, even if those payloads are present.
#[derive(Debug, Serialize)]
pub struct ReleaseArchiveAdmissionReport {
    pub archive: String,
    pub project: Uuid,
    pub snapshot: String,
    pub services: usize,
    pub output_files: usize,
    pub source_wire_bytes: u64,
    pub logical_artifact_bytes: u64,
    pub explicit_artifact_budget_required: bool,
    pub explicit_source_wire_budget_required: bool,
    pub expected_archive_id_checked: bool,
    pub source_decoded_byte_and_object_requirements_checked: bool,
    pub bodies_verified: bool,
    pub publication_eligible: bool,
}

pub fn inspect_release_archive_admission(
    path: &Path,
    expected: Option<ObjectId>,
) -> io::Result<ReleaseArchiveAdmissionReport> {
    let cap = Dir::open_ambient_dir(path, ambient_authority())?;
    // This is not a restore grant: metadata alone is bounded and canonical,
    // and the report deliberately cannot authorize publication or execution.
    let (manifest, receipt, logical_artifact_bytes) =
        read_archive_manifest_admitted(&cap, expected, Some(u64::MAX), u64::MAX)?;
    Ok(release_admission_report(
        &manifest,
        receipt,
        logical_artifact_bytes,
        expected.is_some(),
    ))
}

fn release_admission_report(
    manifest: &Archive,
    receipt: ReleaseArchiveReceipt,
    logical_artifact_bytes: u64,
    expected_archive_id_checked: bool,
) -> ReleaseArchiveAdmissionReport {
    ReleaseArchiveAdmissionReport {
        archive: receipt.id,
        project: receipt.project,
        snapshot: receipt.snapshot,
        services: manifest.evidence.services.len(),
        output_files: receipt.files,
        source_wire_bytes: manifest.source_bytes,
        logical_artifact_bytes,
        explicit_artifact_budget_required: logical_artifact_bytes > crate::preview::MAX_SITE,
        explicit_source_wire_budget_required: manifest.source_bytes > MAX_SOURCE,
        expected_archive_id_checked,
        source_decoded_byte_and_object_requirements_checked: false,
        bodies_verified: false,
        publication_eligible: false,
    }
}

fn read_archive_manifest(
    cap: &Dir,
    expected: Option<ObjectId>,
    artifact_budget: Option<u64>,
) -> io::Result<(Archive, ReleaseArchiveReceipt)> {
    read_archive_manifest_bounded(cap, expected, artifact_budget, u64::MAX)
}

fn read_archive_manifest_bounded(
    cap: &Dir,
    expected: Option<ObjectId>,
    artifact_budget: Option<u64>,
    max_source_wire: u64,
) -> io::Result<(Archive, ReleaseArchiveReceipt)> {
    read_archive_manifest_admitted(cap, expected, artifact_budget, max_source_wire)
        .map(|(manifest, receipt, _)| (manifest, receipt))
}

fn read_archive_manifest_admitted(
    cap: &Dir,
    expected: Option<ObjectId>,
    artifact_budget: Option<u64>,
    max_source_wire: u64,
) -> io::Result<(Archive, ReleaseArchiveReceipt, u64)> {
    read_archive_manifest_with(cap, expected, |manifest| {
        manifest.validate(artifact_budget, max_source_wire)
    })
}

fn read_archive_manifest_with(
    cap: &Dir,
    expected: Option<ObjectId>,
    validate: impl FnOnce(&Archive) -> io::Result<u64>,
) -> io::Result<(Archive, ReleaseArchiveReceipt, u64)> {
    let raw = read_bounded(ordinary_file(cap, MANIFEST)?, MAX_MANIFEST)?;
    let manifest: Archive = serde_json::from_slice(&raw).map_err(io::Error::other)?;
    require_canonical_json(&manifest, &raw, "release archive manifest is not canonical")?;
    let artifact_bytes = validate(&manifest)?;
    let receipt = manifest.receipt(&raw);
    if expected.is_some_and(|id| id.to_string() != receipt.id) {
        return invalid("release archive does not match the independently expected ID");
    }
    Ok((manifest, receipt, artifact_bytes))
}

fn read_archive(
    cap: &Dir,
    expected: Option<ObjectId>,
    artifact_budget: Option<u64>,
    source_budget: ReleaseSourceBudget,
) -> io::Result<(Archive, ReleaseArchiveReceipt)> {
    let (manifest, receipt) =
        read_archive_manifest_bounded(cap, expected, artifact_budget, source_budget.wire_limit())?;
    let body_dir = if manifest.body_bank {
        BODY_BANK
    } else {
        OUTPUT_TREES
    };
    let mut expected_root = BTreeMap::from([(MANIFEST, false), (SOURCE, false), (body_dir, true)]);
    for entry in cap.entries()? {
        let entry = entry?;
        let name = entry.file_name();
        let is_directory =
            if let Some(kind) = name.to_str().and_then(|name| expected_root.remove(name)) {
                kind
            } else {
                return invalid("unexpected entry at the release archive root");
            };
        let ty = entry.file_type()?;
        if (is_directory && !ty.is_dir()) || (!is_directory && !ty.is_file()) {
            return invalid("release archive root entry has the wrong type");
        }
    }
    if !expected_root.is_empty() {
        return invalid("required release archive root entry is missing");
    }
    Ok((manifest, receipt))
}

fn verify_archive_source(
    cap: &Dir,
    manifest: &Archive,
    mut receipt: ReleaseArchiveReceipt,
    restore: Option<&Path>,
    source_budget: ReleaseSourceBudget,
    packed_source: bool,
) -> io::Result<ReleaseArchiveReceipt> {
    let ephemeral = if restore.is_none() {
        Some(
            tempfile::Builder::new()
                .prefix(".ravel-verify-release-")
                .tempdir()?,
        )
    } else {
        None
    };
    let destination = ephemeral.as_ref().map(|root| root.path().join("verified"));
    let destination = restore
        .or(destination.as_deref())
        .ok_or_else(|| io::Error::other("missing private release verification directory"))?;
    let source = open_sealed_source(cap, manifest.source_bytes)?;
    let restored = restore_verified_release_source_body(
        source,
        manifest,
        &receipt,
        destination,
        source_budget,
        packed_source,
    )?;
    receipt.packed_source_repositories = restored.packed_repositories;
    if let Some(scratch) = ephemeral {
        scratch.close()?;
    }
    Ok(receipt)
}

fn open_sealed_source(cap: &Dir, expected_len: u64) -> io::Result<fs::File> {
    let source = ordinary_file(cap, SOURCE)?;
    if source.metadata()?.len() != expected_len {
        return invalid("release archive source file length differs");
    }
    Ok(source)
}

fn restore_verified_release_source_body(
    source: impl Read,
    manifest: &Archive,
    receipt: &ReleaseArchiveReceipt,
    destination: &Path,
    source_budget: ReleaseSourceBudget,
    packed_source: bool,
) -> io::Result<crate::project_exchange::ProjectExchangeReceipt> {
    let reference = "main".parse().map_err(io::Error::other)?;
    let source = SealedReleaseSource {
        reader: source,
        remaining: manifest.source_bytes,
        expected: &manifest.source_digest,
        hash: source_hasher(),
    };
    let id = receipt.snapshot.parse().map_err(io::Error::other)?;
    let config = manifest.evidence.config.parse().map_err(io::Error::other)?;
    let mut input: Box<dyn Read + '_> = if manifest.family_source {
        let scratch = destination
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        // Frame offsets need a seekable exact copy, not another trip to a
        // mutable remote file. Seal the entire encoded source first.
        let mut encoded = tempfile::tempfile_in(scratch)?;
        let mut source = source;
        if io::copy(&mut source, &mut encoded)? != manifest.source_bytes {
            return invalid("family source does not have the exact sealed wire size");
        }
        encoded.rewind()?;
        Box::new(open_sealed_family_archive(
            encoded,
            scratch,
            source_budget.project_admission(),
        )?)
    } else {
        Box::new(source)
    };
    restore_verified_snapshot_input(
        &mut input,
        destination,
        &reference,
        receipt.project,
        id,
        (source_budget.project_admission(), packed_source),
        |snapshot, repositories| {
            if snapshot.content.to_string() != receipt.content {
                return invalid("release archive effective source identity differs");
            }
            for pin in &snapshot.pins {
                let repo = repositories.get(&pin.repository).ok_or_else(|| {
                    io::Error::other("missing verified release source repository")
                })?;
                match repo.content(config) {
                    Ok(Some(body)) => {
                        let body = std::str::from_utf8(&body).map_err(io::Error::other)?;
                        if Pipeline::parse(body)? == manifest.pipeline {
                            return Ok(());
                        }
                    }
                    Ok(None) => continue,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(error),
                }
            }
            invalid("release archive does not retain the recorded pipeline configuration")
        },
    )
}

fn source_hasher() -> blake3::Hasher {
    blake3::Hasher::new_derive_key("ravel static release source archive v1")
}

struct SealedReleaseSource<'a, R> {
    reader: R,
    remaining: u64,
    expected: &'a str,
    hash: blake3::Hasher,
}

impl<R: Read> Read for SealedReleaseSource<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.remaining == 0 {
            if self.reader.read(&mut [0])? != 0
                || self.hash.finalize().to_hex().as_str() != self.expected
            {
                return invalid("release archive source body does not match its recorded seal");
            }
            return Ok(0);
        }
        let take = self.remaining.min(buf.len() as u64) as usize;
        let n = self.reader.read(&mut buf[..take])?;
        if n == 0 {
            return invalid("release archive source file ended before its recorded length");
        }
        self.hash.update(&buf[..n]);
        self.remaining -= n as u64;
        if self.remaining == 0 && self.hash.finalize().to_hex().as_str() != self.expected {
            return invalid("release archive source body does not match its recorded seal");
        }
        Ok(n)
    }
}

#[cfg(test)]
mod seal_tests {
    use super::*;

    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    #[test]
    fn sealed_family_source_reassembles_exact_snapshot_and_rejects_codec_confusion() {
        use crate::project_exchange::family_frames::{FamilyFrameBudget, frame_bundle};
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/portable-archive-selective/archive");
        let wire = fs::read(fixture.join(MANIFEST)).unwrap();
        let mut manifest: Archive = serde_json::from_slice(&wire).unwrap();
        let receipt = manifest.receipt(&wire);
        let scratch = tempfile::tempdir().unwrap();
        let raw = scratch.path().join("canonical.rvp");
        let framed = scratch.path().join("framed.rvp");
        let mut decode = crate::bundle::compact::Input::open(
            fs::File::open(fixture.join(SOURCE)).unwrap(),
            crate::bundle::compact::Limits::with_wire_budget(1 << 20).unwrap(),
        )
        .unwrap();
        io::copy(&mut decode, &mut fs::File::create(&raw).unwrap()).unwrap();
        frame_bundle(&raw, &framed, FamilyFrameBudget::default()).unwrap();

        manifest.family_source = true;
        let refused = scratch.path().join("wrong-codec");
        assert!(
            restore_verified_release_source_body(
                fs::File::open(fixture.join(SOURCE)).unwrap(),
                &manifest,
                &receipt,
                &refused,
                ReleaseSourceBudget::default(),
                false,
            )
            .is_err()
        );
        assert!(!refused.exists());

        let mut frame = fs::read(framed).unwrap();
        let mut hasher = source_hasher();
        hasher.update(&frame);
        manifest.source_bytes = frame.len() as u64;
        manifest.source_digest = hasher.finalize().to_hex().to_string();
        let target = scratch.path().join("restored-family");
        let proof = restore_verified_release_source_body(
            frame.as_slice(),
            &manifest,
            &receipt,
            &target,
            ReleaseSourceBudget::default(),
            true,
        )
        .unwrap();
        assert_eq!(proof.snapshot, receipt.snapshot);
        assert_eq!(proof.repositories, 2);

        frame[0] ^= 1;
        let refused = scratch.path().join("bad-seal");
        assert!(
            restore_verified_release_source_body(
                frame.as_slice(),
                &manifest,
                &receipt,
                &refused,
                ReleaseSourceBudget::default(),
                false,
            )
            .is_err()
        );
        assert!(!refused.exists());
    }

    #[test]
    fn streaming_source_seal_rejects_wrong_short_and_trailing_bytes() {
        let original = b"complete project source";
        let mut h = source_hasher();
        h.update(original);
        let expected = h.finalize().to_hex().to_string();
        let decode = |input: &[u8]| {
            let mut verified = Vec::new();
            SealedReleaseSource {
                reader: input,
                remaining: original.len() as u64,
                expected: &expected,
                hash: source_hasher(),
            }
            .read_to_end(&mut verified)
            .map(|_| verified)
        };
        assert_eq!(decode(original).unwrap(), original);
        assert!(decode(&original[..original.len() - 1]).is_err());
        let mut wrong = original.to_vec();
        wrong[0] = b'C';
        assert!(decode(&wrong).is_err());
        wrong[0] = original[0];
        wrong.push(b'!');
        assert!(decode(&wrong).is_err());
    }
}

fn ordinary_file(cap: &Dir, name: &str) -> io::Result<std::fs::File> {
    let file = cap
        .open_with(
            name,
            OpenOptions::new().read(true).follow(FollowSymlinks::No),
        )?
        .into_std();
    if !file.metadata()?.is_file() {
        return invalid("release archive entry is not an ordinary file");
    }
    Ok(file)
}
fn hash_file(cap: &Dir, name: &str, max_source_wire: u64) -> io::Result<(u64, String)> {
    let mut source = ordinary_file(cap, name)?;
    if !(1..=max_source_wire).contains(&source.metadata()?.len()) {
        return invalid("release source archive exceeds its wire byte budget or is empty");
    }
    let mut hash = source_hasher();
    let mut buffer = [0; 64 << 10];
    let mut size = 0u64;
    loop {
        let n = source.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        size = size
            .checked_add(n as u64)
            .filter(|n| *n <= max_source_wire)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "release source archive exceeds its wire byte budget",
                )
            })?;
        hash.update(&buffer[..n]);
    }
    Ok((size, hash.finalize().to_hex().to_string()))
}
fn verify_artifacts(cap: &Dir, artifacts: &[Artifact]) -> io::Result<()> {
    let base = crate::restore::open_parent(cap.try_clone()?, OUTPUT_TREES)?;
    let mut folders: BTreeSet<_> = artifacts.iter().map(|a| a.id.as_str()).collect();
    for row in base.entries()? {
        let row = row?;
        if !row.file_type()?.is_dir()
            || !row
                .file_name()
                .to_str()
                .is_some_and(|name| folders.remove(name))
        {
            return invalid("unexpected artifact directory in release archive");
        }
    }
    if !folders.is_empty() {
        return invalid("artifact directory is missing");
    }
    for artifact in artifacts {
        let root = crate::restore::open_parent(base.try_clone()?, &artifact.id)?;
        let expected = artifact
            .entries
            .iter()
            .map(|e| (e.path.as_str(), e))
            .collect();
        let count = verify_files(&root, "", &expected, 0)?;
        if count != artifact.entries.len() {
            return invalid("an archived output is missing");
        }
    }
    Ok(())
}
fn verify_files(
    dir: &Dir,
    prefix: &str,
    expected: &BTreeMap<&str, &crate::artifacts::ArtifactEntry>,
    depth: usize,
) -> io::Result<usize> {
    if depth > 256 {
        return invalid("archive path depth exceeds its bound");
    }
    let mut count = 0;
    for item in dir.entries()? {
        let item = item?;
        let name = item.file_name();
        let name = name
            .to_str()
            .ok_or_else(|| io::Error::other("archive name is not UTF-8"))?;
        let path = if prefix.is_empty() {
            name.to_owned()
        } else {
            format!("{prefix}/{name}")
        };
        let ty = item.file_type()?;
        if ty.is_dir() {
            let start = format!("{path}/");
            if !expected
                .range(start.as_str()..)
                .next()
                .is_some_and(|(&key, _)| key.starts_with(&start))
            {
                return invalid("unexpected directory in archived artifact");
            }
            count += verify_files(
                &crate::restore::open_parent(dir.try_clone()?, name)?,
                &path,
                expected,
                depth + 1,
            )?;
        } else if ty.is_file() {
            let item = expected
                .get(path.as_str())
                .ok_or_else(|| io::Error::other("unexpected archived output"))?;
            let mut file = ordinary_file(dir, name)?;
            let observed = file.metadata()?;
            if observed.len() != item.bytes {
                return invalid("archived output length differs");
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if (observed.permissions().mode() & 0o111 != 0) != (item.mode == 2) {
                    return invalid("archived output mode differs");
                }
            }
            let mut digest = blob_hasher(item.bytes);
            let copied = io::copy(&mut file.by_ref().take(item.bytes + 1), &mut digest)?;
            if copied != item.bytes || digest.finalize().to_hex().as_str() != item.blob {
                return invalid("archived output bytes differ");
            }
            count += 1;
        } else {
            return invalid("archived output is not an ordinary file");
        }
    }
    Ok(count)
}
fn platform() -> io::Result<()> {
    if cfg!(any(target_os = "linux", target_os = "macos", windows)) {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "release archive requires native no-replace publication",
        ))
    }
}
fn invalid<T>(message: &str) -> io::Result<T> {
    Err(io::Error::new(io::ErrorKind::InvalidData, message))
}

#[cfg(feature = "s3")]
pub(crate) const WIRE_MANIFEST: &str = MANIFEST;

#[cfg(feature = "s3")]
pub(crate) const WIRE_SOURCE: &str = SOURCE;

#[cfg(feature = "s3")]
pub(crate) struct SealedReleaseSourcePlan {
    manifest: Archive,
    receipt: ReleaseArchiveReceipt,
    admission: ReleaseSourceBudget,
}

#[cfg(feature = "s3")]
impl SealedReleaseSourcePlan {
    pub(crate) fn install(
        self,
        source: impl Read,
        into: &Path,
        packed: bool,
    ) -> io::Result<ReleaseSourceRecovery> {
        release_source_recovery(
            source,
            &self.manifest,
            &self.receipt,
            into,
            self.admission,
            packed,
        )
    }
}

#[cfg(feature = "s3")]
pub(crate) struct ReleaseWireFile {
    pub(crate) bytes: u64,
    pub(crate) executable: bool,
    source_seal: bool,
    digest: String,
}

#[cfg(feature = "s3")]
fn read_wire_archive(
    manifest: &str,
    expected: ObjectId,
    artifact_budget: Option<u64>,
    max_source_wire: u64,
) -> io::Result<(Archive, ReleaseArchiveReceipt, u64)> {
    read_wire_archive_with(manifest, expected, |decoded| {
        decoded.validate(artifact_budget, max_source_wire)
    })
}

#[cfg(feature = "s3")]
fn read_wire_archive_with(
    manifest: &str,
    expected: ObjectId,
    validate: impl FnOnce(&Archive) -> io::Result<u64>,
) -> io::Result<(Archive, ReleaseArchiveReceipt, u64)> {
    if manifest.len() as u64 > MAX_MANIFEST {
        return invalid("release wire manifest exceeds its bound");
    }
    let decoded: Archive = serde_json::from_str(manifest).map_err(io::Error::other)?;
    require_canonical_json(
        &decoded,
        manifest.as_bytes(),
        "release wire manifest is not canonical",
    )?;
    let logical = validate(&decoded)?;
    let receipt = decoded.receipt(manifest.as_bytes());
    if receipt.id != expected.to_string() {
        return invalid("release wire manifest differs from the exact requested ID");
    }
    Ok((decoded, receipt, logical))
}

#[cfg(feature = "s3")]
pub(crate) struct ReleaseWireProjection {
    pub(crate) files: Artifact,
    pub(crate) proof: OutputProof,
    pub(crate) bodies: BTreeMap<ObjectId, (String, u64)>,
    pub(crate) layout: BTreeMap<String, ReleaseWireFile>,
}

#[cfg(feature = "s3")]
pub(crate) fn release_wire_projection(
    manifest: &str,
    expected: ObjectId,
    artifact: ObjectId,
    selected: &[crate::path::RepoPath],
    budget: Option<u64>,
) -> io::Result<ReleaseWireProjection> {
    // Bind the complete canonical metadata to the exact archive ID; only the
    // selected logical output budget below permits downloading body parts.
    let (decoded, _, _) = read_wire_archive(manifest, expected, Some(u64::MAX), u64::MAX)?;
    let projection =
        bank::select_outputs(&decoded, expected.to_string(), artifact, selected, budget)?;
    let mut bodies = BTreeMap::new();
    for entry in &projection.files.entries {
        let body = entry.blob.parse().map_err(io::Error::other)?;
        let path = if decoded.body_bank {
            format!("{BODY_BANK}/{body}")
        } else {
            format!("artifacts/{artifact}/{}", entry.path)
        };
        let _: crate::path::RepoPath = path.parse().map_err(io::Error::other)?;
        match bodies.entry(body) {
            std::collections::btree_map::Entry::Vacant(slot) => {
                slot.insert((path, entry.bytes));
            }
            std::collections::btree_map::Entry::Occupied(slot) if slot.get().1 == entry.bytes => {}
            _ => return invalid("selected release bodies have conflicting lengths"),
        }
    }
    Ok(ReleaseWireProjection {
        files: projection.files,
        proof: projection.proof,
        bodies,
        layout: wire_layout_for(&decoded)?,
    })
}

#[cfg(feature = "s3")]
pub(crate) fn release_wire_layout(
    manifest: &str,
    expected: ObjectId,
    artifact_budget: Option<u64>,
    source_budget: ReleaseSourceBudget,
) -> io::Result<BTreeMap<String, ReleaseWireFile>> {
    let (decoded, _, _) = read_wire_archive(
        manifest,
        expected,
        artifact_budget,
        source_budget.wire_limit(),
    )?;
    wire_layout_for(&decoded)
}

#[cfg(feature = "s3")]
pub(crate) fn release_wire_admission(
    manifest: &str,
    expected: ObjectId,
) -> io::Result<(
    ReleaseArchiveAdmissionReport,
    BTreeMap<String, ReleaseWireFile>,
)> {
    let (decoded, receipt, logical) =
        read_wire_archive(manifest, expected, Some(u64::MAX), u64::MAX)?;
    let layout = wire_layout_for(&decoded)?;
    Ok((
        release_admission_report(&decoded, receipt, logical, true),
        layout,
    ))
}

#[cfg(feature = "s3")]
pub(crate) fn release_wire_source(
    manifest: &str,
    expected: ObjectId,
    source_budget: ReleaseSourceBudget,
) -> io::Result<(SealedReleaseSourcePlan, BTreeMap<String, ReleaseWireFile>)> {
    let (decoded, receipt, _) = read_wire_archive(
        manifest,
        expected,
        Some(u64::MAX),
        source_budget.wire_limit(),
    )?;
    let layout = wire_layout_for(&decoded)?;
    Ok((
        SealedReleaseSourcePlan {
            manifest: decoded,
            receipt,
            admission: source_budget,
        },
        layout,
    ))
}

#[cfg(feature = "s3")]
fn wire_layout_for(decoded: &Archive) -> io::Result<BTreeMap<String, ReleaseWireFile>> {
    let mut files = BTreeMap::new();
    files.insert(
        SOURCE.to_owned(),
        ReleaseWireFile {
            bytes: decoded.source_bytes,
            executable: false,
            source_seal: true,
            digest: decoded.source_digest.clone(),
        },
    );
    if decoded.body_bank {
        for (id, bytes) in bank::inventory(&decoded.artifacts)? {
            files.insert(
                format!("{BODY_BANK}/{id}"),
                ReleaseWireFile {
                    bytes,
                    executable: false,
                    source_seal: false,
                    digest: id.to_string(),
                },
            );
        }
        return Ok(files);
    }
    for artifact in &decoded.artifacts {
        for entry in &artifact.entries {
            let path = format!("artifacts/{}/{}", artifact.id, entry.path);
            path.parse::<crate::path::RepoPath>()
                .map_err(io::Error::other)?;
            files.insert(
                path,
                ReleaseWireFile {
                    bytes: entry.bytes,
                    executable: entry.mode == 2,
                    source_seal: false,
                    digest: entry.blob.clone(),
                },
            );
        }
    }
    Ok(files)
}

#[cfg(feature = "s3")]
pub(crate) fn copy_verified_wire_file(
    mut read: impl Read,
    mut write: impl io::Write,
    spec: &ReleaseWireFile,
) -> io::Result<()> {
    let mut hash = if spec.source_seal {
        blake3::Hasher::new_derive_key("ravel static release source archive v1")
    } else {
        blob_hasher(spec.bytes)
    };
    let mut remain = spec.bytes;
    let mut buffer = [0u8; 64 << 10];
    while remain != 0 {
        let n = remain.min(buffer.len() as u64) as usize;
        read.read_exact(&mut buffer[..n])?;
        hash.update(&buffer[..n]);
        write.write_all(&buffer[..n])?;
        remain -= n as u64;
    }
    if read.read(&mut [0])? != 0 || hash.finalize().to_hex().as_str() != spec.digest {
        return invalid("release wire file bytes differ from the exact manifest");
    }
    Ok(())
}

#[cfg(feature = "s3")]
pub(crate) fn read_wire_manifest(cap: &Dir) -> io::Result<String> {
    String::from_utf8(read_bounded(
        ordinary_file(cap, WIRE_MANIFEST)?,
        MAX_MANIFEST,
    )?)
    .map_err(io::Error::other)
}

#[cfg(feature = "s3")]
pub(crate) fn open_wire_file(cap: &Dir, path: &str) -> io::Result<std::fs::File> {
    match path.rsplit_once('/') {
        Some((dir, name)) => {
            ordinary_file(&crate::restore::open_parent(cap.try_clone()?, dir)?, name)
        }
        None => ordinary_file(cap, path),
    }
}

#[cfg(test)]
mod static_budget_tests {
    use super::*;
    use crate::{artifacts::ArtifactEntry, project_release::ReleaseService};

    #[test]
    fn static_inventory_charges_aggregate_and_repeated_routes_without_payload_io() {
        let artifact = |bytes, marker| {
            let entries = vec![ArtifactEntry {
                path: "index.html".into(),
                bytes,
                mode: 1,
                blob: ObjectId([marker; 32]).to_string(),
            }];
            Artifact {
                id: crate::artifacts::identity(&entries).unwrap().to_string(),
                entries,
            }
        };
        let route = |name: &str, value: &Artifact| ReleaseService {
            name: name.into(),
            task: "build".into(),
            attempt: 1,
            artifact: value.id.clone(),
            requires: Vec::new(),
            #[cfg(feature = "backend")]
            backend: None,
        };
        let half = crate::preview::MAX_SITE / 2;
        let first = artifact(half, 1);
        let other = artifact(half + 1, 2);
        let mut evidence = ReleaseEvidence {
            schema: 1,
            project: Uuid::new_v4(),
            snapshot: String::new(),
            content: String::new(),
            run: Uuid::new_v4(),
            pipeline: String::new(),
            config: String::new(),
            native_programs: None,
            migration: Migration::None,
            services: vec![route("app", &first), route("help", &first)],
        };
        assert!(
            validate_static_inventory(
                &evidence,
                std::slice::from_ref(&first),
                crate::preview::MAX_SITE,
                false
            )
            .is_ok()
        );
        evidence.services[1] = route("help", &other);
        assert!(
            validate_static_inventory(
                &evidence,
                &[first.clone(), other.clone()],
                crate::preview::MAX_SITE,
                false
            )
            .is_err()
        );
        evidence.services[0] = route("app", &other);
        assert!(
            validate_static_inventory(
                &evidence,
                std::slice::from_ref(&other),
                crate::preview::MAX_SITE,
                false
            )
            .is_err()
        );
        assert_eq!(
            validate_static_inventory(&evidence, &[other], crate::preview::MAX_SITE + 2, false)
                .unwrap(),
            crate::preview::MAX_SITE + 2
        );
    }
}
