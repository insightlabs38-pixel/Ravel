//! Exact, immutable S3 transport for the two files of a portable pin backup.
use super::{
    project_bank::PartWriter,
    repository_segments::{SegmentOwner, SegmentReader, decode_part_ids},
    *,
};
use crate::artifacts::{
    PIN_BACKUP_MANIFEST, PIN_BACKUP_PAYLOAD, PinBackupReceipt, admit_pin_backup_wire,
    open_verified_pin_backup_transport, verify_pin_backup_expected,
};
use std::{collections::BTreeSet, io::Read};

const MAX_DESCRIPTOR: usize = 40 << 20;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Descriptor {
    schema: u8,
    manifest: String,
    bytes: u64,
    parts: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct PinBackupTransfer {
    pub archive: PinBackupReceipt,
    pub distinct_parts: usize,
    pub uploaded_bytes: u64,
    pub descriptor_new: bool,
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

    /// Recover a new private directory only after verifying the pinned manifest,
    /// each fetched part, and the complete restored pack.
    pub fn fetch_pin_backup(
        &self,
        expected: ObjectId,
        into: &Path,
        artifact_budget: Option<u64>,
        transfer_budget: Option<u64>,
    ) -> io::Result<PinBackupReceipt> {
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
        let wire = self
            .transport
            .get(&self.pin_backup_key(expected)?, MAX_DESCRIPTOR)?
            .ok_or_else(|| missing("S3 artifact backup descriptor is unavailable"))?;
        let descriptor: Descriptor = decode(&wire.bytes)?;
        if descriptor.schema != 1 || encode(&descriptor)? != wire.bytes {
            return Err(invalid("S3 artifact backup descriptor is not canonical"));
        }
        admit_pin_backup_wire(&descriptor.manifest, expected, artifact_budget)?;
        admit_wire_bytes(descriptor.bytes, &descriptor.manifest, transfer_budget)?;
        if descriptor.parts.len() as u64 != descriptor.bytes.div_ceil(PART as u64) {
            return Err(invalid("S3 artifact backup part membership is invalid"));
        }
        let parts = decode_part_ids(descriptor.parts.iter().map(String::as_str))?;
        crate::bundle::restore_new(
            into,
            |staging| {
                let mut file = fs::File::create_new(staging.join(PIN_BACKUP_PAYLOAD))?;
                let mut stream = SegmentReader::new_with_limit(
                    self,
                    parts,
                    descriptor.bytes,
                    SegmentOwner::PinBackup,
                    transfer_budget.unwrap_or(MAX_TOTAL),
                )?;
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
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pin_backup_wire_budget_charges_metadata_and_refuses_overflow() {
        assert!(admit_wire_bytes(7, "abc", Some(10)).is_ok());
        assert!(admit_wire_bytes(7, "abc", Some(9)).is_err());
        assert!(admit_wire_bytes(0, "", Some(10)).is_err());
        assert!(admit_wire_bytes(u64::MAX, "x", Some(u64::MAX)).is_err());
    }
}
