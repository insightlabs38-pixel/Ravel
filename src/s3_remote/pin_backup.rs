//! Exact, immutable S3 transport for the two files of a portable pin backup.
use super::{
    project_bank::PartWriter,
    repository_segments::{SegmentOwner, SegmentReader, decode_part_ids},
    resume::{
        ImmutableOutputKind, ImmutableOutputPin, PartStage, plan_output_seed, publish_output_seed,
        require_independent_paths,
    },
    *,
};
use crate::artifacts::{
    DEFAULT_ARTIFACT_BYTES, PIN_BACKUP_MANIFEST, PIN_BACKUP_PAYLOAD, PinBackupReceipt,
    inspect_pin_backup_wire, open_verified_pin_backup_transport, verify_pin_backup_expected,
};
use std::{collections::BTreeSet, io::Read};

const MAX_DESCRIPTOR: usize = 40 << 20;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Descriptor {
    schema: u8,
    pub(super) manifest: String,
    pub(super) bytes: u64,
    parts: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct PinBackupTransfer {
    pub archive: PinBackupReceipt,
    pub distinct_parts: usize,
    pub uploaded_bytes: u64,
    pub descriptor_new: bool,
}

/// Verified manifest identity, declared transfer cost, and no payload claim.
#[derive(Debug, Serialize)]
pub struct PinBackupAdmission {
    pub manifest: PinBackupReceipt,
    pub descriptor_bytes: usize,
    pub encoded_transfer_bytes: u64,
    pub distinct_parts: usize,
    pub part_requests_without_resume: usize,
    pub artifact_byte_budget: u64,
    pub transfer_byte_budget: u64,
    pub artifact_fits: bool,
    pub transfer_fits: bool,
}

#[derive(Debug, Serialize)]
pub struct PinBackupSeedReceipt {
    pub backup: String,
    pub retained_parts: usize,
    pub retained_bytes: u64,
    pub remote_pack_parts: usize,
    pub complete_seed: bool,
}

pub(super) struct CheckedLayout {
    pub(super) descriptor: Descriptor,
    pub(super) parts: Vec<ObjectId>,
    pub(super) admission: PinBackupAdmission,
}

fn checked_part_layout(bytes: u64, parts: &[String]) -> io::Result<(Vec<ObjectId>, usize)> {
    if bytes == 0 || parts.len() as u64 != bytes.div_ceil(PART as u64) {
        return Err(invalid("S3 artifact backup part membership is invalid"));
    }
    let ids = decode_part_ids(parts.iter().map(String::as_str))?;
    let mut distinct = BTreeMap::new();
    let mut remaining = bytes;
    for &id in &ids {
        let next = remaining.min(PART as u64);
        if distinct
            .insert(id, next)
            .is_some_and(|previous| previous != next)
        {
            return Err(invalid(
                "S3 artifact backup assigns two lengths to one part",
            ));
        }
        remaining -= next;
    }
    Ok((ids, distinct.len()))
}

fn admit_wire_bytes(bytes: u64, manifest: &str, budget: Option<u64>) -> io::Result<()> {
    let wire = bytes.checked_add(manifest.len() as u64);
    if bytes == 0 || wire.is_none_or(|n| n > budget.unwrap_or(MAX_TOTAL)) {
        return Err(invalid(
            "S3 artifact backup exceeds its encoded transfer byte budget",
        ));
    }
    Ok(())
}

impl S3Remote {
    fn pin_backup_key(&self, expected: ObjectId) -> io::Result<Key> {
        self.transport
            .key(&format!("artifact-pin-backups/v1/{expected}"))
    }

    /// Publish only after verifying the entire backup and copying its exact native
    /// pack through the checked part path. The descriptor confers no authority.
    pub fn push_pin_backup(
        &self,
        at: &Path,
        expected: ObjectId,
        artifact_budget: Option<u64>,
        transfer_budget: Option<u64>,
    ) -> io::Result<PinBackupTransfer> {
        let wire = open_verified_pin_backup_transport(
            at,
            expected,
            artifact_budget,
            |bytes, manifest| admit_wire_bytes(bytes, manifest, transfer_budget),
        )?;
        let cap = wire.bytes.div_ceil(PART as u64);
        // The canonical manifest may require at most twice its raw bytes when
        // encoded as a JSON string; reserve descriptor growth before part I/O.
        let bound = (wire.manifest.len() as u64)
            .saturating_mul(2)
            .saturating_add(cap.saturating_mul(67))
            .saturating_add(512);
        if bound > MAX_DESCRIPTOR as u64 {
            return Err(invalid(
                "S3 artifact backup descriptor exceeds its wire limit",
            ));
        }
        let mut payload = wire.payload;
        let key = self.pin_backup_key(expected)?;
        let reconcile = self.transport.get(&key, MAX_DESCRIPTOR)?.is_some();
        if !reconcile {
            self.transport.require_conditional_puts()?;
        }
        let mut parts = Vec::with_capacity(cap as usize);
        let mut confirmed = BTreeSet::new();
        let mut uploaded_bytes = 0;
        let mut digest = blake3::Hasher::new();
        let mut writer = PartWriter::new(|part: Vec<u8>| {
            digest.update(&part);
            let id = blob_id(&part);
            if confirmed.insert(id) {
                let (_, uploaded) = self
                    .transport
                    .confirm_batch(vec![(self.part_key(id)?, part)], reconcile)?;
                uploaded_bytes += uploaded;
            }
            parts.push(id.to_string());
            Ok(())
        });
        if io::copy(&mut (&mut payload).take(wire.bytes), &mut writer)? != wire.bytes {
            return Err(invalid(
                "artifact backup pack changed length during transfer",
            ));
        }
        writer.finish()?;
        if ObjectId(*digest.finalize().as_bytes()) != wire.pack
            || io::Read::read(&mut payload, &mut [0])? != 0
        {
            return Err(invalid("artifact backup pack changed during transfer"));
        }
        let raw = encode(&Descriptor {
            schema: 1,
            manifest: wire.manifest,
            bytes: wire.bytes,
            parts,
        })?;
        if raw.len() > MAX_DESCRIPTOR {
            return Err(invalid(
                "S3 artifact backup descriptor exceeds its wire limit",
            ));
        }
        let (written, _) = self.transport.confirm_batch(vec![(key, raw)], reconcile)?;
        Ok(PinBackupTransfer {
            archive: wire.receipt,
            distinct_parts: confirmed.len(),
            uploaded_bytes,
            descriptor_new: written == 1,
        })
    }

    pub(super) fn read_pin_backup_layout(
        &self,
        expected: ObjectId,
        artifact_budget: Option<u64>,
        transfer_budget: Option<u64>,
    ) -> io::Result<CheckedLayout> {
        let wire = self
            .transport
            .get(&self.pin_backup_key(expected)?, MAX_DESCRIPTOR)?
            .ok_or_else(|| missing("S3 artifact backup descriptor is unavailable"))?;
        let descriptor: Descriptor = decode(&wire.bytes)?;
        if descriptor.schema != 1 || encode(&descriptor)? != wire.bytes {
            return Err(invalid("S3 artifact backup descriptor is not canonical"));
        }
        let manifest = inspect_pin_backup_wire(&descriptor.manifest, expected)?;
        let artifact_byte_budget = artifact_budget.unwrap_or(DEFAULT_ARTIFACT_BYTES);
        let transfer_byte_budget = transfer_budget.unwrap_or(MAX_TOTAL);
        let encoded_transfer_bytes = descriptor
            .bytes
            .checked_add(descriptor.manifest.len() as u64)
            .ok_or_else(|| invalid("S3 artifact backup encoded length overflow"))?;
        let (parts, distinct_parts) = checked_part_layout(descriptor.bytes, &descriptor.parts)?;
        let admission = PinBackupAdmission {
            artifact_fits: manifest.logical_payload_bytes <= artifact_byte_budget,
            transfer_fits: encoded_transfer_bytes <= transfer_byte_budget,
            manifest,
            descriptor_bytes: wire.bytes.len(),
            encoded_transfer_bytes,
            distinct_parts,
            part_requests_without_resume: parts.len(),
            artifact_byte_budget,
            transfer_byte_budget,
        };
        Ok(CheckedLayout {
            descriptor,
            parts,
            admission,
        })
    }

    /// Prepare a portable read-only seed for one exact offsite backup.
    /// No artifact recovery, Runtime, or mutable cache is published.
    pub fn prepare_pin_backup_seed(
        &self,
        expected: ObjectId,
        into: &Path,
        transfer_budget: Option<u64>,
    ) -> io::Result<PinBackupSeedReceipt> {
        match fs::symlink_metadata(into) {
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "seed destination is occupied",
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let CheckedLayout {
            descriptor,
            parts,
            admission,
        } = self.read_pin_backup_layout(expected, None, transfer_budget)?;
        let before_bodies = descriptor.manifest.len() as u64;
        let transfer_left = admission
            .transfer_byte_budget
            .checked_sub(before_bodies)
            .ok_or_else(|| invalid("backup manifest exceeds the seed transfer budget"))?;
        let mut remaining = descriptor.bytes;
        let planned = plan_output_seed(
            parts.iter().map(|&id| {
                let n = remaining.min(PART as u64);
                remaining -= n;
                (id, n as usize)
            }),
            self.resume_budget,
            transfer_left,
        );
        if planned.is_empty() {
            return Err(invalid("seed budgets do not admit any checked part"));
        }
        let info = PinBackupSeedReceipt {
            backup: expected.to_string(),
            retained_parts: planned.len(),
            retained_bytes: planned.iter().map(|(_, size)| *size as u64).sum(),
            remote_pack_parts: parts.len(),
            complete_seed: planned.len() == admission.distinct_parts,
        };
        publish_output_seed(
            into,
            &ImmutableOutputPin::new(self.id, ImmutableOutputKind::PinBackup, expected),
            &planned,
            self.resume_budget,
            |id, size| self.fetch_checked_part(id, size, SegmentOwner::PinBackup),
        )?;
        Ok(info)
    }

    /// Read exactly the named descriptor, without downloading any pack parts.
    pub fn inspect_pin_backup(
        &self,
        expected: ObjectId,
        artifact_budget: Option<u64>,
        transfer_budget: Option<u64>,
    ) -> io::Result<PinBackupAdmission> {
        self.read_pin_backup_layout(expected, artifact_budget, transfer_budget)
            .map(|proof| proof.admission)
    }

    /// Recover a new private directory only after verifying the pinned manifest,
    /// each fetched part, and the complete restored pack.
    pub fn fetch_pin_backup(
        &self,
        expected: ObjectId,
        into: &Path,
        artifact_budget: Option<u64>,
        transfer_budget: Option<u64>,
    ) -> io::Result<PinBackupReceipt> {
        self.fetch_pin_backup_resuming(expected, into, artifact_budget, transfer_budget, None)
            .map(|(result, _)| result)
    }

    /// Reuse checked parts only from an explicit cache pinned to this remote
    /// and archive identity; the final destination still needs full verification.
    pub fn fetch_pin_backup_resuming(
        &self,
        expected: ObjectId,
        into: &Path,
        artifact_budget: Option<u64>,
        transfer_budget: Option<u64>,
        resume: Option<&Path>,
    ) -> io::Result<(PinBackupReceipt, Option<ResumePartStats>)> {
        if !cfg!(any(target_os = "linux", target_os = "macos", windows)) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "S3 artifact backup fetch requires native no-replace publication",
            ));
        }
        match fs::symlink_metadata(into) {
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "backup destination is occupied",
                ));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        let CheckedLayout {
            descriptor,
            parts,
            admission,
        } = self.read_pin_backup_layout(expected, artifact_budget, transfer_budget)?;
        if !admission.artifact_fits {
            return Err(invalid(
                "S3 artifact backup exceeds its distinct logical artifact byte budget",
            ));
        }
        if !admission.transfer_fits {
            return Err(invalid(
                "S3 artifact backup exceeds its encoded transfer byte budget",
            ));
        }
        let cache = resume
            .map(|at| {
                require_independent_paths(into, at)?;
                PartStage::open_immutable_output(
                    at,
                    &ImmutableOutputPin::new(self.id, ImmutableOutputKind::PinBackup, expected),
                    self.resume_budget,
                )
            })
            .transpose()?;
        let result = crate::bundle::restore_new(
            into,
            |staging| {
                let mut file = fs::File::create_new(staging.join(PIN_BACKUP_PAYLOAD))?;
                let mut stream = SegmentReader::new_with_limit(
                    self,
                    parts,
                    descriptor.bytes,
                    SegmentOwner::PinBackup,
                    admission.transfer_byte_budget,
                )?
                .with_resume(cache.as_ref());
                if io::copy(&mut stream, &mut file)? != descriptor.bytes {
                    return Err(invalid(
                        "S3 artifact backup pack length differed from its descriptor",
                    ));
                }
                file.sync_all()?;
                drop(file);
                crate::io::publish_new(
                    &staging.join(PIN_BACKUP_MANIFEST),
                    descriptor.manifest.as_bytes(),
                )?;
                let proof = verify_pin_backup_expected(staging, Some(expected), artifact_budget)?;
                crate::io::sync_directory(staging)?;
                Ok(proof)
            },
            || {},
        )?;
        Ok((result, cache.as_ref().map(PartStage::stats)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pin_backup_layout_validates_shared_part_lengths_without_opening_bodies() {
        let first = ObjectId([1; 32]).to_string();
        let last = ObjectId([2; 32]).to_string();
        assert_eq!(
            checked_part_layout((2 * PART) as u64, &[first.clone(), first.clone()])
                .unwrap()
                .1,
            1
        );
        assert_eq!(
            checked_part_layout(PART as u64 + 1, &[first.clone(), last])
                .unwrap()
                .1,
            2
        );
        assert!(checked_part_layout(PART as u64 + 1, &[first.clone(), first]).is_err());
        assert!(checked_part_layout(1, &[]).is_err());
    }

    #[test]
    fn pin_backup_wire_budget_charges_metadata_and_refuses_overflow() {
        assert!(admit_wire_bytes(7, "abc", Some(10)).is_ok());
        assert!(admit_wire_bytes(7, "abc", Some(9)).is_err());
        assert!(admit_wire_bytes(0, "", Some(10)).is_err());
        assert!(admit_wire_bytes(u64::MAX, "x", Some(u64::MAX)).is_err());
    }
}
