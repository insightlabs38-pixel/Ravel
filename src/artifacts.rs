//! Verified immutable task outputs, with provenance kept separate from content.
use crate::{format::Mode, object::ObjectId, path::RepoPath, pool::LoosePool, run_store::RunStore};
use cap_fs_ext::DirExt;
#[cfg(any(unix, all(windows, feature = "windows-host")))]
use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
#[cfg(any(unix, all(windows, feature = "windows-host")))]
use rusqlite::TransactionBehavior;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, io, path::Path};
use uuid::Uuid;

mod census;
mod pin_archive;
mod pins;
#[cfg(any(unix, all(windows, feature = "windows-host")))]
mod tree_outputs;
pub(crate) use census::CensusObservation;
pub use census::{ArtifactCensus, ArtifactCensusIssue, ArtifactFootprint, ArtifactRoleCensus};
pub use pin_archive::{
    AdmittedPinBackupBatch, ImportedArtifactPin, ImportedArtifactPins, PinBackupReceipt,
    RolloutArtifactOrigin, RolloutArtifactPreview, RolloutArtifactPreviewProof, SelectedPinBackup,
    preview_rollout_artifact_backup, recover_pin_artifact, recover_pin_artifact_expected,
    recover_pin_artifact_paths_expected, verify_pin_backup, verify_pin_backup_expected,
};
#[cfg(feature = "s3")]
pub(crate) use pin_archive::{
    PIN_BACKUP_MANIFEST, PIN_BACKUP_PAYLOAD, PinBatch, PinSelection, inspect_pin_backup_wire,
    open_verified_pin_backup_transport, select_pin_backup_manifest,
};
pub use pins::{
    ArtifactPinChange, ArtifactPinChangeReceipt, ArtifactPinSetReceipt, ArtifactRetentionPage,
    ArtifactRetentionPin,
};

pub(crate) const ARTIFACT_MANIFEST_BYTES: usize = 1 << 20;
pub(crate) const DEFAULT_ARTIFACT_BYTES: u64 = 512 << 20;
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactEntry {
    pub path: String,
    pub bytes: u64,
    pub mode: u8,
    pub blob: String,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Artifact {
    pub id: String,
    pub entries: Vec<ArtifactEntry>,
}

#[derive(Debug, Serialize)]
pub struct RunOutputPin {
    pub run: Uuid,
    pub history: String,
    pub content: String,
    pub task: String,
    pub attempt: u32,
    pub artifact: String,
    pub retry_of: Option<Uuid>,
}
#[derive(Debug, Serialize)]
pub struct ArtifactUsage {
    pub artifact_links: usize,
    pub output_paths: usize,
    pub logical_output_bytes: u64,
    pub distinct_payloads: usize,
    pub unique_payload_bytes: u64,
    pub observed_files: usize,
    pub unavailable_files: usize,
    pub observed_file_bytes: u64,
    pub allocated_file_bytes: Option<u64>,
}

pub struct RunArtifactReport {
    pub outputs: Vec<(String, Artifact)>,
    pub usage: ArtifactUsage,
}

/// Verified selected file content, not a complete artifact or Run receipt.
#[derive(Debug, Serialize)]
pub struct ArtifactProjection {
    pub original_id: String,
    pub artifact: Artifact,
    pub selected_logical_bytes: u64,
    pub selected_unique_blob_bytes: u64,
}

pub(crate) fn exact_path_set(paths: &[RepoPath]) -> io::Result<std::collections::BTreeSet<&str>> {
    let selected: std::collections::BTreeSet<_> = paths.iter().map(RepoPath::as_str).collect();
    if selected.is_empty() || selected.len() != paths.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "artifact selection requires distinct paths",
        ));
    }
    Ok(selected)
}

/// Exact file bytes with their original manifest mode recorded separately.
#[derive(Debug, Serialize)]
pub struct PortableArtifactFile {
    pub artifact: String,
    pub source: ArtifactEntry,
    pub materialized_mode: &'static str,
}

impl Artifact {
    /// Validate identity alone. Callers that consume bodies must separately
    /// admit logical work against the budget for that operation.
    pub(crate) fn validate_manifest_content(&self) -> io::Result<()> {
        self.checked_identity().map(|_| ())
    }

    #[cfg(any(unix, feature = "signing"))]
    pub(crate) fn validate_manifest(&self) -> io::Result<()> {
        self.validate_manifest_content()?;
        self.require_byte_budget(DEFAULT_ARTIFACT_BYTES)
    }

    pub(crate) fn require_byte_budget(&self, budget: u64) -> io::Result<()> {
        self.entries.iter().try_fold(budget, |remaining, entry| {
            remaining
                .checked_sub(entry.bytes)
                .ok_or_else(|| invalid("artifact payload exceeds this operation's byte budget"))
        })?;
        Ok(())
    }

    pub(crate) fn select_files(
        self,
        selected: &std::collections::BTreeSet<&str>,
    ) -> io::Result<Self> {
        let entries: Vec<_> = self
            .entries
            .into_iter()
            .filter(|entry| selected.contains(entry.path.as_str()))
            .collect();
        if entries.len() != selected.len() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "one or more selected artifact paths are unavailable",
            ));
        }
        Ok(Self {
            id: identity(&entries)?.to_string(),
            entries,
        })
    }

    fn checked_identity(&self) -> io::Result<ObjectId> {
        let id = identity(&self.entries)?;
        if self.id != id.to_string() {
            return Err(invalid("artifact content identity mismatch"));
        }
        Ok(id)
    }
}

#[cfg(any(unix, all(windows, feature = "windows-host")))]
fn artifact_output_location<'path>(base: &Dir, path: &'path str) -> io::Result<(Dir, &'path str)> {
    let (parent, leaf) = path.rsplit_once('/').unwrap_or(("", path));
    let base = base.try_clone()?;
    let parent = if parent.is_empty() {
        base
    } else {
        crate::restore::open_parent(base, parent)?
    };
    Ok((parent, leaf))
}

