//! Verify selected bodies from a pinned pack without downloading the pack.
use super::{pin_backup::CheckedLayout, repository_segments::SegmentOwner, *};
use crate::{
    artifacts::{
        ArtifactProjection, ImportedArtifactPin, ImportedArtifactPins, PinBatch, PinSelection,
        materialize_from_exact_bodies, select_pin_backup_manifest,
    },
    blob_pack::ProjectedBlobPack,
    path::RepoPath,
    run_store::RunStore,
};
use std::{
    collections::VecDeque,
    io::{Read, Seek, SeekFrom},
};

#[derive(Debug, Serialize)]
pub struct RemotePinBackupProjection {
    pub backup: String,
    pub projection: ArtifactProjection,
    pub descriptor_bytes: usize,
    pub part_bytes: u64,
    pub part_requests: usize,
    pub whole_pack_verified: bool,
}

#[derive(Debug, Serialize)]
pub struct RemotePinBackupImport {
    pub pin: ImportedArtifactPin,
    pub descriptor_bytes: usize,
    pub part_bytes: u64,
    pub part_requests: usize,
    pub whole_pack_verified: bool,
}

#[derive(Debug, Serialize)]
pub struct RemotePinBackupBatchImport {
    pub imported: ImportedArtifactPins,
    pub descriptor_bytes: usize,
    pub part_bytes: u64,
    pub part_requests: usize,
    pub whole_pack_verified: bool,
}

pub struct PinImportTarget<'a> {
    pub metadata: &'a Path,
    pub name: &'a BranchName,
}

struct CheckedPin<'a> {
    content: PinSelection,
    pack: ProjectedBlobPack<Parts<'a>>,
    descriptor_bytes: usize,
}

