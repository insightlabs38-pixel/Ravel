//! Standalone content backups of explicitly selected Runtime retention pins.
//! Captured names are observations; no Run provenance or approval is exported.
use super::*;
use crate::{
    blob_pack::{BlobPack, PackEncoding},
    refs::BranchName,
    repository::sql_error,
};
use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
#[cfg(unix)]
use cap_std::fs::OpenOptionsExt;
use rusqlite::Connection;
use std::io::Write;

mod batch_import;
#[cfg(all(test, any(unix, windows)))]
mod import_tests;
mod preview;
#[cfg(feature = "s3")]
pub(crate) use batch_import::PinBatch;
pub use batch_import::{AdmittedPinBackupBatch, ImportedArtifactPins};
pub use preview::{
    RolloutArtifactPreview, RolloutArtifactPreviewProof, preview_rollout_artifact_backup,
};

const MANIFEST: &str = "pins.json";
const PAYLOAD: &str = "payload.pack";
const MAX_METADATA_BYTES: u64 = 16 << 20;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rollout: Option<RolloutArtifactOrigin>,
    pins: BTreeMap<String, String>,
    artifacts: BTreeMap<String, Artifact>,
    pack: String,
}

/// Exact observed source of an artifact-only Project generation backup.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RolloutArtifactOrigin {
    pub project: Uuid,
    pub rollout: String,
    pub generation: Uuid,
    pub snapshot: String,
    pub release: String,
}

#[derive(Debug, Serialize)]
pub struct PinBackupReceipt {
    pub backup: String,
    pub pack: String,
    pub names: usize,
    pub manifests: usize,
    pub distinct_payloads: usize,
    pub logical_payload_bytes: u64,
    pub verified: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rollout: Option<RolloutArtifactOrigin>,
}

impl Manifest {
    fn inventory(&self, budget: u64) -> io::Result<BTreeMap<ObjectId, u64>> {
        if !matches!((self.schema, &self.rollout), (1, None) | (2, Some(_))) || self.pins.is_empty()
        {
            return Err(invalid("unknown or empty artifact pin backup"));
        }
        if let Some(origin) = &self.rollout {
            origin
                .rollout
                .parse::<BranchName>()
                .map_err(io::Error::other)?;
            for value in [&origin.snapshot, &origin.release] {
                let id: ObjectId = value.parse().map_err(io::Error::other)?;
                if id.to_string() != *value {
                    return Err(invalid(
                        "generation backup origin has a noncanonical identity",
                    ));
                }
            }
            if origin.project.is_nil() || origin.generation.is_nil() {
                return Err(invalid("generation backup origin is missing its exact IDs"));
            }
        }
        let mut seen = std::collections::BTreeSet::new();
        for (name, artifact) in &self.pins {
            name.parse::<BranchName>().map_err(io::Error::other)?;
            if !self.artifacts.contains_key(artifact) {
                return Err(invalid("artifact pin backup references a missing manifest"));
            }
            seen.insert(artifact);
        }
        if seen.len() != self.artifacts.len() {
            return Err(invalid(
                "artifact pin backup includes an unreferenced manifest",
            ));
        }
        let mut ids = BTreeMap::new();
        let mut remaining = budget;
        for (key, value) in &self.artifacts {
            value.validate_manifest_content()?;
            if key != &value.id {
                return Err(invalid(
                    "backup artifact manifest disagrees with its exact key",
                ));
            }
            for entry in &value.entries {
                let id = entry.blob.parse().map_err(io::Error::other)?;
                match ids.insert(id, entry.bytes) {
                    Some(old) if old != entry.bytes => {
                        return Err(invalid(
                            "backup manifests assign different lengths to one Blob",
                        ));
                    }
                    None => {
                        remaining = remaining.checked_sub(entry.bytes).ok_or_else(|| {
                            invalid("distinct backup payload bytes exceed the approved budget")
                        })?;
                    }
                    _ => {}
                }
            }
        }
        Ok(ids)
    }

    fn receipt(&self, wire: &[u8], ids: &BTreeMap<ObjectId, u64>) -> PinBackupReceipt {
        PinBackupReceipt {
            backup: backup_id(wire).to_string(),
            pack: self.pack.clone(),
            names: self.pins.len(),
            manifests: self.artifacts.len(),
            distinct_payloads: ids.len(),
            logical_payload_bytes: ids.values().sum(),
            verified: true,
            rollout: self.rollout.clone(),
        }
    }
}

fn pin_id(db: &Connection, name: &BranchName) -> io::Result<ObjectId> {
    let raw: Vec<u8> = db
        .prepare_cached("SELECT artifact FROM artifact_retention_pins WHERE name=?1")
        .map_err(sql_error)?
        .query_row([name.as_str()], |row| row.get(0))
        .optional()
        .map_err(sql_error)?
        .ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "artifact retention pin is missing")
        })?;
    artifact_key(raw)
}

fn pin_manifest(db: &Connection, id: ObjectId) -> io::Result<Artifact> {
    let text: Option<String> = db
        .prepare_cached(
            "SELECT CASE WHEN length(CAST(manifest AS BLOB))<=2097152 THEN manifest ELSE NULL END
         FROM artifacts WHERE id=?1",
        )
        .map_err(sql_error)?
        .query_row([&id.0[..]], |row| row.get(0))
        .optional()
        .map_err(sql_error)?
        .ok_or_else(|| invalid("backup pin points at a missing artifact manifest"))?;
    decode_record(
        id,
        &text.ok_or_else(|| invalid("backup artifact manifest exceeds its wire budget"))?,
    )
}