impl RunStore {
    #[cfg(any(unix, all(windows, feature = "windows-host")))]
    pub(crate) fn capture_outputs(
        &self,
        run: Uuid,
        task: &crate::pipeline::Task,
        source: &Path,
    ) -> io::Result<Option<Artifact>> {
        if task.outputs.is_empty() {
            return Ok(None);
        }
        let root = Dir::open_ambient_dir(source, ambient_authority())?;
        let base = match &task.directory {
            Some(path) => crate::restore::open_parent(root, path)?,
            None => root,
        };
        let mut entries = if task.outputs.iter().any(|name| name.ends_with('/')) {
            let plan =
                tree_outputs::Plan::inspect(&base, &task.outputs, self.artifact_byte_budget)?;
            let pool = self.writable_artifact_pool()?;
            plan.capture(&base, &pool, &task.outputs, self.artifact_byte_budget)?
        } else {
            self.capture_literal_outputs(&base, task)?
        };
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        let id = identity(&entries)?;
        let artifact = Artifact {
            id: id.to_string(),
            entries,
        };
        let mut c = self.connection()?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(crate::repository::sql_error)?;
        store_manifest(&tx, id, &artifact)?;
        tx.execute(
            "INSERT INTO artifact_provenance VALUES(?1,?2,1,?3)",
            params![run.to_string(), task.name, &id.0[..]],
        )
        .map_err(crate::repository::sql_error)?;
        if tx.execute("UPDATE attempts SET state='succeeded',exit_code=0 WHERE run=?1 AND task=?2 AND attempt=1 AND state='running'",
            params![run.to_string(),task.name]).map_err(crate::repository::sql_error)?!=1{
            return Err(invalid("attempt changed before artifact publication"));
        }
        tx.commit().map_err(crate::repository::sql_error)?;
        Ok(Some(artifact))
    }

    #[cfg(any(unix, all(windows, feature = "windows-host")))]
    fn capture_literal_outputs(
        &self,
        base: &Dir,
        task: &crate::pipeline::Task,
    ) -> io::Result<Vec<ArtifactEntry>> {
        let mut opened = Vec::with_capacity(task.outputs.len());
        let mut remaining = self.artifact_byte_budget;
        let mut options = OpenOptions::new();
        options.read(true).follow(FollowSymlinks::No);
        for path in &task.outputs {
            let (parent, leaf) = artifact_output_location(base, path)?;
            if !parent.symlink_metadata(leaf)?.is_file() {
                return Err(invalid("artifact output must be an ordinary file"));
            }
            let file = parent.open_with(leaf, &options)?.into_std();
            let before = file.metadata()?;
            if !before.is_file() {
                return Err(invalid("artifact output is not a file"));
            }
            remaining = remaining
                .checked_sub(before.len())
                .ok_or_else(|| invalid("artifact outputs exceed this Run's total byte budget"))?;
            opened.push((path, file, before));
        }
        // Admit all bytes before publishing any. Preserve exact open file
        // handles, not one directory descriptor per output. Rewalk parents
        // from the captured task root for the final binding check.
        let pool = self.writable_artifact_pool()?;
        let mut entries = Vec::with_capacity(opened.len());
        for (path, mut file, before) in opened {
            let observed = same_file::Handle::from_file(file.try_clone()?)?;
            let blob = pool.put_blob(&mut file, before.len())?;
            let after = file.metadata()?;
            let (parent, leaf) = artifact_output_location(base, path)?;
            if !parent.symlink_metadata(leaf)?.is_file() {
                return Err(invalid("artifact output changed during capture"));
            }
            let current = parent.open_with(leaf, &options)?.into_std();
            if same_file::Handle::from_file(current)? != observed
                || before.len() != after.len()
                || before.modified()? != after.modified()?
                || crate::index::mode(&before) != crate::index::mode(&after)
            {
                return Err(invalid("artifact output changed during capture"));
            }
            entries.push(ArtifactEntry {
                path: path.clone(),
                bytes: before.len(),
                mode: crate::index::mode(&after) as u8,
                blob: blob.to_string(),
            });
        }
        Ok(entries)
    }

