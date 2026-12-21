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

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ChannelRecord {
    schema: u8,
    remote: Uuid,
    generation: Uuid,
    name: String,
    backup: String,
}

#[derive(Debug, Serialize)]
pub struct PinBackupChannel {
    pub name: String,
    pub remote: Uuid,
    pub generation: Uuid,
    pub backup: String,
    /// A channel lookup does not read or validate the referred backup's body.
    pub payload_verified: bool,
}

#[derive(Debug, Serialize)]
pub struct PinBackupChannelTransfer {
    pub transfer: PinBackupTransfer,
    pub channel: PinBackupChannel,
    pub channel_changed: bool,
}

struct ObservedChannel {
    value: ChannelRecord,
    backup: ObjectId,
    version: UpdateVersion,
}

impl From<ChannelRecord> for PinBackupChannel {
    fn from(value: ChannelRecord) -> Self {
        Self {
            name: value.name,
            remote: value.remote,
            generation: value.generation,
            backup: value.backup,
            payload_verified: false,
        }
    }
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

    fn pin_backup_channel_key(&self, channel: &BranchName) -> io::Result<Key> {
        self.transport
            .key(&format!("artifact-pin-channels/v1/{}", channel.as_str()))
    }

    fn read_pin_backup_channel(&self, channel: &BranchName) -> io::Result<Option<ObservedChannel>> {
        let key = self.pin_backup_channel_key(channel)?;
        let Some(raw) = self.transport.get(&key, MAX_CONTROL)? else {
            return Ok(None);
        };
        let value: ChannelRecord = decode(&raw.bytes)?;
        let backup: ObjectId = value.backup.parse().map_err(io::Error::other)?;
        if value.schema != 1
            || value.remote != self.id()
            || value.generation.is_nil()
            || value.name != channel.as_str()
            || backup.to_string() != value.backup
            || encode(&value)? != raw.bytes
        {
            return Err(invalid("S3 artifact backup channel has an invalid binding"));
        }
        Ok(Some(ObservedChannel {
            value,
            backup,
            version: raw.version,
        }))
    }

    /// Inspect a mutable channel without listing, downloading or implicitly
    /// approving its artifact backup.
    pub fn pin_backup_channel(&self, channel: &BranchName) -> io::Result<Option<PinBackupChannel>> {
        Ok(self
            .read_pin_backup_channel(channel)?
            .map(|row| row.value.into()))
    }

    /// Advance the exact named offsite recovery point after full checked
    /// immutable publication. Absence is a checked creation condition.
    pub fn push_pin_backup_channel(
        &self,
        at: &Path,
        backup: ObjectId,
        channel: &BranchName,
        previous: Option<ObjectId>,
        budgets: (Option<u64>, Option<u64>),
    ) -> io::Result<PinBackupChannelTransfer> {
        let (observed, mode) = self.plan_channel_advance(channel, previous, backup)?;
        let transfer =
            self.push_pin_backup_with(at, backup, budgets.0, budgets.1, mode.is_some())?;
        let channel_changed = mode.is_some();
        let value = if let Some(mode) = mode {
            crate::bundle::restore_cut("before-pin-backup-channel");
            let record = self.publish_channel(channel, backup, mode)?;
            crate::bundle::restore_cut("after-pin-backup-channel");
            record
        } else {
            // No mutable PUT is made when already at the expected destination.
            // A concurrent different writer cannot be converted into a success.
            let observed =
                observed.ok_or_else(|| invalid("missing reconciled artifact channel"))?;
            let current = self.read_pin_backup_channel(channel)?.ok_or_else(|| {
                stale("S3 artifact backup channel disappeared during verification")
            })?;
            if current.value.generation != observed.value.generation || current.backup != backup {
                return Err(stale(
                    "S3 artifact backup channel changed during verification",
                ));
            }
            current.value
        };
        Ok(PinBackupChannelTransfer {
            transfer,
            channel: value.into(),
            channel_changed,
        })
    }

    fn plan_channel_advance(
        &self,
        channel: &BranchName,
        previous: Option<ObjectId>,
        backup: ObjectId,
    ) -> io::Result<(Option<ObservedChannel>, Option<PutMode>)> {
        let observed = self.read_pin_backup_channel(channel)?;
        if observed.as_ref().map(|row| row.backup) != previous {
            return Err(stale(
                "S3 artifact backup channel does not match the expected backup",
            ));
        }
        let mode = if previous == Some(backup) {
            None
        } else {
            Some(match &observed {
                Some(old) if old.version.e_tag.is_some() => PutMode::Update(old.version.clone()),
                Some(_) => {
                    return Err(invalid(
                        "S3 artifact backup channel is missing a conditional ETag",
                    ));
                }
                None => PutMode::Create,
            })
        };
        Ok((observed, mode))
    }

