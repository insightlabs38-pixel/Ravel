//! Explicit content-only artifact exchange over the native S3 part store.
use super::{
    project_bank::PartWriter,
    repository_segments::{SegmentOwner, SegmentReader, decode_part_ids},
    resume::{ImmutableOutputKind, ImmutableOutputPin, PartStage, require_independent_paths},
    *,
};
use crate::{
    artifacts::{
        Artifact, DEFAULT_ARTIFACT_BYTES, identity, materialize_from_exact_bodies,
        require_output_modes,
    },
    path::RepoPath,
    run_store::RunStore,
};

use std::collections::BTreeSet;

// An artifact's checked local manifest and its separate Blob/part
// inventory share this envelope. The prior 1 MiB bound counted them
// as though the local manifest were the entire remote descriptor.
const DESCRIPTOR_LIMIT: usize = 4 * crate::artifacts::ARTIFACT_MANIFEST_BYTES;
const TRANSFER_BATCH_PARTS: usize = 16;
const TRANSFER_BATCH_BYTES: usize = 2 * PART;
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Descriptor {
    schema: u8,
    artifact: Artifact,
    blobs: Vec<Body>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Body {
    id: String,
    bytes: u64,
    parts: Vec<String>,
}

/// Durable descriptor publication and logical versus newly uploaded body bytes.
#[derive(Debug, Serialize)]
pub struct ArtifactTransfer {
    pub id: String,
    pub files: usize,
    pub distinct_blobs: usize,
    pub logical_bytes: u64,
    pub unique_body_bytes: u64,
    pub uploaded_body_bytes: u64,
    pub descriptor_new: bool,
}

/// A plain verified projection of content, never a Run or a full restoration
/// receipt. The projected content has its own identity.
#[derive(Debug, Serialize)]
pub struct ArtifactProjection {
    pub original_id: String,
    pub artifact: Artifact,
    pub selected_logical_bytes: u64,
    pub selected_unique_blob_bytes: u64,
}

fn inventory(artifact: &Artifact, expected: ObjectId) -> io::Result<BTreeMap<ObjectId, u64>> {
    artifact.validate_manifest_content()?;
    if artifact.id != expected.to_string() {
        return Err(invalid(
            "artifact manifest does not match the requested identity",
        ));
    }
    let mut blobs = BTreeMap::new();
    for entry in &artifact.entries {
        let id: ObjectId = entry.blob.parse().map_err(io::Error::other)?;
        if id.to_string() != entry.blob
            || blobs
                .insert(id, entry.bytes)
                .is_some_and(|len| len != entry.bytes)
        {
            return Err(invalid("artifact uses inconsistent Blob witnesses"));
        }
    }
    Ok(blobs)
}

impl S3Remote {
    fn artifact_key(&self, id: ObjectId) -> io::Result<Key> {
        self.transport.key(&format!("artifacts/v1/{id}"))
    }

    pub fn push_artifact(&self, store: &RunStore, id: ObjectId) -> io::Result<ArtifactTransfer> {
        self.push_artifact_with_budget(store, id, None)
    }

    pub fn push_artifact_with_budget(
        &self,
        store: &RunStore,
        id: ObjectId,
        budget: Option<u64>,
    ) -> io::Result<ArtifactTransfer> {
        self.push_artifact_with(store, id, budget, || {})
    }

    fn push_artifact_with(
        &self,
        store: &RunStore,
        id: ObjectId,
        budget: Option<u64>,
        before_publish: impl FnOnce(),
    ) -> io::Result<ArtifactTransfer> {
        let artifact = store.artifact(id)?;
        artifact.require_byte_budget(budget.unwrap_or(DEFAULT_ARTIFACT_BYTES))?;
        let blobs = inventory(&artifact, id)?;
        let maximum = self.segmented_blob_budget();
        if blobs.values().any(|&size| size > maximum) {
            return Err(invalid(
                "artifact Blob exceeds the configured remote segment profile",
            ));
        }
        let mut descriptor = Descriptor {
            schema: 1,
            artifact,
            blobs: blobs
                .iter()
                .map(|(id, &bytes)| Body {
                    id: id.to_string(),
                    bytes,
                    parts: Vec::new(),
                })
                .collect(),
        };
        // The empty-array descriptor already accounts for path escaping,
        // filenames and all lengths. Every part is a quoted 64-digit hex ID,
        // with one comma except before the first entry.
        let planned =
            descriptor
                .blobs
                .iter()
                .try_fold(encode(&descriptor)?.len() as u64, |size, body| {
                    let parts = body.bytes.div_ceil(PART as u64);
                    let len = parts
                        .checked_mul(67)
                        .ok_or_else(|| invalid("remote artifact part count overflow"))?;
                    size.checked_add(len.saturating_sub(1))
                        .filter(|&size| size <= DESCRIPTOR_LIMIT as u64)
                        .ok_or_else(|| invalid("remote artifact descriptor exceeds its bound"))
                })?;
        let pool = crate::pool::LoosePool::open_existing(&store.root().join("artifact-pool"))?;
        let key = self.artifact_key(id)?;
        let reconcile = self.transport.get(&key, DESCRIPTOR_LIMIT)?.is_some();
        if !reconcile {
            self.transport.require_conditional_puts()?;
        }
        let mut uploaded = 0;
        let mut queued = Vec::new();
        let mut queued_bytes = 0;
        let mut confirmed = BTreeSet::new();
        for ((blob, bytes), body) in blobs.iter().zip(&mut descriptor.blobs) {
            let mut writer = PartWriter::new(|data: Vec<u8>| {
                let part = blob_id(&data);
                if confirmed.insert(part) {
                    if queued.len() == TRANSFER_BATCH_PARTS
                        || queued_bytes + data.len() > TRANSFER_BATCH_BYTES
                    {
                        let (_, written) = self
                            .transport
                            .confirm_batch(std::mem::take(&mut queued), reconcile)?;
                        uploaded += written;
                        queued_bytes = 0;
                    }
                    queued_bytes += data.len();
                    queued.push((self.part_key(part)?, data));
                }
                body.parts.push(part.to_string());
                Ok(())
            });
            pool.copy_blob_sized(*blob, *bytes, &mut writer)?;
            writer.finish()?;
        }
        if !queued.is_empty() {
            let (_, written) = self.transport.confirm_batch(queued, reconcile)?;
            uploaded += written;
        }
        let raw = encode(&descriptor)?;
        if raw.len() as u64 != planned {
            return Err(invalid(
                "remote artifact descriptor length differs from the preflight",
            ));
        }
        before_publish();
        let (published, _) = self.transport.confirm_batch(vec![(key, raw)], reconcile)?;
        Ok(ArtifactTransfer {
            id: id.to_string(),
            files: descriptor.artifact.entries.len(),
            distinct_blobs: blobs.len(),
            logical_bytes: descriptor.artifact.entries.iter().map(|e| e.bytes).sum(),
            unique_body_bytes: blobs.values().sum(),
            uploaded_body_bytes: uploaded,
            descriptor_new: published == 1,
        })
    }

    /// Restore into a new ordinary directory, without importing Run receipts,
    /// attestation, a cache entry, a release, or any reference.
    pub fn fetch_artifact(&self, id: ObjectId, into: &Path) -> io::Result<Artifact> {
        self.fetch_artifact_with_budget(id, into, None)
    }

    pub fn fetch_artifact_with_budget(
        &self,
        id: ObjectId,
        into: &Path,
        budget: Option<u64>,
    ) -> io::Result<Artifact> {
        Ok(self.fetch_artifact_parts(id, into, None, budget)?.artifact)
    }

    /// Verify the complete descriptor but read only the Blobs for selected
    /// exact file paths; unrelated missing bodies do not become authoritative.
    pub fn fetch_artifact_paths(
        &self,
        id: ObjectId,
        into: &Path,
        paths: &[RepoPath],
    ) -> io::Result<ArtifactProjection> {
        self.fetch_artifact_paths_with_budget(id, into, paths, None)
    }

    pub fn fetch_artifact_paths_with_budget(
        &self,
        id: ObjectId,
        into: &Path,
        paths: &[RepoPath],
        budget: Option<u64>,
    ) -> io::Result<ArtifactProjection> {
        let selected = selected_paths(paths)?;
        self.fetch_artifact_parts(id, into, Some(&selected), budget)
    }

    pub fn fetch_artifact_resuming(
        &self,
        id: ObjectId,
        into: &Path,
        paths: &[RepoPath],
        budget: Option<u64>,
        resume: &Path,
    ) -> io::Result<(ArtifactProjection, ResumePartStats)> {
        let selected = if paths.is_empty() {
            None
        } else {
            Some(selected_paths(paths)?)
        };
        let (artifact, stats) =
            self.fetch_artifact_checked(id, into, selected.as_ref(), budget, Some(resume))?;
        Ok((
            artifact,
            stats.ok_or_else(|| invalid("missing verified artifact resume receipt"))?,
        ))
    }

    fn fetch_artifact_parts(
        &self,
        id: ObjectId,
        into: &Path,
        selected: Option<&std::collections::BTreeSet<&str>>,
        budget: Option<u64>,
    ) -> io::Result<ArtifactProjection> {
        Ok(self
            .fetch_artifact_checked(id, into, selected, budget, None)?
            .0)
    }

    fn fetch_artifact_checked(
        &self,
        id: ObjectId,
        into: &Path,
        selected: Option<&std::collections::BTreeSet<&str>>,
        budget: Option<u64>,
        resume: Option<&Path>,
    ) -> io::Result<(ArtifactProjection, Option<ResumePartStats>)> {
        if !cfg!(any(target_os = "linux", target_os = "macos", windows)) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "S3 artifact restore requires native no-replace directory publication",
            ));
        }
        match fs::symlink_metadata(into) {
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "artifact destination is occupied",
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let raw = self
            .transport
            .get(&self.artifact_key(id)?, DESCRIPTOR_LIMIT)?
            .ok_or_else(|| missing("remote artifact is unavailable"))?;
        let descriptor: Descriptor = decode(&raw.bytes)?;
        let exact = inventory(&descriptor.artifact, id)?;
        if descriptor.schema != 1 || exact.len() != descriptor.blobs.len() {
            return Err(invalid(
                "remote artifact inventory does not match its manifest",
            ));
        }
        let parts = exact
            .iter()
            .zip(&descriptor.blobs)
            .map(|((&id, &bytes), row)| {
                if row.id != id.to_string()
                    || row.bytes != bytes
                    || bytes > self.segmented_blob_budget()
                    || row.parts.len() as u64 != bytes.div_ceil(PART as u64)
                {
                    return Err(invalid("invalid remote artifact Blob inventory"));
                }
                Ok((
                    id,
                    bytes,
                    decode_part_ids(row.parts.iter().map(String::as_str))?,
                ))
            })
            .collect::<io::Result<Vec<_>>>()?;
        let value = if let Some(selected) = selected {
            let entries: Vec<_> = descriptor
                .artifact
                .entries
                .into_iter()
                .filter(|file| selected.contains(file.path.as_str()))
                .collect();
            if entries.len() != selected.len() {
                return Err(missing(
                    "one or more selected artifact paths are unavailable",
                ));
            }
            Artifact {
                id: identity(&entries)?.to_string(),
                entries,
            }
        } else {
            descriptor.artifact
        };
        value.require_byte_budget(budget.unwrap_or(DEFAULT_ARTIFACT_BYTES))?;
        require_output_modes(&value)?;
        let selected = inventory(&value, value.id.parse().map_err(io::Error::other)?)?;
        let cache = resume
            .map(|at| {
                require_independent_paths(into, at)?;
                PartStage::open_immutable_output(
                    at,
                    &ImmutableOutputPin::new(self.id, ImmutableOutputKind::Artifact, id),
                    self.resume_budget,
                )
            })
            .transpose()?;
        let mut by_blob: BTreeMap<_, _> = parts
            .into_iter()
            .filter(|(id, _, _)| selected.contains_key(id))
            .map(|(id, bytes, parts)| (id, (bytes, parts)))
            .collect();
        let selected_logical_bytes = value.entries.iter().map(|e| e.bytes).sum();
        let artifact = materialize_from_exact_bodies(value, into, |id, bytes, output| {
            let (exact, parts) = by_blob
                .remove(&id)
                .ok_or_else(|| invalid("selected artifact body is absent"))?;
            if exact != bytes {
                return Err(invalid(
                    "selected artifact body has a different exact length",
                ));
            }
            if bytes != 0 {
                let mut reader = SegmentReader::new(self, parts, bytes, SegmentOwner::Artifact)?
                    .with_resume(cache.as_ref());
                io::copy(&mut reader, output)?;
            }
            Ok(())
        })?;
        Ok((
            ArtifactProjection {
                original_id: id.to_string(),
                artifact,
                selected_logical_bytes,
                selected_unique_blob_bytes: selected.values().sum(),
            },
            cache.as_ref().map(PartStage::stats),
        ))
    }
}