    fn writable_artifact_pool(&self) -> io::Result<LoosePool> {
        let pool_path = self.root().join("artifact-pool");
        match fs::create_dir(&pool_path) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e),
        }
        if !fs::symlink_metadata(&pool_path)?.is_dir() {
            return Err(invalid("artifact pool is not an ordinary directory"));
        }
        LoosePool::open(&pool_path)
    }

    #[cfg(unix)]
    pub(crate) fn import_cache_artifact(
        &self,
        source: &RunStore,
        artifact: &Artifact,
    ) -> io::Result<()> {
        artifact.validate_manifest()?;
        let id: ObjectId = artifact.id.parse().map_err(io::Error::other)?;
        if self
            .verify_artifact(id)
            .is_ok_and(|existing| existing == *artifact)
        {
            if source.verify_artifact(id)? != *artifact {
                return Err(invalid("donor artifact manifest changed"));
            }
            return Ok(());
        }
        let source = LoosePool::open_existing(&source.root().join("artifact-pool"))?;
        self.import_cache_artifact_from_pool(&source, artifact)
    }

    #[cfg(unix)]
    pub(crate) fn import_cache_artifact_from_pool(
        &self,
        source: &LoosePool,
        artifact: &Artifact,
    ) -> io::Result<()> {
        artifact.validate_manifest()?;
        let id: ObjectId = artifact.id.parse().map_err(io::Error::other)?;
        let destination = self.writable_artifact_pool()?;
        let mut sizes = std::collections::BTreeMap::new();
        destination.populate_provisional(|writer| {
            for entry in &artifact.entries {
                let blob = entry.blob.parse().map_err(io::Error::other)?;
                if let Some(prior) = sizes.insert(blob, entry.bytes) {
                    if prior != entry.bytes {
                        return Err(invalid("shared artifact record size differs"));
                    }
                    continue;
                }
                writer.copy_exact_blob(source, blob, |actual| {
                    if actual == entry.bytes {
                        Ok(())
                    } else {
                        Err(invalid("donor artifact record size differs"))
                    }
                })?;
            }
            Ok(())
        })?;
        let mut connection = self.connection()?;
        let tx = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(crate::repository::sql_error)?;
        store_manifest(&tx, id, artifact)?;
        tx.commit().map_err(crate::repository::sql_error)
    }

    pub fn run_artifacts(&self, run: Uuid) -> io::Result<Vec<(String, Artifact)>> {
        let c = self.connection()?;
        if !schema(&c)? {
            return Ok(Vec::new());
        }
        let mut q = c
            .prepare(
                "SELECT p.task,p.artifact,a.manifest
             FROM artifact_provenance p LEFT JOIN artifacts a ON p.artifact=a.id
             WHERE p.run=?1 ORDER BY p.task,p.attempt",
            )
            .map_err(crate::repository::sql_error)?;
        let rows = q
            .query_map([run.to_string()], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Vec<u8>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            })
            .map_err(crate::repository::sql_error)?;
        rows.map(|row| {
            let (task, raw, text) = row.map_err(crate::repository::sql_error)?;
            let text =
                text.ok_or_else(|| invalid("artifact provenance is missing its manifest"))?;
            Ok((task, decode_record(artifact_key(raw)?, &text)?))
        })
        .collect()
    }

    /// Verify the exact input provenance for a local preview. This does not
    /// attest the Run, grant release authority, or read the artifact bodies.
    pub fn preview_output_pin(
        &self,
        run: Uuid,
        task: &str,
        expected: ObjectId,
    ) -> io::Result<RunOutputPin> {
        let mut c = self.connection()?;
        let tx = c.transaction().map_err(crate::repository::sql_error)?;
        let receipt = Self::receipt_in(&tx, crate::run_store::version(&tx)?, run)?;
        if receipt.state != "succeeded" || !schema(&tx)? {
            return Err(invalid(
                "preview needs a successful Run with retained outputs",
            ));
        }
        let mut query = tx
            .prepare(
                "SELECT p.attempt,p.artifact,a.manifest FROM artifact_provenance p
                 LEFT JOIN artifacts a ON a.id=p.artifact
                 WHERE p.run=?1 AND p.task=?2 ORDER BY p.attempt LIMIT 2",
            )
            .map_err(crate::repository::sql_error)?;
        let mut rows = query
            .query(rusqlite::params![run.to_string(), task])
            .map_err(crate::repository::sql_error)?;
        let row = rows
            .next()
            .map_err(crate::repository::sql_error)?
            .ok_or_else(|| invalid("preview found no output for the exact Run task"))?;
        let attempt: u32 = row.get(0).map_err(crate::repository::sql_error)?;
        let raw: Vec<u8> = row.get(1).map_err(crate::repository::sql_error)?;
        let id = artifact_key(raw)?;
        let text: Option<String> = row.get(2).map_err(crate::repository::sql_error)?;
        if id != expected
            || !receipt
                .attempts
                .iter()
                .any(|a| a.task == task && a.attempt == attempt && a.state == "succeeded")
            || rows.next().map_err(crate::repository::sql_error)?.is_some()
        {
            return Err(invalid(
                "preview output differs from the pinned Run, task, or artifact",
            ));
        }
        decode_record(
            id,
            &text.ok_or_else(|| invalid("preview output lacks its artifact manifest"))?,
        )?;
        Ok(RunOutputPin {
            run,
            history: receipt.history,
            content: receipt.content,
            task: task.into(),
            attempt,
            artifact: id.to_string(),
            retry_of: receipt.retry_of,
        })
    }
    /// Report named loose artifact files for one Run. This is an observation,
    /// not a physical ownership or exclusive-retention estimate.
    pub fn run_artifacts_with_usage(&self, run: Uuid) -> io::Result<RunArtifactReport> {
        // Require an actual Run even when it has no artifact outputs.
        self.receipt(run)?;
        let outputs = self.run_artifacts(run)?;
        let mut usage = ArtifactUsage {
            artifact_links: outputs.len(),
            output_paths: 0,
            logical_output_bytes: 0,
            distinct_payloads: 0,
            unique_payload_bytes: 0,
            observed_files: 0,
            unavailable_files: 0,
            observed_file_bytes: 0,
            allocated_file_bytes: cfg!(unix).then_some(0),
        };
        let mut distinct = BTreeMap::new();
        for (_, artifact) in &outputs {
            for entry in &artifact.entries {
                usage.output_paths += 1;
                if usage.output_paths > 32_768 {
                    return Err(invalid("Run artifact usage exceeds the output-path budget"));
                }
                add_footprint(&mut usage.logical_output_bytes, entry.bytes)?;
                let id: ObjectId = entry.blob.parse().map_err(io::Error::other)?;
                match distinct.entry(id) {
                    std::collections::btree_map::Entry::Vacant(row) => {
                        add_footprint(&mut usage.unique_payload_bytes, entry.bytes)?;
                        row.insert(entry.bytes);
                    }
                    std::collections::btree_map::Entry::Occupied(row)
                        if *row.get() != entry.bytes =>
                    {
                        return Err(invalid(
                            "Run artifact manifests disagree about a payload length",
                        ));
                    }
                    _ => (),
                }
            }
        }
        usage.distinct_payloads = distinct.len();
        if !distinct.is_empty() {
            let metadata = self
                .root()
                .parent()
                .ok_or_else(|| invalid("runtime has no metadata parent"))?;
            let runtime = Dir::open_ambient_dir(metadata, ambient_authority())?
                .open_dir_nofollow("runtime")?;
            let objects = match runtime.open_dir_nofollow("artifact-pool") {
                Ok(pool) => match pool.open_dir_nofollow("objects") {
                    Ok(dir) => Some(dir),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                    Err(error) => return Err(error),
                },
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                Err(error) => return Err(error),
            };
            let mut shard_name = String::new();
            let mut shard = None;
            for id in distinct.keys() {
                let name = id.to_string();
                if shard_name.as_str() != &name[..2] {
                    shard_name.clear();
                    shard_name.push_str(&name[..2]);
                    shard = objects
                        .as_ref()
                        .and_then(|dir| dir.open_dir_nofollow(&shard_name).ok());
                }
                let Some(observed) = shard
                    .as_ref()
                    .and_then(|dir| dir.symlink_metadata(&name[2..]).ok())
                    .filter(|meta| meta.is_file())
                else {
                    usage.unavailable_files += 1;
                    continue;
                };
                usage.observed_files += 1;
                add_footprint(&mut usage.observed_file_bytes, observed.len())?;
                #[cfg(unix)]
                {
                    use cap_std::fs::MetadataExt;
                    usage.allocated_file_bytes = usage
                        .allocated_file_bytes
                        .zip(observed.blocks().checked_mul(512))
                        .and_then(|(sum, blocks)| sum.checked_add(blocks));
                }
            }
            if usage.unavailable_files != 0 {
                usage.allocated_file_bytes = None;
            }
        }
        Ok(RunArtifactReport { outputs, usage })
    }

    pub fn artifact(&self, id: ObjectId) -> io::Result<Artifact> {
        let c = self.connection()?;
        if !schema(&c)? {
            return Err(missing());
        }
        let text: String = c
            .query_row(
                "SELECT manifest FROM artifacts WHERE id=?1",
                [&id.0[..]],
                |r| r.get(0),
            )
            .optional()
            .map_err(crate::repository::sql_error)?
            .ok_or_else(missing)?;
        decode_record(id, &text)
    }
    /// Read one bounded output with its exact manifest and native content identity.
    #[cfg(unix)]
    pub(crate) fn observed_artifact_file(
        &self,
        run: Uuid,
        task: &str,
        selected: &RepoPath,
        max: usize,
    ) -> io::Result<(String, Vec<u8>)> {
        let db = self.connection()?;
        let (raw, manifest): (Vec<u8>, String) = db.query_row(
            "SELECT a.id,a.manifest FROM artifact_provenance p
             JOIN artifacts a ON p.artifact=a.id
             JOIN attempts t ON t.run=p.run AND t.task=p.task AND t.attempt=p.attempt
             WHERE p.run=?1 AND p.task=?2 AND p.attempt=1 AND t.state='succeeded' AND t.exit_code=0",
            params![run.to_string(), task], |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional().map_err(crate::repository::sql_error)?.ok_or_else(missing)?;
        let manifest = decode_record(artifact_key(raw)?, &manifest)?;
        let entry = manifest
            .entries
            .iter()
            .find(|entry| entry.path == selected.as_str())
            .ok_or_else(missing)?;
        let bytes: usize = entry.bytes.try_into().map_err(io::Error::other)?;
        if bytes > max {
            return Err(invalid(
                "dependency artifact exceeds the observation budget",
            ));
        }
        let id = entry.blob.parse().map_err(io::Error::other)?;
        let pool = LoosePool::open_existing(&self.root().join("artifact-pool"))?;
        let mut contents = Vec::with_capacity(bytes);
        pool.copy_blob_sized(id, entry.bytes, &mut contents)?;
        Ok((manifest.id, contents))
    }

    pub(crate) fn output_artifact_pool(&self) -> io::Result<LoosePool> {
        LoosePool::open_existing(&self.root().join("artifact-pool"))
    }

    pub fn verify_artifact(&self, id: ObjectId) -> io::Result<Artifact> {
        let artifact = self.artifact(id)?;
        artifact.require_byte_budget(self.artifact_byte_budget)?;
        let pool = LoosePool::open_existing(&self.root().join("artifact-pool"))?;
        verify_payloads(&pool, &artifact)?;
        Ok(artifact)
    }
    pub fn materialize_artifact(&self, id: ObjectId, into: &Path) -> io::Result<Artifact> {
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        {
            self.materialize_artifact_with(id, into, || {
                crate::bundle::restore_cut("before-artifact-export")
            })
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        {
            self.materialize_artifact_inner(id, into, false)
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    fn materialize_artifact_with(
        &self,
        id: ObjectId,
        into: &Path,
        before_publish: impl FnOnce(),
    ) -> io::Result<Artifact> {
        let value = self.artifact(id)?;
        value.require_byte_budget(self.artifact_byte_budget)?;
        let pool = LoosePool::open_existing(&self.root().join("artifact-pool"))?;
        materialize_from_pool(value, &pool, into, before_publish)
    }

    /// Recover exact bytes as an ordinary file even on a host that
    /// cannot reproduce the original executable mode.
    pub fn extract_artifact_file(
        &self,
        id: ObjectId,
        path: &RepoPath,
        into: &Path,
    ) -> io::Result<PortableArtifactFile> {
        let artifact = self.artifact(id)?;
        let item = artifact
            .entries
            .into_iter()
            .find(|item| item.path == path.as_str())
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotFound, "selected artifact file is absent")
            })?;
        if item.bytes > self.artifact_byte_budget {
            return Err(invalid(
                "selected artifact file exceeds this operation's byte budget",
            ));
        }
        if into.file_name().is_none() {
            return Err(invalid(
                "artifact file output needs a new named destination",
            ));
        }
        match fs::symlink_metadata(into) {
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "artifact file output is occupied",
                ));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let parent = into
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let mut output = tempfile::NamedTempFile::new_in(parent)?;
        let pool = self.output_artifact_pool()?;
        let blob = item.blob.parse().map_err(io::Error::other)?;
        pool.copy_blob_sized(blob, item.bytes, output.as_file_mut())?;
        // Preserve the temporary file's ordinary, non-executable mode.
        // Original artifact mode is carried in the receipt, not weakened
        // or asserted as a capability of the destination platform.
        output.as_file().sync_all()?;
        output.persist_noclobber(into).map_err(|e| e.error)?;
        crate::io::sync_directory(parent)?;
        Ok(PortableArtifactFile {
            artifact: id.to_string(),
            source: item,
            materialized_mode: "ordinary",
        })
    }

    /// Project selected literal file paths from a checked immutable
    /// manifest. Unselected payloads are neither read nor certified.
    pub fn materialize_artifact_paths(
        &self,
        id: ObjectId,
        into: &Path,
        paths: &[RepoPath],
    ) -> io::Result<ArtifactProjection> {
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        {
            let selected = exact_path_set(paths)?;
            let value = self.artifact(id)?.select_files(&selected)?;
            value.require_byte_budget(self.artifact_byte_budget)?;
            let mut seen = BTreeMap::new();
            for entry in &value.entries {
                if seen
                    .insert(entry.blob.as_str(), entry.bytes)
                    .is_some_and(|prior| prior != entry.bytes)
                {
                    return Err(invalid("selected artifact uses inconsistent Blob lengths"));
                }
            }
            let selected_unique_blob_bytes = seen.values().sum();
            let selected_logical_bytes = value.entries.iter().map(|entry| entry.bytes).sum();
            let pool = self.output_artifact_pool()?;
            let artifact = materialize_from_pool(value, &pool, into, || {
                crate::bundle::restore_cut("before-artifact-projection")
            })?;
            Ok(ArtifactProjection {
                original_id: id.to_string(),
                artifact,
                selected_unique_blob_bytes,
                selected_logical_bytes,
            })
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        {
            let _ = (id, into, paths);
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "artifact projection needs atomic no-replace directory publication",
            ))
        }
    }

    /// Backend startup owns its output path and does not mount it until copy verification succeeds.
    #[cfg(all(unix, feature = "backend"))]
    pub(crate) fn materialize_backend_artifact(
        &self,
        id: ObjectId,
        into: &Path,
    ) -> io::Result<Artifact> {
        self.materialize_artifact_inner(id, into, true)
    }

    #[cfg(any(
        all(unix, feature = "backend"),
        not(any(target_os = "linux", target_os = "macos", windows))
    ))]
    fn materialize_artifact_inner(
        &self,
        id: ObjectId,
        into: &Path,
        private: bool,
    ) -> io::Result<Artifact> {
        use std::io::Write;
        let value = self.artifact(id)?;
        value.require_byte_budget(self.artifact_byte_budget)?;
        let pool = LoosePool::open_existing(&self.root().join("artifact-pool"))?;
        if !private {
            verify_payloads(&pool, &value)?;
        }
        require_output_modes(&value)?;
        fs::create_dir(into)?;
        let mut cleanup = IncompletePrivateArtifact(private.then_some(into));
        let cap = Dir::open_ambient_dir(into, ambient_authority())?;
        let marker = ".ravel";
        let mut flag = cap.open_with(marker, OpenOptions::new().write(true).create_new(true))?;
        flag.write_all(b"Ravel artifact materialization incomplete.\n")?;
        flag.into_std().sync_all()?;
        for item in &value.entries {
            let (parent, leaf) = item.path.rsplit_once('/').unwrap_or(("", &item.path));
            let out = artifact_parent(&cap, parent)?;
            let private = format!(".ravel-artifact-{}", Uuid::new_v4());
            let mut file = out
                .open_with(&private, OpenOptions::new().write(true).create_new(true))?
                .into_std();
            let result = (|| {
                write_artifact_output(&pool, item, &mut file)?;
                drop(file);
                out.hard_link(&private, &out, leaf)
            })();
            let cleaned = out.remove_file(private);
            result.and(cleaned)?;
            #[cfg(unix)]
            out.open(".")?.into_std().sync_all()?;
        }
        cap.remove_file(marker)?;
        #[cfg(unix)]
        cap.open(".")?.into_std().sync_all()?;
        cleanup.0 = None;
        Ok(value)
    }
}