impl RunStore {
    pub fn backup_artifact_pins(
        &self,
        requested: &[BranchName],
        into: &Path,
        budget: Option<u64>,
    ) -> io::Result<PinBackupReceipt> {
        if requested.is_empty() {
            return Err(invalid("choose at least one exact artifact retention pin"));
        }
        let mut connection = self.connection()?;
        let tx = connection.transaction().map_err(sql_error)?;
        if !census::exists(&tx, "artifact_retention_pins")? {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "Runtime has no artifact retention pins",
            ));
        }
        let requested = requested
            .iter()
            .map(|name| Ok((name.clone(), pin_id(&tx, name)?)))
            .collect::<io::Result<Vec<_>>>()?;
        let manifest = capture(&tx, requested, None)?;
        tx.commit().map_err(sql_error)?;
        self.write_pin_backup(manifest, into, budget)
    }

    fn write_pin_backup(
        &self,
        mut manifest: Manifest,
        into: &Path,
        budget: Option<u64>,
    ) -> io::Result<PinBackupReceipt> {
        let ids = manifest.inventory(budget.unwrap_or(DEFAULT_ARTIFACT_BYTES))?;
        let wire = canonical(&manifest)?;
        drop(wire);
        let pool = self.output_artifact_pool()?;
        for (&id, &bytes) in &ids {
            if pool.blob_length(id)? != bytes {
                return Err(invalid(
                    "Runtime artifact length disagrees with the admitted backup",
                ));
            }
        }
        crate::bundle::restore_new(
            into,
            |stage| {
                let path = stage.join(PAYLOAD);
                let mut file = fs::File::create_new(&path)?;
                BlobPack::write_encoded_stage(
                    &pool,
                    ids.keys().copied().collect(),
                    &mut file,
                    PackEncoding::Compact,
                )?;
                file.sync_all()?;
                drop(file);
                let mut pack = BlobPack::open(&path)?;
                check_index(&mut pack, &ids)?;
                manifest.pack = pack.checked_pack_identity()?.to_string();
                let wire = canonical(&manifest)?;
                let mut output = fs::File::create_new(stage.join(MANIFEST))?;
                output.write_all(&wire)?;
                output.sync_all()?;
                crate::pool::sync_dir(stage)?;
                Ok(manifest.receipt(&wire, &ids))
            },
            || crate::bundle::restore_cut("before-artifact-pin-backup"),
        )
    }
}

fn capture(
    db: &Connection,
    selected: impl IntoIterator<Item = (BranchName, ObjectId)>,
    rollout: Option<RolloutArtifactOrigin>,
) -> io::Result<Manifest> {
    let mut manifest = Manifest {
        schema: if rollout.is_some() { 2 } else { 1 },
        rollout,
        pins: BTreeMap::new(),
        artifacts: BTreeMap::new(),
        // Keep the same wire shape before any payload read.
        pack: "0".repeat(64),
    };
    let mut wire_bytes = 0u64;
    for (name, id) in selected {
        let id_text = id.to_string();
        if manifest
            .pins
            .insert(name.as_str().into(), id_text.clone())
            .is_some()
        {
            return Err(invalid("artifact backup names must be distinct"));
        }
        let encoded = if let std::collections::btree_map::Entry::Vacant(entry) =
            manifest.artifacts.entry(id_text)
        {
            let artifact = pin_manifest(db, id)?;
            let size = serde_json::to_vec(&artifact)
                .map_err(io::Error::other)?
                .len();
            entry.insert(artifact);
            size
        } else {
            0
        };
        wire_bytes = wire_bytes
            .checked_add((name.as_str().len() + 80 + encoded) as u64)
            .filter(|bytes| *bytes <= MAX_METADATA_BYTES)
            .ok_or_else(|| invalid("selected artifact metadata exceeds the backup wire budget"))?;
    }
    Ok(manifest)
}

impl crate::project::Project {
    pub fn backup_rollout_artifacts(
        &self,
        rollout: &str,
        id: Uuid,
        into: &Path,
        budget: Option<u64>,
    ) -> io::Result<PinBackupReceipt> {
        use crate::project_rollout::{generation, status};
        let metadata = self.info().root.join(crate::project::METADATA);
        let into_parent = into
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
            .canonicalize()?;
        if into_parent.starts_with(&metadata) {
            return Err(invalid(
                "rollout artifact backup cannot be placed inside Project metadata",
            ));
        }
        let store = RunStore::open_read_only(&metadata)?;
        let mut connection = store.connection()?;
        let tx = connection.transaction().map_err(sql_error)?;
        let current = status(&tx, rollout)?;
        let (release, evidence) = generation(&tx, &current.name, id)?;
        if evidence.identity()? != release || evidence.project != self.info().id {
            return Err(invalid(
                "rollout artifact backup does not match the exact Project release",
            ));
        }
        let trace = self.rollout_trace(&current.name, Some(id), false)?;
        if trace
            .generations
            .first()
            .is_none_or(|row| row.release != release)
        {
            return Err(invalid("rollout generation changed before artifact backup"));
        }
        let mut named = Vec::with_capacity(evidence.services.len());
        for service in &evidence.services {
            named.push((
                service.name.parse().map_err(io::Error::other)?,
                service.artifact.parse().map_err(io::Error::other)?,
            ));
        }
        let manifest = capture(
            &tx,
            named,
            Some(RolloutArtifactOrigin {
                project: evidence.project,
                rollout: current.name,
                generation: id,
                snapshot: evidence.snapshot,
                release,
            }),
        )?;
        tx.commit().map_err(sql_error)?;
        store.write_pin_backup(manifest, into, budget)
    }
}

fn canonical(manifest: &Manifest) -> io::Result<Vec<u8>> {
    let wire = serde_json::to_vec(manifest).map_err(io::Error::other)?;
    if wire.len() as u64 > MAX_METADATA_BYTES {
        return Err(invalid(
            "artifact pin backup metadata exceeds its wire budget",
        ));
    }
    Ok(wire)
}