    fn publish_channel(
        &self,
        channel: &BranchName,
        backup: ObjectId,
        mode: PutMode,
    ) -> io::Result<ChannelRecord> {
        let record = ChannelRecord {
            schema: 1,
            remote: self.id(),
            generation: Uuid::new_v4(),
            name: channel.as_str().to_owned(),
            backup: backup.to_string(),
        };
        let key = self.pin_backup_channel_key(channel)?;
        self.transport.put(&key, encode(&record)?, mode)?;
        Ok(record)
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
        self.push_pin_backup_with(at, expected, artifact_budget, transfer_budget, false)
    }

    fn push_pin_backup_with(
        &self,
        at: &Path,
        expected: ObjectId,
        artifact_budget: Option<u64>,
        transfer_budget: Option<u64>,
        channel_update: bool,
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
        if !reconcile || channel_update {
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

    fn channel_fixture() -> S3Remote {
        S3Remote::create(Transport {
            store: Box::new(object_store::memory::InMemory::new()),
            runtime: tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap(),
            prefix: Key::parse("fixtures/artifact-channels").unwrap(),
        })
        .unwrap()
    }

    #[test]
    fn pin_backup_channel_never_replaces_a_concurrently_advanced_alias() {
        let remote = channel_fixture();
        let name = "releases/current".parse().unwrap();
        let other = "releases/other".parse().unwrap();
        let (old, a, b) = (ObjectId([1; 32]), ObjectId([2; 32]), ObjectId([3; 32]));
        let initial = remote
            .plan_channel_advance(&name, None, old)
            .unwrap()
            .1
            .unwrap();
        assert!(remote.pin_backup_channel(&name).unwrap().is_none());
        let first = remote.publish_channel(&name, old, initial).unwrap();
        let a_mode = remote
            .plan_channel_advance(&name, Some(old), a)
            .unwrap()
            .1
            .unwrap();
        let b_mode = remote
            .plan_channel_advance(&name, Some(old), b)
            .unwrap()
            .1
            .unwrap();
        assert!(remote.plan_channel_advance(&name, None, a).is_err());
        assert!(
            remote
                .plan_channel_advance(&name, Some(old), old)
                .unwrap()
                .1
                .is_none()
        );
        let advanced = remote.publish_channel(&name, a, a_mode).unwrap();
        assert_ne!(advanced.generation, first.generation);
        assert!(remote.publish_channel(&name, b, b_mode).is_err());
        let checked = remote.pin_backup_channel(&name).unwrap().unwrap();
        assert_eq!(checked.generation, advanced.generation);
        assert_eq!(checked.backup, a.to_string());
        assert!(!checked.payload_verified);
        assert!(remote.pin_backup_channel(&other).unwrap().is_none());
    }

    #[test]
    #[ignore = "only a child of the isolated real RustFS channel process-cut qualification"]
    fn pin_backup_channel_cut_child() {
        let value = |name| std::env::var(name).unwrap();
        let endpoint = value("RAVEL_S3_TEST_ENDPOINT");
        let uri = url::Url::parse(&endpoint).unwrap();
        assert!(
            uri.scheme() == "http"
                && matches!(uri.host(), Some(url::Host::Ipv4(ip)) if ip.is_loopback())
        );
        let bucket = value("RAVEL_S3_TEST_BUCKET");
        let prefix = value("RAVEL_ARTIFACT_CHANNEL_TEST_PREFIX");
        let config = S3Config {
            endpoint: &endpoint,
            bucket: &bucket,
            region: "us-east-1",
            prefix: &prefix,
        };
        let remote = S3Remote::open(&config).unwrap();
        let channel = value("RAVEL_ARTIFACT_CHANNEL_TEST_NAME").parse().unwrap();
        let id = value("RAVEL_ARTIFACT_CHANNEL_TEST_NEXT").parse().unwrap();
        let previous = value("RAVEL_ARTIFACT_CHANNEL_TEST_OLD").parse().unwrap();
        let path = value("RAVEL_ARTIFACT_CHANNEL_TEST_BACKUP");
        remote
            .push_pin_backup_channel(Path::new(&path), id, &channel, Some(previous), (None, None))
            .unwrap();
    }

    #[test]
    fn pin_backup_channel_failed_local_admission_never_lands_an_alias() {
        let remote = channel_fixture();
        let name = "releases/temporary".parse().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let absent = temp.path().join("does-not-exist");
        let id = ObjectId([13; 32]);
        assert!(
            remote
                .push_pin_backup_channel(&absent, id, &name, None, (None, None))
                .is_err()
        );
        assert!(remote.pin_backup_channel(&name).unwrap().is_none());
        assert!(remote.inspect_pin_backup(id, None, None).is_err());
    }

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