/// Write an independently verified artifact tree and publish it once.
#[cfg(any(feature = "s3", target_os = "linux", target_os = "macos", windows))]
pub(crate) fn materialize_from_pool(
    value: Artifact,
    pool: &LoosePool,
    into: &Path,
    before_publish: impl FnOnce(),
) -> io::Result<Artifact> {
    require_output_modes(&value)?;
    crate::bundle::restore_new(
        into,
        |stage| {
            let cap = Dir::open_ambient_dir(stage, ambient_authority())?;
            #[cfg(unix)]
            let mut dirs = std::collections::BTreeSet::new();
            for item in &value.entries {
                let (parent, leaf) = item.path.rsplit_once('/').unwrap_or(("", &item.path));
                let out = artifact_parent(&cap, parent)?;
                // The unused output tree is private; verify each body
                // once, while writing an ordinary independent file.
                let mut file = out
                    .open_with(leaf, OpenOptions::new().write(true).create_new(true))?
                    .into_std();
                write_artifact_output(pool, item, &mut file)?;
                #[cfg(unix)]
                if !parent.is_empty() {
                    dirs.extend(
                        parent
                            .match_indices('/')
                            .map(|(i, _)| &parent[..i])
                            .chain(std::iter::once(parent)),
                    );
                }
            }
            #[cfg(unix)]
            {
                // Reverse lexical order visits descendants before their parents.
                for relative in dirs.into_iter().rev() {
                    crate::restore::open_parent(cap.try_clone()?, relative)?
                        .open(".")?
                        .into_std()
                        .sync_all()?;
                }
                cap.open(".")?.into_std().sync_all()?;
            }
            Ok(value)
        },
        before_publish,
    )
}