impl S3Remote {
    /// Materialize just the pinned file closure. The descriptor's backup ID
    /// binds the expected logical inventory, not any omitted pack bytes.
    pub fn project_pin_backup(
        &self,
        expected: ObjectId,
        pin: &BranchName,
        expect_artifact: ObjectId,
        files: &[RepoPath],
        into: &Path,
        budgets: (Option<u64>, Option<u64>),
    ) -> io::Result<RemotePinBackupProjection> {
        match fs::symlink_metadata(into) {
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "projection destination is occupied",
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let CheckedPin {
            content,
            mut pack,
            descriptor_bytes,
        } = self.open_pinned_output(expected, pin, expect_artifact, Some(files), budgets)?;
        let selected_logical_bytes = content
            .artifact
            .entries
            .iter()
            .map(|entry| entry.bytes)
            .sum();
        let selected_unique_blob_bytes = content.entries.values().sum();
        let artifact =
            materialize_from_exact_bodies(content.artifact, into, |id, size, output| {
                pack.copy_exact(id, size, output)
            })?;
        let reader = pack.into_inner();
        Ok(RemotePinBackupProjection {
            backup: expected.to_string(),
            projection: ArtifactProjection {
                original_id: expect_artifact.to_string(),
                artifact,
                selected_logical_bytes,
                selected_unique_blob_bytes,
            },
            descriptor_bytes,
            part_bytes: reader.budget - reader.remaining,
            part_requests: reader.requests,
            whole_pack_verified: false,
        })
    }

    /// Restore one complete pinned artifact as content, without importing
    /// other backed-up artifacts, CI authority, or a temporary full pack.
    pub fn import_pin_backup(
        &self,
        expected: ObjectId,
        pin: &BranchName,
        expect_artifact: ObjectId,
        into: PinImportTarget<'_>,
        budgets: (Option<u64>, Option<u64>),
    ) -> io::Result<RemotePinBackupImport> {
        let CheckedPin {
            content,
            mut pack,
            descriptor_bytes,
        } = self.open_pinned_output(expected, pin, expect_artifact, None, budgets)?;
        let store = RunStore::open(into.metadata, true)?;
        let pin = store.install_pin_content(content, into.name, |id, size, check| {
            pack.feed_exact(id, size, check)
        })?;
        let reader = pack.into_inner();
        Ok(RemotePinBackupImport {
            pin,
            descriptor_bytes,
            part_bytes: reader.budget - reader.remaining,
            part_requests: reader.requests,
            whole_pack_verified: false,
        })
    }

    /// Stream all checked encoded parts directly into the destination
    /// content pool. The named pin set becomes visible only after the
    /// decoded objects, physical pack, and reconstructed footer verify.
    pub fn import_pin_backup_all(
        &self,
        expected: ObjectId,
        metadata: &Path,
        prefix: Option<&BranchName>,
        budgets: (Option<u64>, Option<u64>),
    ) -> io::Result<RemotePinBackupBatchImport> {
        let (artifact_budget, transfer_budget) = budgets;
        let CheckedLayout {
            descriptor,
            parts,
            admission,
        } = self.read_pin_backup_layout(expected, artifact_budget, transfer_budget)?;
        if !admission.transfer_fits {
            return Err(invalid(
                "complete artifact backup exceeds its encoded transfer budget",
            ));
        }
        let admitted =
            PinBatch::from_wire(&descriptor.manifest, expected, prefix, artifact_budget)?;
        let part_budget = admission.transfer_byte_budget - descriptor.manifest.len() as u64;
        let mut reader = Parts::new(self, parts, descriptor.bytes, part_budget);
        let store = RunStore::open(metadata, true)?;
        let imported =
            store.import_streamed_artifact_pins(admitted, &mut reader, descriptor.bytes)?;
        Ok(RemotePinBackupBatchImport {
            imported,
            descriptor_bytes: admission.descriptor_bytes,
            part_bytes: reader.budget - reader.remaining,
            part_requests: reader.requests,
            whole_pack_verified: true,
        })
    }

    fn open_pinned_output(
        &self,
        expected: ObjectId,
        pin: &BranchName,
        expect_artifact: ObjectId,
        files: Option<&[RepoPath]>,
        budgets: (Option<u64>, Option<u64>),
    ) -> io::Result<CheckedPin<'_>> {
        let (artifact_budget, transfer_budget) = budgets;
        let CheckedLayout {
            descriptor,
            parts,
            admission,
        } = self.read_pin_backup_layout(expected, artifact_budget, transfer_budget)?;
        let (content, declared) = select_pin_backup_manifest(
            &descriptor.manifest,
            expected,
            pin,
            expect_artifact,
            files,
            artifact_budget,
        )?;
        let part_budget = admission
            .transfer_byte_budget
            .checked_sub(descriptor.manifest.len() as u64)
            .ok_or_else(|| invalid("artifact backup descriptor exceeds the transfer budget"))?;
        let pack = ProjectedBlobPack::open(
            Parts::new(self, parts, descriptor.bytes, part_budget),
            descriptor.bytes,
        )?;
        if !pack.ids().eq(declared.keys().copied()) {
            return Err(invalid(
                "artifact backup index differs from its pinned logical inventory",
            ));
        }
        Ok(CheckedPin {
            content,
            pack,
            descriptor_bytes: admission.descriptor_bytes,
        })
    }
}

/// Two exact recent parts cover common header + footer + small file cases
/// without deriving trust from a provider's range/caching metadata.
struct Parts<'a> {
    remote: &'a S3Remote,
    ids: Vec<ObjectId>,
    len: u64,
    cursor: u64,
    cache: VecDeque<(ObjectId, Vec<u8>)>,
    budget: u64,
    remaining: u64,
    requests: usize,
}

impl<'a> Parts<'a> {
    fn new(remote: &'a S3Remote, ids: Vec<ObjectId>, len: u64, budget: u64) -> Self {
        Self {
            remote,
            ids,
            len,
            cursor: 0,
            cache: VecDeque::new(),
            budget,
            remaining: budget,
            requests: 0,
        }
    }