fn open_record(directory: &Dir, name: &str) -> io::Result<fs::File> {
    let mut opts = OpenOptions::new();
    opts.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    opts.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
    let body = directory.open_with(name, &opts)?.into_std();
    if !body.metadata()?.is_file() {
        return Err(invalid("backup entry must be an ordinary file"));
    }
    Ok(body)
}

fn open_archive(path: &Path) -> io::Result<(Manifest, Vec<u8>, Dir)> {
    if !fs::symlink_metadata(path)?.is_dir() {
        return Err(invalid("artifact pin backup must be an ordinary directory"));
    }
    let directory = Dir::open_ambient_dir(path, ambient_authority())?;
    let wire = crate::io::read_bounded(open_record(&directory, MANIFEST)?, MAX_METADATA_BYTES)?;
    let manifest = decode_manifest(&wire)?;
    Ok((manifest, wire, directory))
}

fn decode_manifest(wire: &[u8]) -> io::Result<Manifest> {
    let manifest: Manifest = serde_json::from_slice(wire).map_err(io::Error::other)?;
    let pack: ObjectId = manifest.pack.parse().map_err(io::Error::other)?;
    if wire != canonical(&manifest)? || manifest.pack != pack.to_string() {
        return Err(invalid("artifact pin backup metadata is not canonical"));
    }
    Ok(manifest)
}

#[cfg(feature = "s3")]
pub(crate) const PIN_BACKUP_MANIFEST: &str = MANIFEST;
#[cfg(feature = "s3")]
pub(crate) const PIN_BACKUP_PAYLOAD: &str = PAYLOAD;

#[cfg(feature = "s3")]
pub(crate) struct PinBackupWire {
    pub manifest: String,
    pub receipt: PinBackupReceipt,
    pub payload: fs::File,
    pub bytes: u64,
    pub pack: ObjectId,
}

/// Inspect the pinned manifest without making a claim about any payload.
#[cfg(feature = "s3")]
pub(crate) fn inspect_pin_backup_wire(
    manifest: &str,
    expected: ObjectId,
) -> io::Result<PinBackupReceipt> {
    if manifest.len() as u64 > MAX_METADATA_BYTES {
        return Err(invalid(
            "artifact pin backup metadata exceeds its wire budget",
        ));
    }
    let wire = manifest.as_bytes();
    require_backup_id(wire, Some(expected))?;
    let manifest = decode_manifest(wire)?;
    let ids = manifest.inventory(u64::MAX)?;
    let mut observation = manifest.receipt(wire, &ids);
    observation.verified = false;
    Ok(observation)
}

#[cfg(feature = "s3")]
pub(crate) fn open_verified_pin_backup_transport(
    path: &Path,
    expected: ObjectId,
    budget: Option<u64>,
    admit_bytes: impl FnOnce(u64, &str) -> io::Result<()>,
) -> io::Result<PinBackupWire> {
    use std::io::{Seek, SeekFrom};
    let (manifest, wire, dir) = open_archive(path)?;
    require_backup_id(&wire, Some(expected))?;
    let ids = manifest.inventory(budget.unwrap_or(DEFAULT_ARTIFACT_BYTES))?;
    let receipt = manifest.receipt(&wire, &ids);
    let manifest_text = String::from_utf8(wire).map_err(io::Error::other)?;
    let mut payload = open_record(&dir, PAYLOAD)?;
    let bytes = payload.metadata()?.len();
    admit_bytes(bytes, &manifest_text)?;
    let pack_id: ObjectId = manifest.pack.parse().map_err(io::Error::other)?;
    let mut contents = BlobPack::open_inventory(payload.try_clone()?)?;
    check_index(&mut contents, &ids)?;
    contents.verify_catalog_identity(pack_id)?;
    drop(contents);
    payload.seek(SeekFrom::Start(0))?;
    Ok(PinBackupWire {
        manifest: manifest_text,
        receipt,
        payload,
        bytes,
        pack: pack_id,
    })
}

fn check_index(pack: &mut BlobPack, ids: &BTreeMap<ObjectId, u64>) -> io::Result<()> {
    if !pack
        .indexed_spans()
        .map(|(id, _)| id)
        .eq(ids.keys().copied())
    {
        return Err(invalid(
            "backup pack does not contain exactly the declared distinct payloads",
        ));
    }
    for (&id, &bytes) in ids {
        if pack.record_length(id)? != bytes {
            return Err(invalid(
                "backup pack payload length differs from its manifest",
            ));
        }
    }
    Ok(())
}

fn backup_id(wire: &[u8]) -> ObjectId {
    let mut h = blake3::Hasher::new_derive_key("ravel runtime artifact pin backup v1");
    h.update(wire);
    ObjectId(*h.finalize().as_bytes())
}

fn require_backup_id(wire: &[u8], expected: Option<ObjectId>) -> io::Result<()> {
    if expected.is_some_and(|id| backup_id(wire) != id) {
        return Err(invalid(
            "artifact backup differs from the exact expected backup",
        ));
    }
    Ok(())
}

pub fn verify_pin_backup(path: &Path, budget: Option<u64>) -> io::Result<PinBackupReceipt> {
    verify_pin_backup_expected(path, None, budget)
}

/// Verify a complete backup, optionally anchored to an independently saved receipt.
pub fn verify_pin_backup_expected(
    path: &Path,
    expected_backup: Option<ObjectId>,
    budget: Option<u64>,
) -> io::Result<PinBackupReceipt> {
    let (manifest, wire, directory) = open_archive(path)?;
    require_backup_id(&wire, expected_backup)?;
    let ids = manifest.inventory(budget.unwrap_or(DEFAULT_ARTIFACT_BYTES))?;
    let mut pack = BlobPack::open_inventory(open_record(&directory, PAYLOAD)?)?;
    check_index(&mut pack, &ids)?;
    pack.verify_catalog_identity(manifest.pack.parse().map_err(io::Error::other)?)?;
    Ok(manifest.receipt(&wire, &ids))
}