/// Stream one verified copy of each immutable body directly into an
/// unpublished output tree. No second local pool holds the full download.
pub(crate) fn materialize_from_exact_bodies(
    value: Artifact,
    into: &Path,
    mut copy: impl FnMut(ObjectId, u64, &mut dyn io::Write) -> io::Result<()>,
) -> io::Result<Artifact> {
    use std::io::{Read, Seek, SeekFrom, Write};
    value.validate_manifest_content()?;
    require_output_modes(&value)?;
    let mut bodies = BTreeMap::<ObjectId, (u64, Vec<&ArtifactEntry>)>::new();
    for entry in &value.entries {
        let id = entry.blob.parse().map_err(io::Error::other)?;
        let (bytes, paths) = bodies.entry(id).or_insert((entry.bytes, Vec::new()));
        if *bytes != entry.bytes {
            return Err(invalid("one artifact body is assigned different lengths"));
        }
        paths.push(entry);
    }
    crate::bundle::restore_new(
        into,
        |private| {
            let root = Dir::open_ambient_dir(private, ambient_authority())?;
            #[cfg(unix)]
            let dirs: std::collections::BTreeSet<_> = value
                .entries
                .iter()
                .flat_map(|item| {
                    item.path
                        .match_indices('/')
                        .map(|(index, _)| &item.path[..index])
                })
                .collect();
            let open = |item: &ArtifactEntry, read: bool| -> io::Result<fs::File> {
                let (parent, leaf) = item.path.rsplit_once('/').unwrap_or(("", &item.path));
                Ok(artifact_parent(&root, parent)?
                    .open_with(
                        leaf,
                        OpenOptions::new().write(true).read(read).create_new(true),
                    )?
                    .into_std())
            };
            for (id, (bytes, paths)) in bodies {
                let (first, others) = paths
                    .split_first()
                    .ok_or_else(|| invalid("missing body path"))?;
                let mut primary = open(first, !others.is_empty())?;
                {
                    let mut checked = CheckedBodyWriter {
                        output: &mut primary,
                        hash: crate::object::blob_hasher(bytes),
                        remaining: bytes,
                    };
                    copy(id, bytes, &mut checked)?;
                    checked.flush()?;
                    if checked.remaining != 0 || checked.hash.finalize().as_bytes() != &id.0 {
                        return Err(invalid(
                            "downloaded output differs from the exact artifact Blob",
                        ));
                    }
                }
                let apply = |file: &fs::File, item: &ArtifactEntry| {
                    crate::restore::apply_mode(
                        file,
                        if item.mode == 2 {
                            Mode::Executable
                        } else {
                            Mode::File
                        },
                    )?;
                    file.sync_all()
                };
                apply(&primary, first)?;
                for item in others {
                    let mut output = open(item, false)?;
                    primary.seek(SeekFrom::Start(0))?;
                    if io::copy(&mut (&mut primary).take(bytes), &mut output)? != bytes {
                        return Err(invalid("verified staged output became shorter"));
                    }
                    apply(&output, item)?;
                }
            }
            #[cfg(unix)]
            {
                for path in dirs.into_iter().rev() {
                    crate::restore::open_parent(root.try_clone()?, path)?
                        .open(".")?
                        .into_std()
                        .sync_all()?;
                }
                root.open(".")?.into_std().sync_all()?;
            }
            Ok(())
        },
        || {},
    )?;
    Ok(value)
}

struct CheckedBodyWriter<'a> {
    output: &'a mut fs::File,
    hash: blake3::Hasher,
    remaining: u64,
}

impl io::Write for CheckedBodyWriter<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.len() as u64 > self.remaining {
            return Err(invalid(
                "downloaded output exceeds its declared Blob length",
            ));
        }
        let n = io::Write::write(self.output, data)?;
        self.hash.update(&data[..n]);
        self.remaining -= n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        io::Write::flush(self.output)
    }
}

fn add_footprint(total: &mut u64, amount: u64) -> io::Result<()> {
    *total = total
        .checked_add(amount)
        .ok_or_else(|| invalid("Run artifact footprint overflow"))?;
    Ok(())
}