    fn window(&mut self, n: usize, size: usize) -> io::Result<&[u8]> {
        let id = *self
            .ids
            .get(n)
            .ok_or_else(|| invalid("pack seek has no part witness"))?;
        if let Some(index) = self.cache.iter().position(|(known, _)| *known == id) {
            if index > 0 {
                self.cache.swap(0, index);
            }
        } else {
            let remaining = self
                .remaining
                .checked_sub(size as u64)
                .ok_or_else(|| invalid("selected pack parts exceed the encoded transfer budget"))?;
            if self.cache.len() == 2 {
                self.cache.pop_back();
            }
            let bytes = self
                .remote
                .fetch_checked_part(id, size, SegmentOwner::PinBackup)?;
            self.remaining = remaining;
            self.requests += 1;
            self.cache.push_front((id, bytes));
        }
        self.cache
            .front()
            .map(|(_, bytes)| bytes.as_slice())
            .ok_or_else(|| invalid("selected pack part was not retained"))
    }
}

impl Read for Parts<'_> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if self.cursor == self.len || output.is_empty() {
            return Ok(0);
        }
        let stride = PART as u64;
        let n = (self.cursor / stride) as usize;
        let part_start = self.cursor / stride * stride;
        let offset = (self.cursor - part_start) as usize;
        let size = (self.len - part_start).min(stride) as usize;
        let read = output.len().min(size - offset);
        let bytes = self.window(n, size)?;
        output[..read].copy_from_slice(&bytes[offset..offset + read]);
        self.cursor += read as u64;
        Ok(read)
    }
}

impl Seek for Parts<'_> {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        let target = match position {
            SeekFrom::Start(at) => Some(at),
            SeekFrom::Current(offset) => self.cursor.checked_add_signed(offset),
            SeekFrom::End(offset) => self.len.checked_add_signed(offset),
        };
        self.cursor = target.filter(|&at| at <= self.len).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek is outside the pinned remote pack",
            )
        })?;
        Ok(self.cursor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use object_store::memory::InMemory;

    fn fixture() -> S3Remote {
        S3Remote::create(Transport {
            store: Box::new(InMemory::new()),
            runtime: tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap(),
            prefix: Key::parse("backup-projection").unwrap(),
        })
        .unwrap()
    }

    #[test]
    fn checked_seek_opens_only_requested_parts_and_charges_before_fetch() {
        let remote = fixture();
        let head = vec![0x1b; PART];
        let tail = b"the recorded footer".to_vec();
        let a = blob_id(&head);
        let b = blob_id(&tail);
        let absent = ObjectId([0x43; 32]);
        let total = (2 * PART + tail.len()) as u64;
        let charge = (PART + tail.len()) as u64;
        remote
            .transport
            .confirm_batch(
                vec![
                    (remote.part_key(a).unwrap(), head),
                    (remote.part_key(b).unwrap(), tail.clone()),
                ],
                false,
            )
            .unwrap();
        let mut reader = Parts::new(&remote, vec![a, absent, b], total, charge);
        let mut header = [0; 12];
        reader.read_exact(&mut header).unwrap();
        assert_eq!(header, [0x1b; 12]);
        reader.seek(SeekFrom::End(-(tail.len() as i64))).unwrap();
        let mut selected = Vec::new();
        reader.read_to_end(&mut selected).unwrap();
        assert_eq!(selected, tail);
        reader.seek(SeekFrom::Start(0)).unwrap();
        reader.read_exact(&mut header).unwrap();
        assert_eq!(reader.requests, 2);
        assert_eq!(reader.remaining, 0);
        assert!(reader.seek(SeekFrom::End(1)).is_err());
        let mut narrow = Parts::new(&remote, vec![a, absent, b], total, charge - 1);
        narrow.read_exact(&mut header).unwrap();
        narrow.seek(SeekFrom::End(-(tail.len() as i64))).unwrap();
        assert!(narrow.read_exact(&mut [0]).is_err());
        assert_eq!(narrow.requests, 1);
    }
}