/// Recover one pinned artifact without hashing or inflating unrelated bodies.
pub fn recover_pin_artifact(
    backup: &Path,
    name: &BranchName,
    expect: ObjectId,
    into: &Path,
    budget: Option<u64>,
) -> io::Result<Artifact> {
    recover_pin_artifact_expected(backup, name, expect, None, into, budget)
}

/// Recover checked selected bytes, also binding the manifest and its recorded origin.
pub fn recover_pin_artifact_expected(
    backup: &Path,
    name: &BranchName,
    expect_artifact: ObjectId,
    expected_backup: Option<ObjectId>,
    into: &Path,
    budget: Option<u64>,
) -> io::Result<Artifact> {
    let selected =
        SelectedPinBackup::open(backup, name, expect_artifact, expected_backup, budget, None)?;
    materialize_selected(selected, into)
}

/// Verify only the exact file closure of one identified pinned artifact.
pub fn recover_pin_artifact_paths_expected(
    backup: &Path,
    name: &BranchName,
    expect_artifact: ObjectId,
    expected_backup: Option<ObjectId>,
    into: &Path,
    budget: Option<u64>,
    files: &[RepoPath],
) -> io::Result<ArtifactProjection> {
    let paths = exact_path_set(files)?;
    let picked = SelectedPinBackup::open(
        backup,
        name,
        expect_artifact,
        expected_backup,
        budget,
        Some(&paths),
    )?;
    let selected_unique_blob_bytes = picked.content.entries.values().sum();
    let selected_logical_bytes = picked
        .content
        .artifact
        .entries
        .iter()
        .map(|entry| entry.bytes)
        .sum();
    let artifact = materialize_selected(picked, into)?;
    Ok(ArtifactProjection {
        original_id: expect_artifact.to_string(),
        artifact,
        selected_logical_bytes,
        selected_unique_blob_bytes,
    })
}

fn materialize_selected(mut selected: SelectedPinBackup, into: &Path) -> io::Result<Artifact> {
    materialize_from_exact_bodies(selected.content.artifact, into, |id, expected, out| {
        feed_selected(&mut selected.pack, id, expected, |input| {
            io::copy(input, out)?;
            Ok(())
        })
    })
}

/// The exact, bounded selected archive closure. Unrelated bodies are not
/// read, and opening this input never creates a Runtime.
pub struct SelectedPinBackup {
    content: PinSelection,
    pack: BlobPack,
}

pub(crate) struct PinSelection {
    pub(crate) backup: ObjectId,
    pub(crate) name: BranchName,
    pub(crate) id: ObjectId,
    pub(crate) artifact: Artifact,
    pub(crate) entries: BTreeMap<ObjectId, u64>,
}

impl PinSelection {
    fn new(
        backup: ObjectId,
        name: &BranchName,
        id: ObjectId,
        artifact: Artifact,
    ) -> io::Result<Self> {
        let entries = artifact
            .entries
            .iter()
            .map(|entry| Ok((entry.blob.parse().map_err(io::Error::other)?, entry.bytes)))
            .collect::<io::Result<_>>()?;
        Ok(Self {
            backup,
            name: name.clone(),
            id,
            artifact,
            entries,
        })
    }
}

#[derive(Debug, Serialize)]
pub struct ImportedArtifactPin {
    pub backup: String,
    pub source_pin: String,
    pub pin: String,
    pub artifact: String,
    pub distinct_payloads: usize,
    pub distinct_payload_bytes: u64,
    pub created: bool,
}

impl SelectedPinBackup {
    pub fn open_exact(
        backup: &Path,
        name: &BranchName,
        expect_artifact: ObjectId,
        expect_backup: ObjectId,
        budget: Option<u64>,
    ) -> io::Result<Self> {
        Self::open(
            backup,
            name,
            expect_artifact,
            Some(expect_backup),
            budget,
            None,
        )
    }

    fn open(
        backup: &Path,
        name: &BranchName,
        expect_artifact: ObjectId,
        expect_backup: Option<ObjectId>,
        budget: Option<u64>,
        paths: Option<&std::collections::BTreeSet<&str>>,
    ) -> io::Result<Self> {
        let (manifest, wire, directory) = open_archive(backup)?;
        require_backup_id(&wire, expect_backup)?;
        let _ = manifest.inventory(u64::MAX)?;
        let artifact = take_pinned_artifact(manifest, name, expect_artifact, paths, budget)?;
        let content = PinSelection::new(backup_id(&wire), name, expect_artifact, artifact)?;
        let mut pack = BlobPack::open_inventory(open_record(&directory, PAYLOAD)?)?;
        for (&id, &size) in &content.entries {
            if pack.record_length(id)? != size {
                return Err(invalid(
                    "selected backup body differs from its declared length",
                ));
            }
        }
        Ok(Self { content, pack })
    }
}

fn take_pinned_artifact(
    mut manifest: Manifest,
    name: &BranchName,
    expect_artifact: ObjectId,
    paths: Option<&std::collections::BTreeSet<&str>>,
    budget: Option<u64>,
) -> io::Result<Artifact> {
    let selected = manifest.pins.get(name.as_str()).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "artifact retention pin is absent from backup",
        )
    })?;
    if selected != &expect_artifact.to_string() {
        return Err(invalid(
            "backup pin differs from the exact expected artifact",
        ));
    }
    let artifact = manifest
        .artifacts
        .remove(selected)
        .ok_or_else(|| invalid("selected artifact is absent from the backup"))?;
    let artifact = match paths {
        Some(selected) => artifact.select_files(selected)?,
        None => artifact,
    };
    artifact.require_byte_budget(budget.unwrap_or(DEFAULT_ARTIFACT_BYTES))?;
    Ok(artifact)
}