pub(crate) fn require_output_modes(value: &Artifact) -> io::Result<()> {
    if !cfg!(unix)
        && value
            .entries
            .iter()
            .any(|item| item.mode == Mode::Executable as u8)
    {
        return Err(invalid(
            "cannot preserve executable artifact on this platform",
        ));
    }
    Ok(())
}

fn artifact_parent(root: &Dir, parent: &str) -> io::Result<Dir> {
    let mut out = root.try_clone()?;
    for part in parent.split('/').filter(|p| !p.is_empty()) {
        match out.create_dir(part) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e),
        }
        out = crate::restore::open_directory(out, part)?;
    }
    Ok(out)
}

fn write_artifact_output(
    pool: &LoosePool,
    item: &ArtifactEntry,
    file: &mut fs::File,
) -> io::Result<()> {
    pool.copy_blob_sized(
        item.blob.parse().map_err(io::Error::other)?,
        item.bytes,
        &mut *file,
    )?;
    crate::restore::apply_mode(file, Mode::try_from(item.mode).map_err(io::Error::other)?)?;
    file.sync_all()
}

#[cfg(any(
    all(unix, feature = "backend"),
    not(any(target_os = "linux", target_os = "macos", windows))
))]
struct IncompletePrivateArtifact<'a>(Option<&'a Path>);
#[cfg(any(
    all(unix, feature = "backend"),
    not(any(target_os = "linux", target_os = "macos", windows))
))]
impl Drop for IncompletePrivateArtifact<'_> {
    fn drop(&mut self) {
        if let Some(path) = self.0 {
            let _ = fs::remove_dir_all(path);
        }
    }
}

fn store_manifest(
    tx: &rusqlite::Transaction<'_>,
    id: ObjectId,
    artifact: &Artifact,
) -> io::Result<()> {
    let encoded = serde_json::to_string(artifact).map_err(io::Error::other)?;
    tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS artifacts(id BLOB PRIMARY KEY CHECK(length(id)=32),manifest TEXT NOT NULL) WITHOUT ROWID, STRICT;
             CREATE TABLE IF NOT EXISTS artifact_provenance(run TEXT NOT NULL REFERENCES runs(id),
              task TEXT NOT NULL,attempt INTEGER NOT NULL,artifact BLOB NOT NULL REFERENCES artifacts(id),
              PRIMARY KEY(run,task,attempt), FOREIGN KEY(run,task,attempt) REFERENCES attempts(run,task,attempt)) WITHOUT ROWID, STRICT;
             CREATE INDEX IF NOT EXISTS artifact_provenance_by_artifact
             ON artifact_provenance(artifact,run,task,attempt);"
        ).map_err(crate::repository::sql_error)?;
    tx.execute(
        "INSERT INTO artifacts VALUES(?1,?2) ON CONFLICT DO NOTHING",
        params![&id.0[..], encoded],
    )
    .map_err(crate::repository::sql_error)?;
    let existing: String = tx
        .query_row(
            "SELECT manifest FROM artifacts WHERE id=?1",
            [&id.0[..]],
            |r| r.get(0),
        )
        .map_err(crate::repository::sql_error)?;
    if existing != encoded {
        return Err(invalid(
            "stored artifact manifest does not match its identity",
        ));
    }
    Ok(())
}

fn verify_payloads(pool: &LoosePool, artifact: &Artifact) -> io::Result<()> {
    let mut bodies = std::collections::BTreeMap::new();
    for item in &artifact.entries {
        let id = item.blob.parse().map_err(io::Error::other)?;
        if bodies
            .insert(id, item.bytes)
            .is_some_and(|old| old != item.bytes)
        {
            return Err(invalid(
                "artifact paths disagree about the length of one Blob",
            ));
        }
    }
    for (id, bytes) in bodies {
        pool.copy_blob_sized(id, bytes, io::sink())?;
    }
    Ok(())
}

fn schema(c: &rusqlite::Connection) -> io::Result<bool> {
    c.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='artifacts' AND type='table')",
        [],
        |r| r.get(0),
    )
    .map_err(crate::repository::sql_error)
}
fn artifact_key(bytes: Vec<u8>) -> io::Result<ObjectId> {
    Ok(ObjectId(
        bytes
            .try_into()
            .map_err(|_| invalid("invalid artifact record key"))?,
    ))
}

pub(crate) fn decode_record(key: ObjectId, text: &str) -> io::Result<Artifact> {
    if text.len() > ARTIFACT_MANIFEST_BYTES {
        return Err(invalid("artifact manifest exceeds byte budget"));
    }
    let value: Artifact = serde_json::from_str(text).map_err(io::Error::other)?;
    if value.checked_identity()? != key {
        return Err(invalid("artifact record key does not match manifest"));
    }
    Ok(value)
}
fn charge_manifest_entry(remaining: &mut usize, path: &str) -> io::Result<()> {
    // Portable paths contain no JSON-escaped control characters, quotes or
    // backslashes. 128 bytes conservatively cover the remaining entry fields.
    *remaining = remaining
        .checked_sub(path.len() + 128)
        .ok_or_else(|| invalid("artifact entries exceed the manifest byte budget"))?;
    Ok(())
}

pub(crate) fn identity(entries: &[ArtifactEntry]) -> io::Result<ObjectId> {
    if entries.is_empty() {
        return Err(invalid("artifact entry count invalid"));
    }
    let mut h = blake3::Hasher::new();
    h.update(b"RAVEL\0ARTIFACT\0\x01");
    h.update(&(entries.len() as u32).to_le_bytes());
    // Distinct portable paths, plus the independently bounded wire manifest.
    let mut manifest_budget = ARTIFACT_MANIFEST_BYTES - 128;
    for entry in entries {
        charge_manifest_entry(&mut manifest_budget, &entry.path)?;
    }
    let mut last = "";
    let mut total = 0u64;
    let folded: std::collections::BTreeSet<_> = entries
        .iter()
        .map(|e| crate::path::portable_spelling(&e.path))
        .collect();
    if folded.len() != entries.len() {
        return Err(invalid("aliased artifact path"));
    }
    for entry in entries {
        entry.path.parse::<RepoPath>().map_err(io::Error::other)?;
        let key = crate::path::portable_spelling(&entry.path);
        if key
            .match_indices('/')
            .any(|(cut, _)| folded.contains(&key[..cut]))
        {
            return Err(invalid("artifact file/directory conflict"));
        }
        if entry.path.as_str() <= last || !matches!(entry.mode, 1 | 2) {
            return Err(invalid("artifact paths or modes are noncanonical"));
        }
        last = &entry.path;
        total = total
            .checked_add(entry.bytes)
            .ok_or_else(|| invalid("artifact byte count overflow"))?;
        let blob: ObjectId = entry.blob.parse().map_err(io::Error::other)?;
        h.update(&(entry.path.len() as u32).to_le_bytes());
        h.update(entry.path.as_bytes());
        h.update(&[entry.mode]);
        h.update(&entry.bytes.to_le_bytes());
        h.update(&blob.0);
    }
    Ok(ObjectId(*h.finalize().as_bytes()))
}
fn invalid(s: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, s)
}
fn missing() -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, "artifact does not exist")
}