fn selected_paths(paths: &[RepoPath]) -> io::Result<std::collections::BTreeSet<&str>> {
    let selected: std::collections::BTreeSet<_> = paths.iter().map(RepoPath::as_str).collect();
    if selected.is_empty() || selected.len() != paths.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "artifact selection requires distinct paths",
        ));
    }
    Ok(selected)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::{
        artifacts::{ArtifactEntry, identity},
        pool::LoosePool,
    };
    use object_store::memory::InMemory;

    #[test]
    fn many_output_files_roundtrip_across_multiple_verified_upload_batches() {
        let remote = S3Remote::create(Transport {
            store: Box::new(InMemory::new()),
            runtime: tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap(),
            prefix: Key::parse("wide-asset-proof").unwrap(),
        })
        .unwrap();
        let local = tempfile::tempdir().unwrap();
        let runtime = local.path().join("sender");
        fs::create_dir(&runtime).unwrap();
        let store = RunStore::open(&runtime, true).unwrap();
        let pool_path = local.path().join("pool");
        fs::create_dir(&pool_path).unwrap();
        let pool = LoosePool::open(&pool_path).unwrap();
        let mut entries = Vec::new();
        const FILES: usize = 3800;
        for n in 0..FILES {
            let content = format!("realistic assets have distinct bytes: {n:04}");
            let id = pool
                .put_blob(content.as_bytes(), content.len() as u64)
                .unwrap();
            entries.push(ArtifactEntry {
                path: format!("reference/api/deep/nested/portable-file-{n:04}.html"),
                mode: 1,
                bytes: content.len() as u64,
                blob: id.to_string(),
            });
        }
        let id = identity(&entries).unwrap();
        let artifact = Artifact {
            id: id.to_string(),
            entries,
        };
        store
            .import_cache_artifact_from_pool(&pool, &artifact)
            .unwrap();
        let key = remote.artifact_key(id).unwrap();
        let last = remote
            .part_key(artifact.entries.last().unwrap().blob.parse().unwrap())
            .unwrap();
        let first = remote
            .push_artifact_with(&store, id, None, || {
                assert!(
                    remote
                        .transport
                        .get(&key, DESCRIPTOR_LIMIT)
                        .unwrap()
                        .is_none()
                );
                assert!(remote.transport.get(&last, PART).unwrap().is_some());
            })
            .unwrap();
        assert_eq!(first.files, FILES);
        assert_eq!(first.uploaded_body_bytes, first.logical_bytes);
        let raw = remote
            .transport
            .get(&key, DESCRIPTOR_LIMIT)
            .unwrap()
            .unwrap();
        assert!(raw.bytes.len() > 1 << 20);
        let retry = remote.push_artifact(&store, id).unwrap();
        assert!(!retry.descriptor_new);
        assert_eq!(retry.uploaded_body_bytes, 0);
        fs::rename(&runtime, local.path().join("offline")).unwrap();
        let selected = artifact.entries.last().unwrap();
        let into = local.path().join("fresh");
        let receipt = remote
            .fetch_artifact_paths(id, &into, &[selected.path.parse().unwrap()])
            .unwrap();
        assert_eq!(receipt.original_id, id.to_string());
        assert_eq!(receipt.artifact.entries, [selected.clone()]);
        assert_eq!(
            fs::read(into.join(&selected.path)).unwrap(),
            format!("realistic assets have distinct bytes: {:04}", FILES - 1).as_bytes()
        );
    }

    #[test]
    fn publication_refuses_bad_parts_and_never_exposes_a_partial_artifact() {
        let remote = S3Remote::create(Transport {
            store: Box::new(InMemory::new()),
            runtime: tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap(),
            prefix: Key::parse("artifact-proof").unwrap(),
        })
        .unwrap();
        let local = tempfile::tempdir().unwrap();
        let body = vec![47u8; PART + 7];
        let full = blob_id(&body);
        let empty = blob_id(&[]);
        let pool = LoosePool::open(local.path()).unwrap();
        pool.put_blob_expected(body.as_slice(), body.len() as u64, full)
            .unwrap();
        pool.put_blob_expected(io::empty(), 0, empty).unwrap();
        let entries = [
            ("a.bin", full, body.len() as u64),
            ("more/copy.bin", full, body.len() as u64),
            ("zero", empty, 0),
        ]
        .into_iter()
        .map(|(path, id, bytes)| ArtifactEntry {
            path: path.into(),
            mode: 1,
            bytes,
            blob: id.to_string(),
        })
        .collect::<Vec<_>>();
        let id = identity(&entries).unwrap();
        let artifact = Artifact {
            id: id.to_string(),
            entries,
        };
        let runtime = local.path().join("source");
        fs::create_dir(&runtime).unwrap();
        let store = RunStore::open(&runtime, true).unwrap();
        store
            .import_cache_artifact_from_pool(&pool, &artifact)
            .unwrap();
        let key = remote.artifact_key(id).unwrap();
        assert!(
            remote
                .push_artifact_with_budget(&store, id, Some(2 * body.len() as u64 - 1))
                .is_err()
        );
        assert!(
            remote
                .transport
                .get(&key, DESCRIPTOR_LIMIT)
                .unwrap()
                .is_none()
        );
        assert!(
            remote
                .transport
                .get(&remote.part_key(blob_id(&body[..PART])).unwrap(), PART)
                .unwrap()
                .is_none()
        );
        let first = remote
            .push_artifact_with(&store, id, None, || {
                assert!(
                    remote
                        .transport
                        .get(&key, DESCRIPTOR_LIMIT)
                        .unwrap()
                        .is_none()
                );
                assert!(
                    remote
                        .transport
                        .get(&remote.part_key(blob_id(&body[..PART])).unwrap(), PART)
                        .unwrap()
                        .is_some()
                );
            })
            .unwrap();
        assert!(first.descriptor_new);
        assert_eq!(first.uploaded_body_bytes, body.len() as u64);
        assert_eq!(first.logical_bytes, 2 * body.len() as u64);
        let retry = remote.push_artifact(&store, id).unwrap();
        assert!(!retry.descriptor_new);
        assert_eq!(retry.uploaded_body_bytes, 0);

        fs::rename(&runtime, local.path().join("sender-offline")).unwrap();
        let dest = local.path().join("output");
        let too_small = remote
            .fetch_artifact_with_budget(id, &dest, Some(2 * body.len() as u64 - 1))
            .unwrap_err();
        assert!(too_small.to_string().contains("byte budget") && !dest.exists());
        assert_eq!(remote.fetch_artifact(id, &dest).unwrap(), artifact);
        assert_eq!(fs::read(dest.join("a.bin")).unwrap(), body);
        assert_eq!(fs::read(dest.join("more/copy.bin")).unwrap(), body);
        assert_eq!(fs::read(dest.join("zero")).unwrap(), b"");
        assert!(remote.fetch_artifact(id, &dest).is_err());

        let late = remote.part_key(blob_id(&body[PART..])).unwrap();
        remote
            .transport
            .put(&late, vec![99; 7], PutMode::Overwrite)
            .unwrap();
        let absent = local.path().join("absent");
        assert!(remote.fetch_artifact(id, &absent).is_err());
        assert!(!absent.exists());
        let stage = local.path().join("candidate-resume");
        assert!(
            remote
                .fetch_artifact_resuming(id, &absent, &[], None, &stage)
                .is_err()
        );
        assert!(!absent.exists());
        assert_eq!(
            fs::metadata(stage.join(format!("part-{}", blob_id(&body[..PART]))))
                .unwrap()
                .len(),
            PART as u64
        );
        remote
            .transport
            .put(&late, body[PART..].to_vec(), PutMode::Overwrite)
            .unwrap();
        let (resumed, stats) = remote
            .fetch_artifact_resuming(id, &absent, &[], None, &stage)
            .unwrap();
        assert_eq!(resumed.artifact, artifact);
        assert_eq!(stats.reused_bytes, PART as u64);
        assert_eq!(stats.fetched_bytes, 7);
        fs::remove_dir_all(&absent).unwrap();
        remote
            .transport
            .put(&late, vec![99; 7], PutMode::Overwrite)
            .unwrap();

        let choice = local.path().join("selected");
        let projection = remote
            .fetch_artifact_paths(id, &choice, &["zero".parse().unwrap()])
            .unwrap();
        assert_eq!(projection.original_id, id.to_string());
        assert_ne!(projection.artifact.id, projection.original_id);
        assert_eq!(projection.selected_unique_blob_bytes, 0);
        assert_eq!(projection.artifact.entries.len(), 1);
        assert_eq!(fs::read(choice.join("zero")).unwrap(), b"");
        assert!(!choice.join("a.bin").exists());
        for name in ["missing", "a.bin"] {
            assert!(
                remote
                    .fetch_artifact_paths(id, &absent, &[name.parse().unwrap()])
                    .is_err()
            );
            assert!(!absent.exists());
        }
        assert!(!fs::read_dir(local.path()).unwrap().flatten().any(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(".ravel-s3-artifact-")
        }));
    }
}
