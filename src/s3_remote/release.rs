//! Explicit immutable transfer of a verified static Project release archive.
use super::{
    project_bank::PartWriter,
    repository_segments::{SegmentOwner, SegmentReader, decode_part_ids},
    resume::{ImmutableOutputKind, ImmutableOutputPin, PartStage, require_independent_paths},
    *,
};
use crate::release_archive::{
    OutputProof, ReleaseArchiveAdmissionReport, ReleaseArchiveReceipt, ReleaseArchiveVerification,
    ReleaseSourceBudget, ReleaseSourceRecovery, ReleaseWireFile, WIRE_MANIFEST, WIRE_SOURCE,
    copy_verified_wire_file, open_wire_file, read_wire_manifest, release_wire_admission,
    release_wire_layout, release_wire_projection, release_wire_source,
    verify_static_generation_archive_profile,
};
use cap_std::{ambient_authority, fs::Dir};
use std::collections::BTreeSet;

const MAX_WIRE_DESCRIPTOR: usize = 8 << 20;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReleaseSourceForm {
    #[default]
    NativeProject,
    SealedCapsule,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireRelease {
    schema: u8,
    manifest: String,
    files: Vec<Parts>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Parts {
    path: String,
    parts: Vec<String>,
}
#[derive(Debug, Serialize)]
pub struct ReleaseTransfer {
    pub archive: ReleaseArchiveReceipt,
    pub distinct_parts: usize,
    pub uploaded_bytes: u64,
    pub descriptor_new: bool,
}
#[derive(Debug, Serialize)]
pub struct RemoteReleaseAdmission {
    pub manifest: ReleaseArchiveAdmissionReport,
    pub descriptor_bytes: usize,
    pub payload_bytes: u64,
    pub part_requests_without_resume: usize,
    pub distinct_parts: usize,
    pub distinct_part_bytes: u64,
    pub transfer_byte_budget: u64,
    pub payload_fits_transfer_byte_budget: bool,
}

fn require_new_release_destination(into: &Path) -> io::Result<()> {
    match fs::symlink_metadata(into) {
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "release destination is occupied",
        )),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

fn wire_bytes(sizes: impl IntoIterator<Item = u64>) -> io::Result<u64> {
    sizes.into_iter().try_fold(0u64, |total, size| {
        total
            .checked_add(size)
            .ok_or_else(|| invalid("S3 release payload bytes overflow"))
    })
}

fn checked_parts(
    descriptor: &WireRelease,
    layout: &BTreeMap<String, ReleaseWireFile>,
) -> io::Result<Vec<Vec<ObjectId>>> {
    if descriptor.schema != 1 || descriptor.files.len() != layout.len() {
        return Err(invalid("remote release file membership is invalid"));
    }
    layout
        .iter()
        .zip(&descriptor.files)
        .map(|((path, spec), entry)| {
            if path != &entry.path || entry.parts.len() as u64 != spec.bytes.div_ceil(PART as u64) {
                return Err(invalid(
                    "remote release part inventory differs from the verified manifest",
                ));
            }
            decode_part_ids(entry.parts.iter().map(String::as_str))
        })
        .collect()
}

impl S3Remote {
    fn admit_release_transfer(&self, sizes: impl IntoIterator<Item = u64>) -> io::Result<()> {
        if wire_bytes(sizes)? > self.release_transfer_byte_limit() {
            return Err(invalid("S3 release transfer exceeds its byte budget"));
        }
        Ok(())
    }

    fn release_archive_key(&self, id: ObjectId) -> io::Result<Key> {
        self.transport.key(&format!("release-archives/v1/{id}"))
    }

    fn read_release_descriptor(&self, id: ObjectId) -> io::Result<WireRelease> {
        self.read_release_descriptor_with_size(id)
            .map(|(descriptor, _)| descriptor)
    }

    fn read_release_descriptor_with_size(&self, id: ObjectId) -> io::Result<(WireRelease, usize)> {
        let remote = self
            .transport
            .get(&self.release_archive_key(id)?, MAX_WIRE_DESCRIPTOR)?
            .ok_or_else(|| missing("remote release archive is unavailable"))?;
        Ok((decode(&remote.bytes)?, remote.bytes.len()))
    }

    /// Validate the independently pinned descriptor and report transfer costs.
    /// No source or artifact part is requested and no destination is created.
    pub fn inspect_static_release(&self, id: ObjectId) -> io::Result<RemoteReleaseAdmission> {
        let (descriptor, descriptor_bytes) = self.read_release_descriptor_with_size(id)?;
        let (manifest, layout) = release_wire_admission(&descriptor.manifest, id)?;
        let part_sets = checked_parts(&descriptor, &layout)?;
        let mut distinct = BTreeMap::new();
        let mut requests = 0;
        for (file, parts) in layout.values().zip(part_sets) {
            requests += parts.len();
            let mut left = file.bytes;
            for part in parts {
                let next = left.min(PART as u64);
                if distinct
                    .insert(part, next)
                    .is_some_and(|prior| prior != next)
                {
                    return Err(invalid(
                        "release descriptor assigns conflicting lengths to one part",
                    ));
                }
                left -= next;
            }
        }
        let transfer_byte_budget = self.release_transfer_byte_limit();
        let payload_bytes = wire_bytes(layout.values().map(|file| file.bytes))?;
        Ok(RemoteReleaseAdmission {
            manifest,
            descriptor_bytes,
            payload_bytes,
            part_requests_without_resume: requests,
            distinct_parts: distinct.len(),
            distinct_part_bytes: wire_bytes(distinct.into_values())?,
            transfer_byte_budget,
            payload_fits_transfer_byte_budget: payload_bytes <= transfer_byte_budget,
        })
    }

    /// Compare exact sealed release metadata. Only two descriptor objects
    /// are read; part lists are not followed or treated as verified payload.
    pub fn compare_static_releases(
        &self,
        before: ObjectId,
        after: ObjectId,
        service: Option<&str>,
    ) -> io::Result<(crate::release_archive::ReleaseArchiveComparison, [usize; 2])> {
        let (old, old_bytes) = self.read_release_descriptor_with_size(before)?;
        let (new, new_bytes) = self.read_release_descriptor_with_size(after)?;
        if old.schema != 1 || new.schema != 1 {
            return Err(invalid(
                "remote release descriptor has an unsupported schema",
            ));
        }
        let comparison = crate::release_archive::compare_wire_release_archives(
            (&old.manifest, before),
            (&new.manifest, after),
            service,
        )?;
        Ok((comparison, [old_bytes, new_bytes]))
    }

    /// Fetch only selected exact release outputs, without retrieving the source
    /// capsule or registering its Run, release, or any deployment authority.
    pub fn fetch_release_outputs(
        &self,
        id: ObjectId,
        artifact: ObjectId,
        selected: &[crate::path::RepoPath],
        into: &Path,
        artifact_budget: Option<u64>,
    ) -> io::Result<OutputProof> {
        Ok(self
            .fetch_release_outputs_checked(id, artifact, selected, into, artifact_budget, None)?
            .0)
    }

    pub fn fetch_release_outputs_resuming(
        &self,
        id: ObjectId,
        artifact: ObjectId,
        selected: &[crate::path::RepoPath],
        into: &Path,
        artifact_budget: Option<u64>,
        resume: &Path,
    ) -> io::Result<(OutputProof, ResumePartStats)> {
        let (proof, stats) = self.fetch_release_outputs_checked(
            id,
            artifact,
            selected,
            into,
            artifact_budget,
            Some(resume),
        )?;
        Ok((
            proof,
            stats.ok_or_else(|| invalid("missing release output resume receipt"))?,
        ))
    }

    fn fetch_release_outputs_checked(
        &self,
        id: ObjectId,
        artifact: ObjectId,
        selected: &[crate::path::RepoPath],
        into: &Path,
        artifact_budget: Option<u64>,
        resume: Option<&Path>,
    ) -> io::Result<(OutputProof, Option<ResumePartStats>)> {
        if !cfg!(any(target_os = "linux", target_os = "macos", windows)) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "release transfer requires native no-replace publication",
            ));
        }
        require_new_release_destination(into)?;
        let descriptor = self.read_release_descriptor(id)?;
        let projection = release_wire_projection(
            &descriptor.manifest,
            id,
            artifact,
            selected,
            artifact_budget,
        )?;
        let layout = &projection.layout;
        self.admit_release_transfer(projection.bodies.values().map(|(_, bytes)| *bytes))?;
        let parts = checked_parts(&descriptor, layout)?;
        let mut by_path: BTreeMap<_, _> = layout.keys().zip(parts).collect();
        let cache = self.release_resume(into, id, resume)?;
        let mut bodies = projection.bodies;
        crate::artifacts::materialize_from_exact_bodies(
            projection.files,
            into,
            |body, bytes, output| {
                let (path, expected) = bodies.remove(&body).ok_or_else(|| {
                    invalid("selected release body is missing from the projection")
                })?;
                if expected != bytes {
                    return Err(invalid(
                        "selected release body has a different exact length",
                    ));
                }
                let parts = by_path.remove(&path).ok_or_else(|| {
                    invalid("selected release body is missing from the exact descriptor")
                })?;
                if bytes != 0 {
                    let mut reader = SegmentReader::new(self, parts, bytes, SegmentOwner::Release)?
                        .with_resume(cache.as_ref());
                    io::copy(&mut reader, output)?;
                }
                Ok(())
            },
        )?;
        Ok((projection.proof, cache.as_ref().map(PartStage::stats)))
    }

    fn release_resume(
        &self,
        into: &Path,
        id: ObjectId,
        resume: Option<&Path>,
    ) -> io::Result<Option<PartStage>> {
        resume
            .map(|at| {
                require_independent_paths(into, at)?;
                PartStage::open_immutable_output(
                    at,
                    &ImmutableOutputPin::new(self.id, ImmutableOutputKind::Release, id),
                    self.resume_budget,
                )
            })
            .transpose()
    }

    pub fn push_static_release(&self, root: &Path, id: ObjectId) -> io::Result<ReleaseTransfer> {
        self.push_static_release_with_artifact_budget(root, id, None)
    }

    pub fn push_static_release_with_artifact_budget(
        &self,
        root: &Path,
        id: ObjectId,
        artifact_budget: Option<u64>,
    ) -> io::Result<ReleaseTransfer> {
        self.push_static_release_with_budgets(
            root,
            id,
            artifact_budget,
            ReleaseSourceBudget::default(),
        )
    }

    pub fn push_static_release_with_budgets(
        &self,
        root: &Path,
        id: ObjectId,
        artifact_budget: Option<u64>,
        source_budget: ReleaseSourceBudget,
    ) -> io::Result<ReleaseTransfer> {
        self.push_static_release_profile(
            root,
            id,
            ReleaseArchiveVerification {
                artifact_budget,
                source_budget,
                packed_source: false,
            },
        )
    }

    /// Verify privately with the specified source layout; keep remote bytes identical.
    pub fn push_static_release_profile(
        &self,
        root: &Path,
        id: ObjectId,
        verification: ReleaseArchiveVerification,
    ) -> io::Result<ReleaseTransfer> {
        let ReleaseArchiveVerification {
            artifact_budget,
            source_budget,
            ..
        } = verification;
        let archive = Dir::open_ambient_dir(root, ambient_authority())?;
        let manifest = read_wire_manifest(&archive)?;
        let layout = release_wire_layout(&manifest, id, artifact_budget, source_budget)?;
        self.admit_release_transfer(layout.values().map(|file| file.bytes))?;
        let receipt = verify_static_generation_archive_profile(root, Some(id), None, verification)?;
        let key = self.release_archive_key(id)?;
        let reconcile = self.transport.get(&key, MAX_WIRE_DESCRIPTOR)?.is_some();
        if !reconcile {
            self.transport.require_conditional_puts()?;
        }
        let mut files = Vec::with_capacity(layout.len());
        let mut confirmed = BTreeSet::new();
        let mut uploaded = 0;
        for (path, size) in &layout {
            let mut parts = Vec::new();
            let mut writer = PartWriter::new(|data: Vec<u8>| {
                let id = blob_id(&data);
                if confirmed.insert(id) {
                    let (_, new) = self
                        .transport
                        .confirm_batch(vec![(self.part_key(id)?, data)], reconcile)?;
                    uploaded += new;
                }
                parts.push(id.to_string());
                Ok(())
            });
            copy_verified_wire_file(open_wire_file(&archive, path)?, &mut writer, size)?;
            writer.finish()?;
            files.push(Parts {
                path: path.clone(),
                parts,
            });
        }
        let raw = encode(&WireRelease {
            schema: 1,
            manifest,
            files,
        })?;
        if raw.len() > MAX_WIRE_DESCRIPTOR {
            return Err(invalid("remote release descriptor exceeds its bound"));
        }
        let (written, _) = self.transport.confirm_batch(vec![(key, raw)], reconcile)?;
        Ok(ReleaseTransfer {
            archive: receipt,
            distinct_parts: confirmed.len(),
            uploaded_bytes: uploaded,
            descriptor_new: written == 1,
        })
    }

    /// Restore the exact native Project without downloading any archived outputs.
    /// This independently verifies the source seal and config, not the full release.
    pub fn fetch_release_source(
        &self,
        id: ObjectId,
        into: &Path,
        source_budget: ReleaseSourceBudget,
        packed: bool,
        resume: Option<&Path>,
    ) -> io::Result<(ReleaseSourceRecovery, Option<ResumePartStats>)> {
        self.fetch_release_source_profile(
            id,
            into,
            source_budget,
            packed,
            resume,
            ReleaseSourceForm::NativeProject,
        )
    }

    /// A sealed source capsule preserves the original manifest and source bytes
    /// for independent offline comparison. It is not a complete release archive.
    pub fn fetch_release_source_profile(
        &self,
        id: ObjectId,
        into: &Path,
        source_budget: ReleaseSourceBudget,
        packed: bool,
        resume: Option<&Path>,
        form: ReleaseSourceForm,
    ) -> io::Result<(ReleaseSourceRecovery, Option<ResumePartStats>)> {
        if !cfg!(any(target_os = "linux", target_os = "macos", windows)) {
            return Err(invalid(
                "release source transfer requires atomic new-directory publication",
            ));
        }
        require_new_release_destination(into)?;
        let descriptor = self.read_release_descriptor(id)?;
        let (source, layout) = release_wire_source(&descriptor.manifest, id, source_budget)?;
        let all_parts = checked_parts(&descriptor, &layout)?;
        let ((_, spec), parts) = layout
            .iter()
            .zip(all_parts)
            .find(|((path, _), _)| path.as_str() == WIRE_SOURCE)
            .ok_or_else(|| invalid("release source is absent from its exact descriptor"))?;
        self.admit_release_transfer([spec.bytes])?;
        let cache = self.release_resume(into, id, resume)?;
        let mut body = SegmentReader::new(self, parts, spec.bytes, SegmentOwner::Release)?
            .with_resume(cache.as_ref());
        let proof = match form {
            ReleaseSourceForm::NativeProject => source.install(body, into, packed)?,
            ReleaseSourceForm::SealedCapsule => crate::bundle::restore_new(
                into,
                |private| {
                    // Verify the exact file that will become visible, rather
                    // than trusting a second remote read to match the first.
                    let path = private.join(WIRE_SOURCE);
                    {
                        let mut destination = fs::File::create_new(&path)?;
                        if io::copy(&mut body, &mut destination)? != spec.bytes {
                            return Err(invalid(
                                "release source wire length differed from its seal",
                            ));
                        }
                        destination.sync_all()?;
                    }
                    let check = tempfile::Builder::new()
                        .prefix(".source-proof-")
                        .tempdir_in(private)?;
                    let proof = source.install(
                        fs::File::open(&path)?,
                        &check.path().join("project"),
                        packed,
                    )?;
                    check.close()?;
                    crate::io::publish_new(
                        &private.join(WIRE_MANIFEST),
                        descriptor.manifest.as_bytes(),
                    )?;
                    #[cfg(unix)]
                    fs::File::open(private)?.sync_all()?;
                    Ok(proof)
                },
                || {},
            )?,
        };
        Ok((proof, cache.as_ref().map(PartStage::stats)))
    }

    /// Restore and verify an entire capsule before making its directory visible.
    /// A remote capsule never registers a Runtime or grants authority.
    pub fn fetch_static_release(
        &self,
        id: ObjectId,
        into: &Path,
    ) -> io::Result<ReleaseArchiveReceipt> {
        self.fetch_static_release_with_artifact_budget(id, into, None)
    }

    pub fn fetch_static_release_with_artifact_budget(
        &self,
        id: ObjectId,
        into: &Path,
        artifact_budget: Option<u64>,
    ) -> io::Result<ReleaseArchiveReceipt> {
        Ok(self
            .fetch_static_release_with_budgets(
                id,
                into,
                artifact_budget,
                ReleaseSourceBudget::default(),
                None,
            )?
            .0)
    }

    pub fn fetch_static_release_resuming(
        &self,
        id: ObjectId,
        into: &Path,
        artifact_budget: Option<u64>,
        resume: &Path,
    ) -> io::Result<(ReleaseArchiveReceipt, ResumePartStats)> {
        let (receipt, stats) = self.fetch_static_release_with_budgets(
            id,
            into,
            artifact_budget,
            ReleaseSourceBudget::default(),
            Some(resume),
        )?;
        Ok((
            receipt,
            stats.ok_or_else(|| invalid("missing static release resume receipt"))?,
        ))
    }

    pub fn fetch_static_release_with_budgets(
        &self,
        id: ObjectId,
        into: &Path,
        artifact_budget: Option<u64>,
        source_budget: ReleaseSourceBudget,
        resume: Option<&Path>,
    ) -> io::Result<(ReleaseArchiveReceipt, Option<ResumePartStats>)> {
        self.fetch_static_release_profile(
            id,
            into,
            ReleaseArchiveVerification {
                artifact_budget,
                source_budget,
                packed_source: false,
            },
            resume,
        )
    }

    /// Verify the reconstructed capsule in private scratch using the chosen
    /// source layout. Only the identical sealed capsule becomes visible.
    pub fn fetch_static_release_profile(
        &self,
        id: ObjectId,
        into: &Path,
        verification: ReleaseArchiveVerification,
        resume: Option<&Path>,
    ) -> io::Result<(ReleaseArchiveReceipt, Option<ResumePartStats>)> {
        let ReleaseArchiveVerification {
            artifact_budget,
            source_budget,
            ..
        } = verification;
        if !cfg!(any(target_os = "linux", target_os = "macos", windows)) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "release transfer requires native no-replace publication",
            ));
        }
        require_new_release_destination(into)?;
        let descriptor = self.read_release_descriptor(id)?;
        let layout = release_wire_layout(&descriptor.manifest, id, artifact_budget, source_budget)?;
        self.admit_release_transfer(layout.values().map(|file| file.bytes))?;
        let parts = checked_parts(&descriptor, &layout)?;
        let cache = self.release_resume(into, id, resume)?;
        let receipt = crate::bundle::restore_new(
            into,
            |private| {
                for ((path, spec), ids) in layout.iter().zip(parts) {
                    let dest = private.join(path);
                    fs::create_dir_all(
                        dest.parent()
                            .ok_or_else(|| invalid("release output parent missing"))?,
                    )?;
                    let mut file = fs::File::create_new(&dest)?;
                    if spec.bytes != 0 {
                        let mut input =
                            SegmentReader::new(self, ids, spec.bytes, SegmentOwner::Release)?
                                .with_resume(cache.as_ref());
                        if io::copy(&mut input, &mut file)? != spec.bytes {
                            return Err(invalid(
                                "recovered release file length differs from its manifest",
                            ));
                        }
                    }
                    if spec.executable {
                        crate::restore::apply_mode(&file, crate::format::Mode::Executable)?;
                    }
                    file.sync_all()?;
                }
                crate::io::publish_new(
                    &private.join(WIRE_MANIFEST),
                    descriptor.manifest.as_bytes(),
                )?;
                let verified = verify_static_generation_archive_profile(
                    private,
                    Some(id),
                    None,
                    verification,
                )?;
                #[cfg(unix)]
                sync_output_dirs(private)?;
                Ok(verified)
            },
            || {},
        )?;
        Ok((receipt, cache.as_ref().map(PartStage::stats)))
    }
}

#[cfg(unix)]
fn sync_output_dirs(at: &Path) -> io::Result<()> {
    for row in fs::read_dir(at)? {
        let row = row?;
        if row.file_type()?.is_dir() {
            sync_output_dirs(&row.path())?;
        }
    }
    fs::File::open(at)?.sync_all()
}