#[cfg(all(test, unix, feature = "backend"))]
mod private_export_tests {
    use super::*;
    use crate::{format::Identity, repository::Repository, selector::Revision};

    #[test]
    fn private_backend_export_checks_every_byte_and_cleans_a_failed_candidate() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().join("repo");
        fs::create_dir(&root).unwrap();
        let repo = Repository::initialize(&root).unwrap();
        let branch = "main".parse().unwrap();
        fs::write(root.join("pipeline.toml"),
            "schema=1\nname='private-export'\n[[tasks]]\nname='build'\nargv=['/bin/sh','-c','printf first > a; printf second > z']\noutputs=['a','z']\n").unwrap();
        repo.stage_files(vec!["pipeline.toml".parse().unwrap()])
            .unwrap();
        let tip = repo
            .commit_staged(
                &branch,
                Identity {
                    name: b"Fixture".to_vec(),
                    email: b"fixture@example.test".to_vec(),
                    seconds: 1,
                    offset_minutes: 0,
                },
                b"private export".to_vec(),
            )
            .unwrap();
        let revision = Revision::Commit(tip);
        let definition = repo
            .pipeline_plan(&revision, &"pipeline.toml".parse().unwrap())
            .unwrap();
        let store = RunStore::open(&root.join(".ravel"), true).unwrap();
        let run = store
            .run_trusted_host(&definition, |into| {
                repo.materialize(&revision, into).map(|_| ())
            })
            .unwrap();
        assert_eq!(run.state, "succeeded");
        let artifact = store.run_artifacts(run.id).unwrap().remove(0).1;
        let id = artifact.id.parse().unwrap();

        let good = fixture.path().join("complete");
        store.materialize_backend_artifact(id, &good).unwrap();
        assert_eq!(fs::read(good.join("a")).unwrap(), b"first");
        assert_eq!(fs::read(good.join("z")).unwrap(), b"second");
        assert!(!good.join(".ravel").exists());
        assert!(store.materialize_backend_artifact(id, &good).is_err());
        assert_eq!(fs::read(good.join("a")).unwrap(), b"first");

        let blob = &artifact
            .entries
            .iter()
            .find(|entry| entry.path == "z")
            .unwrap()
            .blob;
        let record = store
            .root()
            .join("artifact-pool")
            .join("objects")
            .join(&blob[..2])
            .join(&blob[2..]);
        let mut data = fs::read(&record).unwrap();
        *data.last_mut().unwrap() ^= 1;
        fs::write(record, data).unwrap();
        let private = fixture.path().join("private-failed");
        assert!(store.materialize_backend_artifact(id, &private).is_err());
        assert!(!private.exists());
        let ordinary = fixture.path().join("public-failed");
        assert!(store.materialize_artifact(id, &ordinary).is_err());
        assert!(!ordinary.exists());
        assert_eq!(fs::read(good.join("z")).unwrap(), b"second");
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos", windows)))]
mod atomic_artifact_tests {
    use super::*;
    use std::{path::PathBuf, process::Command};

    fn fixture(base: &Path) -> (PathBuf, RunStore, Artifact) {
        let metadata = base.join("fixture");
        fs::create_dir(&metadata).unwrap();
        let store = RunStore::open(&metadata, true).unwrap();
        let directory = store.root().join("artifact-pool");
        fs::create_dir(&directory).unwrap();
        let pool = LoosePool::open(&directory).unwrap();
        let entries: Vec<_> = [
            ("a/deep/piece", b"same payload".as_slice()),
            ("a/twin", b"same payload".as_slice()),
            ("z/final", b"last payload".as_slice()),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, (path, bytes))| {
            let mode = if cfg!(unix) && i == 0 {
                Mode::Executable
            } else {
                Mode::File
            };
            ArtifactEntry {
                path: path.into(),
                bytes: bytes.len() as u64,
                mode: mode as u8,
                blob: pool
                    .put_blob(bytes, bytes.len() as u64)
                    .unwrap()
                    .to_string(),
            }
        })
        .collect();
        let key = identity(&entries).unwrap();
        let artifact = Artifact {
            id: key.to_string(),
            entries,
        };
        let c = store.connection().unwrap();
        // The portable private fixture seeds the same table as Run capture
        // without requiring a host executor on Windows.
        c.execute_batch("CREATE TABLE artifacts(id BLOB PRIMARY KEY CHECK(length(id)=32),manifest TEXT NOT NULL) WITHOUT ROWID, STRICT").unwrap();
        c.execute(
            "INSERT INTO artifacts VALUES(?1,?2)",
            rusqlite::params![&key.0[..], serde_json::to_string(&artifact).unwrap(),],
        )
        .unwrap();
        (metadata, store, artifact)
    }

    #[test]
    fn artifact_export_process_cut_child() {
        let Some(metadata) = std::env::var_os("RAVEL_TEST_ARTIFACT_STORE") else {
            return;
        };
        let output = std::env::var_os("RAVEL_TEST_ARTIFACT_OUTPUT").unwrap();
        let id = std::env::var("RAVEL_TEST_ARTIFACT_ID")
            .unwrap()
            .parse()
            .unwrap();
        RunStore::open(Path::new(&metadata), false)
            .unwrap()
            .materialize_artifact(id, Path::new(&output))
            .unwrap();
        panic!("artifact process cut did not fire");
    }