#[cfg(feature = "s3")]
pub(crate) fn select_pin_backup_manifest(
    manifest: &str,
    expected: ObjectId,
    pin: &BranchName,
    expect_artifact: ObjectId,
    files: Option<&[RepoPath]>,
    budget: Option<u64>,
) -> io::Result<(PinSelection, BTreeMap<ObjectId, u64>)> {
    if manifest.len() as u64 > MAX_METADATA_BYTES {
        return Err(invalid(
            "artifact pin backup metadata exceeds its wire budget",
        ));
    }
    let paths = files.map(exact_path_set).transpose()?;
    let wire = manifest.as_bytes();
    require_backup_id(wire, Some(expected))?;
    let manifest = decode_manifest(wire)?;
    let ids = manifest.inventory(u64::MAX)?;
    let artifact = take_pinned_artifact(manifest, pin, expect_artifact, paths.as_ref(), budget)?;
    Ok((
        PinSelection::new(expected, pin, expect_artifact, artifact)?,
        ids,
    ))
}

fn feed_selected<T>(
    pack: &mut BlobPack,
    id: ObjectId,
    expected: u64,
    consume: impl FnOnce(&mut dyn io::Read) -> io::Result<T>,
) -> io::Result<T> {
    pack.feed_record(id, |decoded, input| {
        if decoded != expected {
            return Err(invalid(
                "selected backup record length changed during recovery",
            ));
        }
        consume(input)
    })
}

type VerifyPinBody<'a> = dyn FnMut(&mut dyn io::Read) -> io::Result<()> + 'a;

impl RunStore {
    /// Import content and an explicit independent retention root atomically.
    /// No Run, approval, cache claim or deployment is imported.
    pub fn import_pinned_artifact(
        &self,
        selected: SelectedPinBackup,
        name: &BranchName,
    ) -> io::Result<ImportedArtifactPin> {
        let SelectedPinBackup { content, mut pack } = selected;
        self.install_pin_content(content, name, |id, size, verify| {
            feed_selected(&mut pack, id, size, verify)
        })
    }

    pub(crate) fn install_pin_content(
        &self,
        selected: PinSelection,
        name: &BranchName,
        mut supply: impl FnMut(ObjectId, u64, &mut VerifyPinBody<'_>) -> io::Result<()>,
    ) -> io::Result<ImportedArtifactPin> {
        if selected.artifact.id != selected.id.to_string() {
            return Err(invalid(
                "a partial projection cannot replace its original artifact pin",
            ));
        }
        use rusqlite::TransactionBehavior;
        let mut connection = self.connection()?;
        if connection.is_readonly("main").map_err(sql_error)? {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "artifact import requires a writable Runtime",
            ));
        }
        if census::exists(&connection, "artifact_retention_pins")? {
            pins::require_available(&connection, name, selected.id)?;
        }
        let pool = self.writable_artifact_pool()?;
        for (&id, &size) in &selected.entries {
            let mut verified = false;
            supply(id, size, &mut |input| {
                if verified {
                    return Err(invalid("artifact body was supplied more than once"));
                }
                pool.put_blob_expected(input, size, id)?;
                verified = true;
                Ok(())
            })?;
            if !verified {
                return Err(invalid("artifact source did not supply the checked body"));
            }
        }
        // A new Runtime or pool directory must also survive before its
        // SQLite metadata may point at the verified payload names.
        crate::pool::sync_dir(self.root())?;
        let owner = self
            .root()
            .parent()
            .ok_or_else(|| invalid("Runtime has no owner directory"))?;
        crate::pool::sync_dir(owner)?;
        crate::bundle::restore_cut("before-artifact-pin-import");
        let tx = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        store_manifest(&tx, selected.id, &selected.artifact)?;
        crate::bundle::restore_cut("during-artifact-pin-import");
        let created = pins::insert(&tx, name, selected.id)?;
        tx.commit().map_err(sql_error)?;
        Ok(ImportedArtifactPin {
            backup: selected.backup.to_string(),
            source_pin: selected.name.as_str().into(),
            pin: name.as_str().into(),
            artifact: selected.id.to_string(),
            distinct_payloads: selected.entries.len(),
            distinct_payload_bytes: selected.entries.values().sum(),
            created,
        })
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn pin_backup_deduplicates_and_recovers_exact_artifact_without_original_runtime() {
        let tmp = tempfile::tempdir().unwrap();
        let meta = tmp.path().join(".ravel");
        fs::create_dir(&meta).unwrap();
        let store = RunStore::open(&meta, true).unwrap();
        let pool = store.writable_artifact_pool().unwrap();
        let a = b"real referenced immutable image bytes";
        let b = b"another distinct pinned body";
        let first = pool.put_blob(a.as_slice(), a.len() as u64).unwrap();
        let second = pool.put_blob(b.as_slice(), b.len() as u64).unwrap();
        let item = |path: &str, id: ObjectId, bytes: usize| ArtifactEntry {
            path: path.to_owned(),
            bytes: bytes as u64,
            blob: id.to_string(),
            mode: 1,
        };
        let new = |entries: Vec<ArtifactEntry>| {
            let id = identity(&entries).unwrap();
            (
                id,
                Artifact {
                    id: id.to_string(),
                    entries,
                },
            )
        };
        let (one, image) = new(vec![
            item("assets/body", first, a.len()),
            item("mirror", first, a.len()),
        ]);
        let (two, other) = new(vec![
            item("distinct", second, b.len()),
            item("image", first, a.len()),
        ]);
        let mut db = store.connection().unwrap();
        let tx = db.transaction().unwrap();
        store_manifest(&tx, one, &image).unwrap();
        store_manifest(&tx, two, &other).unwrap();
        tx.commit().unwrap();
        let left = "release/left".parse().unwrap();
        let alias = "release/alias".parse().unwrap();
        let right = "release/right".parse().unwrap();
        store.pin_artifact(&left, one).unwrap();
        store.pin_artifact(&alias, one).unwrap();
        store.pin_artifact(&right, two).unwrap();
        let archive = tmp.path().join("backup");
        let pins = [right.clone(), left.clone(), alias];
        let distinct = (a.len() + b.len()) as u64;
        assert!(
            store
                .backup_artifact_pins(&pins, &archive, Some(distinct - 1))
                .is_err()
        );
        assert!(!archive.exists());
        let reported = store
            .backup_artifact_pins(&pins, &archive, Some(distinct))
            .unwrap();
        assert_eq!(
            (
                reported.names,
                reported.manifests,
                reported.distinct_payloads
            ),
            (3, 2, 2)
        );
        assert_eq!(reported.logical_payload_bytes, distinct);
        assert!(
            store
                .backup_artifact_pins(&pins, &archive, Some(distinct))
                .is_err()
        );
        drop(db);
        drop(pool);
        drop(store);
        fs::rename(&meta, tmp.path().join("runtime-offline")).unwrap();

        assert!(verify_pin_backup(&archive, Some(distinct - 1)).is_err());
        let verified = verify_pin_backup(&archive, Some(distinct)).unwrap();
        assert_eq!(verified.backup, reported.backup);
        let receiver = tmp.path().join("receiver");
        let known = reported.backup.parse().unwrap();
        let wrong = ObjectId([0; 32]);
        assert_eq!(
            verify_pin_backup_expected(&archive, Some(known), Some(distinct))
                .unwrap()
                .backup,
            reported.backup
        );
        let pack_path = archive.join(PAYLOAD);
        let parked = tmp.path().join("pack-not-openable");
        fs::rename(&pack_path, &parked).unwrap();
        for err in [
            verify_pin_backup_expected(&archive, Some(wrong), None).unwrap_err(),
            recover_pin_artifact_expected(&archive, &left, one, Some(wrong), &receiver, None)
                .unwrap_err(),
        ] {
            assert!(err.to_string().contains("exact expected backup"));
        }
        assert!(!receiver.exists());
        fs::rename(&parked, &pack_path).unwrap();
        assert!(recover_pin_artifact(&archive, &left, two, &receiver, None).is_err());
        assert!(!receiver.exists());
        assert!(
            recover_pin_artifact(
                &archive,
                &left,
                one,
                &receiver,
                Some((2 * a.len() - 1) as u64)
            )
            .is_err()
        );
        assert!(!receiver.exists());
        let recovered =
            recover_pin_artifact(&archive, &left, one, &receiver, Some((2 * a.len()) as u64))
                .unwrap();
        assert_eq!(recovered, image);
        assert_eq!(fs::read(receiver.join("assets/body")).unwrap(), a);
        assert_eq!(fs::read(receiver.join("mirror")).unwrap(), a);
        assert!(!receiver.join(".ravel").exists());
    }
}