    #[test]
    fn complete_artifact_export_never_replaces_publishes_partial_or_aliases_output() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let (metadata, store, artifact) = fixture(root);
        let id = artifact.id.parse().unwrap();
        let export = root.join("cut-output");
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "artifacts::atomic_artifact_tests::artifact_export_process_cut_child",
            ])
            .env("RAVEL_TEST_ARTIFACT_STORE", metadata)
            .env("RAVEL_TEST_ARTIFACT_OUTPUT", &export)
            .env("RAVEL_TEST_ARTIFACT_ID", &artifact.id)
            .env("RAVEL_TEST_BUNDLE_CUT", "before-artifact-export")
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(81));
        assert!(!export.exists());
        for nonempty in [false, true] {
            let target = root.join(if nonempty { "occupied" } else { "empty" });
            let failed = store.materialize_artifact_with(id, &target, || {
                assert!(!target.exists());
                fs::create_dir(&target).unwrap();
                if nonempty {
                    fs::write(target.join("separate-owner"), b"keep").unwrap();
                }
            });
            assert!(failed.is_err());
            if nonempty {
                assert_eq!(fs::read(target.join("separate-owner")).unwrap(), b"keep");
            } else {
                assert_eq!(target.read_dir().unwrap().count(), 0);
            }
            assert!(!target.join("a").exists());
        }
        let damaged = &artifact.entries.last().unwrap().blob;
        let input = store
            .root()
            .join("artifact-pool/objects")
            .join(&damaged[..2])
            .join(&damaged[2..]);
        let exact = fs::read(&input).unwrap();
        let mut dirty = exact.clone();
        *dirty.last_mut().unwrap() ^= 1;
        fs::write(&input, dirty).unwrap();
        assert!(store.materialize_artifact(id, &export).is_err());
        assert!(!export.exists());
        fs::write(input, exact).unwrap();
        assert_eq!(store.materialize_artifact(id, &export).unwrap(), artifact);
        assert!(!export.join(".ravel").exists());
        let nested = export.join("a/deep/piece");
        let twin = export.join("a/twin");
        assert_eq!(fs::read(&nested).unwrap(), b"same payload");
        assert_eq!(fs::read(&twin).unwrap(), b"same payload");
        assert_eq!(fs::read(export.join("z/final")).unwrap(), b"last payload");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_ne!(
                fs::metadata(&nested).unwrap().permissions().mode() & 0o111,
                0
            );
            assert_eq!(fs::metadata(&twin).unwrap().permissions().mode() & 0o111, 0);
        }
        fs::write(nested, b"changed materialization").unwrap();
        assert_eq!(fs::read(twin).unwrap(), b"same payload");
        assert_eq!(store.verify_artifact(id).unwrap(), artifact);
        assert!(store.materialize_artifact(id, &export).is_err());
    }
}

#[cfg(test)]
mod recorded_identity_tests {
    use super::*;

    #[test]
    fn valid_manifest_requires_matching_record_key() {
        let entries = vec![ArtifactEntry {
            path: "result".into(),
            bytes: 6,
            mode: Mode::File as u8,
            blob: crate::object::blob_id(b"result").to_string(),
        }];
        let key = identity(&entries).unwrap();
        let artifact = Artifact {
            id: key.to_string(),
            entries,
        };
        let text = serde_json::to_string(&artifact).unwrap();
        assert_eq!(decode_record(key, &text).unwrap(), artifact);
        let wrong = crate::object::blob_id(b"unrelated output");
        assert_ne!(wrong, key);
        assert_eq!(
            decode_record(wrong, &text).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert!(artifact_key(vec![0; 31]).is_err());
    }
}

#[cfg(all(
    test,
    feature = "s3",
    any(target_os = "linux", target_os = "macos", windows)
))]
mod direct_output_tests {
    use super::*;

    #[test]
    fn direct_output_requires_exact_body_before_exposing_any_independent_file() {
        let scratch = tempfile::tempdir().unwrap();
        let bytes = b"hello artifact";
        let blob = crate::object::blob_id(bytes);
        let entries: Vec<_> = ["a", "nested/b"]
            .into_iter()
            .map(|path| ArtifactEntry {
                path: path.into(),
                bytes: bytes.len() as u64,
                mode: 1,
                blob: blob.to_string(),
            })
            .collect();
        let artifact = Artifact {
            id: identity(&entries).unwrap().to_string(),
            entries,
        };
        let dest = scratch.path().join("private-until-checked");
        let wrong = b"hello ArtIfact";
        assert_eq!(wrong.len(), bytes.len());
        assert!(
            materialize_from_exact_bodies(artifact.clone(), &dest, |_, _, file| {
                file.write_all(wrong)
            })
            .is_err()
        );
        assert!(!dest.exists());
        let mut reads = 0;
        materialize_from_exact_bodies(artifact, &dest, |id, length, output| {
            assert_eq!(id, blob);
            assert_eq!(length, bytes.len() as u64);
            reads += 1;
            output.write_all(bytes)
        })
        .unwrap();
        assert_eq!(reads, 1);
        fs::write(dest.join("a"), b"replaced only by the user").unwrap();
        assert_eq!(fs::read(dest.join("nested/b")).unwrap(), bytes);
    }
}

#[cfg(all(test, any(unix, windows)))]
mod portable_file_tests {
    use super::*;

    #[test]
    fn executable_artifact_payload_recovers_portably_without_losing_recorded_mode() {
        let t = tempfile::tempdir().unwrap();
        let metadata = t.path().join("owner");
        fs::create_dir(&metadata).unwrap();
        let writable = RunStore::open(&metadata, true).unwrap();
        let pool = writable.writable_artifact_pool().unwrap();
        let contents = b"fixture bytes with an executable manifest mode";
        let blob = pool
            .put_blob(contents.as_slice(), contents.len() as u64)
            .unwrap();
        let entry = ArtifactEntry {
            path: "nested/built".into(),
            bytes: contents.len() as u64,
            blob: blob.to_string(),
            mode: Mode::Executable as u8,
        };
        let entries = vec![entry.clone()];
        let id = identity(&entries).unwrap();
        let mut db = writable.connection().unwrap();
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

        let selected = "nested/built".parse().unwrap();
        let rejected = t.path().join("too-small");
        let reader = RunStore::open_read_only(&metadata).unwrap();
        let reader = reader.with_artifact_byte_budget(Some(contents.len() as u64 - 1));
        assert!(
            reader
                .extract_artifact_file(id, &selected, &rejected)
                .is_err()
        );
        assert!(!rejected.exists());
        let reader = reader.with_artifact_byte_budget(Some(contents.len() as u64));
        #[cfg(windows)]
        {
            let wrong_mode = t.path().join("cannot-restore-native-mode");
            assert!(reader.materialize_artifact(id, &wrong_mode).is_err());
            assert!(!wrong_mode.exists());
        }
        let output = t.path().join("ordinary-bytes");
        let receipt = reader
            .extract_artifact_file(id, &selected, &output)
            .unwrap();
        assert_eq!(receipt.artifact, id.to_string());
        assert_eq!(receipt.source, entry);
        assert_eq!(receipt.materialized_mode, "ordinary");
        assert_eq!(fs::read(&output).unwrap(), contents);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&output).unwrap().permissions().mode() & 0o177,
                0
            );
        }
        assert_eq!(
            reader
                .extract_artifact_file(id, &selected, &output)
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists,
        );
    }
}