#[cfg(all(
    test,
    feature = "s3",
    any(
        target_os = "linux",
        target_os = "macos",
        all(windows, feature = "windows-host")
    )
))]
mod provider_tests {
    use super::*;
    use crate::s3_remote::{S3Config, S3Remote};
    use std::io::Read;

    #[cfg(unix)]
    #[test]
    #[ignore = "child of the isolated RustFS interruption case"]
    fn resume_cut_child() {
        let Some(arguments) = std::env::var_os("RAVEL_TEST_EXACT_PIN_BACKUP_RESUME") else {
            return;
        };
        let fields: serde_json::Value =
            serde_json::from_str(&arguments.into_string().unwrap()).unwrap();
        let field = |key: &str| fields[key].as_str().unwrap();
        let config = S3Config {
            endpoint: field("endpoint"),
            bucket: field("bucket"),
            region: "us-east-1",
            prefix: field("prefix"),
        };
        S3Remote::open(&config)
            .unwrap()
            .fetch_pin_backup_resuming(
                field("backup").parse().unwrap(),
                Path::new(field("into")),
                None,
                None,
                Some(Path::new(field("resume"))),
            )
            .unwrap();
        panic!("missing native interruption cut");
    }

    #[cfg(unix)]
    fn exercise_resume(config: &S3Config<'_>, expected: ObjectId, wire: u64, scratch: &Path) {
        for (cut, exit, reused) in [("part", 97, 1), ("publication", 81, 2)] {
            let progress = scratch.join(format!("{cut}-resume"));
            let target = scratch.join(format!("{cut}-receiver"));
            let child_args = serde_json::json!({
                "endpoint":config.endpoint,"bucket":config.bucket,"prefix":config.prefix,
                "backup":expected.to_string(),"into":target,"resume":progress
            });
            // Each child only uses the test's private fixture and fresh target.
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child
                .args([
                    "--ignored",
                    "--exact",
                    "artifacts::pin_archive::provider_tests::resume_cut_child",
                ])
                .env("RAVEL_TEST_EXACT_PIN_BACKUP_RESUME", child_args.to_string());
            if cut == "part" {
                child.env("RAVEL_TEST_RESUME_PART_SCRATCH", "linked");
            } else {
                child.env("RAVEL_TEST_BUNDLE_CUT", "before-directory");
            }
            assert_eq!(child.output().unwrap().status.code(), Some(exit));
            assert!(!target.exists(), "{cut} exposed a partial output");
            let read_only = cut == "publication";
            let remote = S3Remote::open(config)
                .unwrap()
                .with_read_only_resume(read_only);
            let (receipt, stats) = remote
                .fetch_pin_backup_resuming(expected, &target, None, Some(wire), Some(&progress))
                .unwrap();
            let stats = stats.unwrap();
            assert_eq!(receipt.backup, expected.to_string());
            assert_eq!(
                (stats.reused_parts, stats.fetched_parts),
                (reused, 2 - reused)
            );
            println!(
                "Resumed {cut} cut: {} checked parts reused, {} fetched, read-only {read_only}",
                stats.reused_parts, stats.fetched_parts
            );
        }
    }

    #[test]
    #[ignore = "requires the isolated loopback RustFS fixture"]
    fn exact_pin_pack_roundtrip_against_real_rustfs() {
        let endpoint = std::env::var("RAVEL_S3_TEST_ENDPOINT").unwrap();
        assert!(
            endpoint
                .strip_prefix("http://127.0.0.1:")
                .is_some_and(|port| port.parse::<u16>().is_ok())
        );
        let bucket = std::env::var("RAVEL_S3_TEST_BUCKET").unwrap();
        let prefix = format!("ravel-pin-backup/{}", Uuid::new_v4());
        let config = S3Config {
            endpoint: &endpoint,
            bucket: &bucket,
            region: "us-east-1",
            prefix: &prefix,
        };
        let remote = S3Remote::initialize(&config).unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let tmp = scratch.path();
        let metadata = tmp.join(".ravel-project");
        fs::create_dir(&metadata).unwrap();
        let store = RunStore::open(&metadata, true).unwrap();
        let pool = store.writable_artifact_pool().unwrap();

        // Reproducible incompressible fixture requires multiple independently
        // checked wire parts. The separate executable/QOI holdout is real data.
        let size = (9 << 20) + 7;
        let mut data = vec![0; size];
        blake3::Hasher::new_derive_key("ravel test portable S3 input")
            .finalize_xof()
            .fill(&mut data);
        let object = pool.put_blob(data.as_slice(), size as u64).unwrap();
        let entries = vec![ArtifactEntry {
            path: "output.bin".into(),
            bytes: size as u64,
            blob: object.to_string(),
            mode: 1,
        }];
        let id = identity(&entries).unwrap();
        let mut db = store.connection().unwrap();
        let tx = db.transaction().unwrap();
        store_manifest(
            &tx,
            id,
            &Artifact {
                id: id.to_string(),
                entries,
            },
        )
        .unwrap();
        tx.commit().unwrap();
        drop(db);
        let primary = "release/primary".parse().unwrap();
        let alias = "release/alias".parse().unwrap();
        for name in [&primary, &alias] {
            store.pin_artifact(name, id).unwrap();
        }
        let archive = tmp.join("archive");
        let proof = store
            .backup_artifact_pins(&[primary, alias.clone()], &archive, None)
            .unwrap();
        drop(pool);
        drop(store);
        fs::rename(&metadata, tmp.join("runtime-offline")).unwrap();
        let expected = proof.backup.parse().unwrap();
        let wire = fs::metadata(archive.join(MANIFEST)).unwrap().len()
            + fs::metadata(archive.join(PAYLOAD)).unwrap().len();
        assert!(
            remote
                .push_pin_backup(&archive, expected, None, Some(wire - 1))
                .is_err()
        );
        let target = tmp.join("receiver");
        assert!(
            remote
                .fetch_pin_backup(expected, &target, None, None)
                .unwrap_err()
                .to_string()
                .contains("descriptor is unavailable")
        );
        assert!(!target.exists());
        let fresh = remote
            .push_pin_backup(&archive, expected, None, Some(wire))
            .unwrap();
        assert!(fresh.descriptor_new);
        assert_eq!(fresh.distinct_parts, 2);
        let inspection = remote
            .inspect_pin_backup(expected, Some(size as u64 - 1), Some(wire - 1))
            .unwrap();
        assert_eq!(inspection.encoded_transfer_bytes, wire);
        assert_eq!(inspection.manifest.logical_payload_bytes, size as u64);
        assert!(
            !inspection.manifest.verified && !inspection.artifact_fits && !inspection.transfer_fits
        );
        assert_eq!(
            (
                inspection.distinct_parts,
                inspection.part_requests_without_resume
            ),
            (2, 2)
        );
        let never = tmp.join("budget-refused-cache");
        assert!(
            remote
                .fetch_pin_backup_resuming(expected, &target, None, Some(wire - 1), Some(&never))
                .is_err()
        );
        assert!(!never.exists());
        let reused = remote
            .push_pin_backup(&archive, expected, None, Some(wire))
            .unwrap();
        assert!(!reused.descriptor_new);
        assert_eq!(reused.uploaded_bytes, 0);
        assert!(remote.branches().unwrap().is_empty());
        fs::rename(&archive, tmp.join("source-archive-offline")).unwrap();

        let batch_metadata = tmp.join("batch-runtime-metadata");
        fs::create_dir(&batch_metadata).unwrap();
        for budgets in [
            (Some(size as u64 - 1), Some(wire)),
            (Some(size as u64), Some(wire - 1)),
        ] {
            let failure = remote
                .import_pin_backup_all(expected, &batch_metadata, None, budgets)
                .unwrap_err();
            assert!(failure.to_string().contains("budget"), "{failure}");
            assert!(!batch_metadata.join("runtime").exists());
        }
        let namespace = "independent".parse().unwrap();
        let direct = remote
            .import_pin_backup_all(
                expected,
                &batch_metadata,
                Some(&namespace),
                (Some(size as u64), Some(wire)),
            )
            .unwrap();
        assert!(direct.whole_pack_verified);
        assert_eq!(direct.part_requests, 2);
        assert_eq!(
            direct.part_bytes,
            wire - fs::metadata(tmp.join("source-archive-offline/pins.json"))
                .unwrap()
                .len()
        );
        assert_eq!(direct.imported.created, 2);
        assert_eq!(direct.imported.distinct_payloads, 1);
        let destination = RunStore::open(&batch_metadata, false).unwrap();
        let listed = destination.artifact_retention_pins(None, 10).unwrap().pins;
        assert_eq!(listed[0].name, "independent/release/alias");
        assert_eq!(listed[1].name, "independent/release/primary");
        assert_eq!(listed[0].artifact, listed[1].artifact);
        destination.verify_artifact(id).unwrap();
        assert_eq!(
            destination
                .connection()
                .unwrap()
                .query_row("SELECT count(*) FROM runs", [], |row| row.get::<_, u64>(0))
                .unwrap(),
            0
        );
        for err in [
            remote
                .fetch_pin_backup(expected, &target, Some(size as u64 - 1), None)
                .unwrap_err(),
            remote
                .fetch_pin_backup(expected, &target, None, Some(wire - 1))
                .unwrap_err(),
        ] {
            assert!(err.to_string().contains("budget"));
            assert!(!target.exists());
        }
        let subset = tmp.join("projected-from-remote");
        let selection = ["output.bin".parse().unwrap()];
        assert!(
            remote
                .project_pin_backup(
                    expected,
                    &alias,
                    id,
                    &selection,
                    &subset,
                    (Some(size as u64), Some(wire - 1)),
                )
                .is_err()
        );
        assert!(!subset.exists());
        let projected = remote
            .project_pin_backup(
                expected,
                &alias,
                id,
                &selection,
                &subset,
                (Some(size as u64), Some(wire)),
            )
            .unwrap();
        assert!(!projected.whole_pack_verified);
        assert_eq!(projected.part_requests, 2);
        assert_eq!(projected.projection.original_id, id.to_string());
        assert_eq!(projected.projection.artifact.id, id.to_string());
        assert_eq!(fs::read(subset.join("output.bin")).unwrap(), data);

        let independent = tmp.join("independent-metadata");
        fs::create_dir(&independent).unwrap();
        let retained = "reviewed".parse().unwrap();
        let target_scope = || crate::s3_remote::PinImportTarget {
            metadata: &independent,
            name: &retained,
        };
        assert!(
            remote
                .import_pin_backup(
                    expected,
                    &alias,
                    id,
                    target_scope(),
                    (Some(size as u64 - 1), Some(wire)),
                )
                .is_err()
        );
        assert!(!independent.join("runtime").exists());
        let imported = remote
            .import_pin_backup(
                expected,
                &alias,
                id,
                target_scope(),
                (Some(size as u64), Some(wire)),
            )
            .unwrap();
        assert!(imported.pin.created);
        assert!(!imported.whole_pack_verified);
        assert_eq!(imported.part_requests, 2);
        let independent_runtime = RunStore::open_read_only(&independent).unwrap();
        assert_eq!(
            independent_runtime
                .verify_artifact(id)
                .unwrap()
                .entries
                .len(),
            1
        );

        let restored = remote
            .fetch_pin_backup(expected, &target, Some(size as u64), Some(wire))
            .unwrap();
        assert_eq!(restored.backup, proof.backup);
        assert_eq!(restored.pack, proof.pack);
        let out = tmp.join("artifact");
        recover_pin_artifact_expected(&target, &alias, id, Some(expected), &out, None).unwrap();
        let mut received = fs::File::open(out.join("output.bin")).unwrap();
        let mut chunk = vec![0; 1 << 16];
        for next in data.chunks(chunk.len()) {
            received.read_exact(&mut chunk[..next.len()]).unwrap();
            assert_eq!(next, &chunk[..next.len()]);
        }
        assert_eq!(received.read(&mut chunk[..1]).unwrap(), 0);
        assert!(!metadata.exists());
        assert!(!archive.exists());
        #[cfg(unix)]
        exercise_resume(&config, expected, wire, tmp);
        let no_room = tmp.join("empty-seed-refused");
        assert!(
            remote
                .prepare_pin_backup_seed(expected, &no_room, Some(0))
                .is_err()
        );
        assert!(!no_room.exists());
        let source = fs::read(target.join(PAYLOAD)).unwrap();
        for (label, budget, retained) in [("partial", 8 << 20, 1), ("whole", wire, 2)] {
            let seed = tmp.join(format!("{label}-portable-seed"));
            let builder = S3Remote::open(&config)
                .unwrap()
                .with_resume_byte_budget(Some(budget));
            let written = builder
                .prepare_pin_backup_seed(expected, &seed, Some(wire))
                .unwrap();
            assert_eq!(written.backup, expected.to_string());
            assert_eq!(
                (written.remote_pack_parts, written.retained_parts),
                (2, retained)
            );
            assert_eq!(written.complete_seed, retained == 2);
            assert!(
                builder
                    .prepare_pin_backup_seed(expected, &seed, Some(wire))
                    .is_err()
            );
            let read_only = S3Remote::open(&config).unwrap().with_read_only_resume(true);
            let replay = tmp.join(format!("{label}-read-only-receiver"));
            let (proof, stats) = read_only
                .fetch_pin_backup_resuming(expected, &replay, None, Some(wire), Some(&seed))
                .unwrap();
            let stats = stats.unwrap();
            assert_eq!(proof.backup, expected.to_string());
            assert_eq!(
                (stats.reused_parts, stats.fetched_parts),
                (retained as u64, 2 - retained as u64)
            );
            assert_eq!(fs::read(replay.join(PAYLOAD)).unwrap(), source);
            assert_eq!(fs::read_dir(&seed).unwrap().count(), retained + 1);
            assert!(!seed.join("resume.lock").exists());
            println!(
                "Prepared portable {label} seed and verified read-only reuse: {retained} cached parts, no writer."
            );
        }
        println!(
            "RustFS recovered {size} logical bytes, {wire} wire bytes, two parts and two names; no Runtime or local source archive"
        );
    }
}
