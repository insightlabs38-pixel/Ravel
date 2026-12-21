//! Bounded standalone S3 Blob transport. Legacy raw objects remain unchanged.
use super::*;
use project_bank::PartWriter;
use resume::PartStage;

const MAX_DESCRIPTOR: usize = 8192;
const MAX_WIDE_DESCRIPTOR: usize = 24 << 10;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Segments {
    schema: u8,
    id: String,
    pub(super) bytes: u64,
    pub(super) parts: Vec<String>,
}

impl Segments {
    fn valid(&self, id: ObjectId, blob_budget: u64) -> bool {
        self.schema == 1
            && self.id == id.to_string()
            && self.bytes > MAX_OBJECT as u64
            && self.bytes <= blob_budget
            && self.parts.len() as u64 == self.bytes.div_ceil(PART as u64)
    }
}

impl S3Remote {
    fn repository_descriptor_limit(&self) -> usize {
        match self.profile {
            SegmentProfile::Standard => MAX_DESCRIPTOR,
            SegmentProfile::Wide => MAX_WIDE_DESCRIPTOR,
        }
    }

    fn repository_segment_key(&self, id: ObjectId) -> io::Result<Key> {
        self.transport
            .key(&format!("repository-object-segments/v1/{id}"))
    }

    pub(super) fn confirm_repository_segments(
        &self,
        repo: &Repository,
        id: ObjectId,
        bytes: u64,
        reconcile: bool,
    ) -> io::Result<(usize, u64)> {
        if !(MAX_OBJECT as u64 + 1..=self.segmented_blob_budget()).contains(&bytes) {
            return Err(invalid(
                "S3 segmented repository Blob exceeds its transfer limit",
            ));
        }
        let raw = self.transport.key(&format!("objects/{id}"))?;
        if self
            .transport
            .runtime
            .block_on(self.transport.start_get(&raw))?
            .is_some()
        {
            return Err(invalid(
                "unexpected raw representation for a segmented repository Blob",
            ));
        }

        let mut parts = Vec::with_capacity(bytes.div_ceil(PART as u64) as usize);
        let mut written = 0;
        let mut confirmed = std::collections::BTreeSet::new();
        let mut writer = PartWriter::new(|data: Vec<u8>| {
            let part = blob_id(&data);
            if self.profile == SegmentProfile::Standard || confirmed.insert(part) {
                let (_, uploaded) = self
                    .transport
                    .confirm_batch(vec![(self.part_key(part)?, data)], reconcile)?;
                written += uploaded;
            }
            parts.push(part.to_string());
            Ok(())
        });
        repo.pool().copy_blob_sized(id, bytes, &mut writer)?;
        writer.finish()?;
        let descriptor = Segments {
            schema: 1,
            id: id.to_string(),
            bytes,
            parts,
        };
        if !descriptor.valid(id, self.segmented_blob_budget()) {
            return Err(invalid(
                "S3 segmented repository Blob did not fill its declared length",
            ));
        }
        let encoded = encode(&descriptor)?;
        if encoded.len() > self.repository_descriptor_limit() {
            return Err(invalid(
                "S3 repository segment descriptor exceeds its bound",
            ));
        }
        let (new_descriptor, _) = self
            .transport
            .confirm_batch(vec![(self.repository_segment_key(id)?, encoded)], reconcile)?;
        Ok((usize::from(written != 0 || new_descriptor != 0), written))
    }

    pub(super) fn install_repository_segments(
        &self,
        repo: &Repository,
        id: ObjectId,
        total: &mut u64,
        stage: Option<&PartStage>,
    ) -> io::Result<()> {
        let (len, reader) = self.repository_segment_reader(id, total)?;
        repo.pool()
            .put_blob_expected(reader.with_resume(stage), len, id)?;
        Ok(())
    }

    pub(super) fn repository_segment_reader<'a>(
        &'a self,
        id: ObjectId,
        total: &mut u64,
    ) -> io::Result<(u64, SegmentReader<'a>)> {
        let (descriptor, _) = self.read_repository_layout(id)?;
        // Charge logical bytes, including repeated parts, before requesting any of them.
        self.charge_repository_bytes(total, descriptor.bytes)?;
        let len = descriptor.bytes;
        let parts = decode_part_ids(descriptor.parts.iter().map(String::as_str))?;
        let reader = SegmentReader::new(self, parts, len, SegmentOwner::Repository)?;
        // Both consumers verify the reconstructed native Blob before publication.
        Ok((len, reader))
    }

    pub(super) fn read_repository_layout(&self, id: ObjectId) -> io::Result<(Segments, ObjectId)> {
        let result = self
            .transport
            .get(
                &self.repository_segment_key(id)?,
                self.repository_descriptor_limit(),
            )?
            .ok_or_else(|| missing("S3 segmented repository Blob is missing"))?;
        let descriptor: Segments = decode(&result.bytes)?;
        if !descriptor.valid(id, self.segmented_blob_budget()) {
            return Err(invalid("invalid S3 repository segment descriptor"));
        }
        let mut digest = blake3::Hasher::new_derive_key("ravel s3 repository segment layout v1");
        digest.update(&result.bytes);
        Ok((descriptor, ObjectId(*digest.finalize().as_bytes())))
    }

    fn fetch_part_body(
        &self,
        id: ObjectId,
        bytes: usize,
        owner: SegmentOwner,
    ) -> io::Result<Vec<u8>> {
        if bytes == 0 || bytes > PART {
            return Err(invalid("invalid S3 Blob part size"));
        }
        self.transport
            .get(&self.part_key(id)?, bytes)?
            .map(|part| part.bytes)
            .ok_or_else(|| {
                missing(match owner {
                    SegmentOwner::Repository => "S3 repository Blob part is missing",
                    SegmentOwner::Project => "S3 Project Blob part is missing",
                    SegmentOwner::Artifact => "S3 artifact Blob part is missing",
                    SegmentOwner::Release => "S3 release archive part is missing",
                    SegmentOwner::PinBackup => "S3 artifact backup part is missing",
                })
            })
    }

    pub(super) fn fetch_checked_part(
        &self,
        id: ObjectId,
        bytes: usize,
        owner: SegmentOwner,
    ) -> io::Result<Vec<u8>> {
        let part = self.fetch_part_body(id, bytes, owner)?;
        if part.len() != bytes || blob_id(&part) != id {
            return Err(invalid(match owner {
                SegmentOwner::Repository => {
                    "S3 repository Blob part does not match its declared identity"
                }
                SegmentOwner::Project => {
                    "S3 Project Blob part does not match its declared identity"
                }
                SegmentOwner::Artifact => {
                    "S3 artifact Blob part does not match its declared identity"
                }
                SegmentOwner::Release => {
                    "S3 release archive part does not match its declared identity"
                }
                SegmentOwner::PinBackup => {
                    "S3 artifact backup part does not match its declared identity"
                }
            }));
        }
        Ok(part)
    }
}

pub(super) fn decode_part_ids<'a>(
    parts: impl IntoIterator<Item = &'a str>,
) -> io::Result<Vec<ObjectId>> {
    parts
        .into_iter()
        .map(|part| {
            let id: ObjectId = part.parse().map_err(io::Error::other)?;
            if id.to_string() != part {
                return Err(invalid("noncanonical S3 Blob part identity"));
            }
            Ok(id)
        })
        .collect()
}

#[derive(Clone, Copy)]
pub(super) enum SegmentOwner {
    Repository,
    Project,
    Artifact,
    Release,
    PinBackup,
}

pub(super) struct SegmentReader<'a> {
    remote: &'a S3Remote,
    cache: Option<&'a PartStage>,
    owner: SegmentOwner,
    remaining: u64,
    parts: std::vec::IntoIter<ObjectId>,
    current: io::Cursor<Vec<u8>>,
    current_id: Option<ObjectId>,
}

impl<'a> SegmentReader<'a> {
    pub(super) fn new(
        remote: &'a S3Remote,
        parts: Vec<ObjectId>,
        bytes: u64,
        owner: SegmentOwner,
    ) -> io::Result<Self> {
        // Release archives have always admitted any individual file within
        // their already-verified whole transfer bound, independently of
        // the repository/Artifact profile selected for this remote.
        let limit = match owner {
            SegmentOwner::Release => remote.release_transfer_byte_limit(),
            _ => remote.segmented_blob_budget(),
        };
        Self::new_with_limit(remote, parts, bytes, owner, limit)
    }

    pub(super) fn new_with_limit(
        remote: &'a S3Remote,
        parts: Vec<ObjectId>,
        bytes: u64,
        owner: SegmentOwner,
        limit: u64,
    ) -> io::Result<Self> {
        if bytes == 0 || bytes > limit || parts.len() as u64 != bytes.div_ceil(PART as u64) {
            return Err(invalid("invalid S3 Blob part inventory"));
        }
        Ok(Self {
            remote,
            cache: None,
            owner,
            remaining: bytes,
            parts: parts.into_iter(),
            current: io::Cursor::new(Vec::new()),
            current_id: None,
        })
    }
}

impl<'a> SegmentReader<'a> {
    pub(super) fn with_resume(mut self, cache: Option<&'a PartStage>) -> Self {
        self.cache = cache;
        self
    }
}

impl io::Read for SegmentReader<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        let n = self.current.read(out)?;
        if n != 0 || self.remaining == 0 {
            return Ok(n);
        }
        let &id = self
            .parts
            .as_slice()
            .first()
            .ok_or_else(|| invalid("incomplete S3 Blob part inventory"))?;
        let bytes = self.remaining.min(PART as u64) as usize;
        // A wide repository or artifact may reuse a consecutive verified
        // part in memory. Preserve the accounting of every durable-resume
        // reader, v1 prefixes, and independent Project/release transfers.
        let can_repeat = self.remote.profile == SegmentProfile::Wide
            && matches!(
                self.owner,
                SegmentOwner::Repository | SegmentOwner::Artifact
            )
            && self.cache.is_none();
        if can_repeat && self.current_id == Some(id) && self.current.get_ref().len() == bytes {
            self.current.set_position(0);
        } else {
            // Do not retain the previous part while allocating a different one.
            self.current = io::Cursor::new(Vec::new());
            self.current_id = None;
            let part = match self.cache {
                Some(cache) => cache.fetch(id, bytes, || {
                    self.remote.fetch_part_body(id, bytes, self.owner)
                })?,
                None => self.remote.fetch_checked_part(id, bytes, self.owner)?,
            };
            self.current = io::Cursor::new(part);
            self.current_id = Some(id);
        }
        // Advance only when the whole part checked successfully. Retried
        // short/Interrupted reads cannot skip a remote part.
        let _ = self.parts.next();
        self.remaining -= bytes as u64;
        self.current.read(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_segment_geometry_uses_its_own_transfer_admission() {
        let mut remote = S3Remote {
            profile: SegmentProfile::Standard,
            repository_byte_budget: None,
            project_byte_budget: None,
            release_transfer_byte_budget: None,
            resume_budget: Default::default(),
            transport: Transport {
                store: Box::new(object_store::memory::InMemory::new()),
                runtime: tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap(),
                prefix: Key::parse("release-budget-test").unwrap(),
            },
            id: Uuid::new_v4(),
        };
        let size = MAX_TOTAL + 1;
        let parts =
            vec![blob_id(b"non-reading geometry only"); size.div_ceil(PART as u64) as usize];
        assert!(SegmentReader::new(&remote, parts.clone(), size, SegmentOwner::Release).is_err());
        remote = remote.with_release_transfer_byte_budget(Some(size));
        assert!(SegmentReader::new(&remote, parts.clone(), size, SegmentOwner::Release).is_ok());
        assert!(SegmentReader::new(&remote, parts.clone(), size, SegmentOwner::Artifact).is_err());
        assert!(
            SegmentReader::new(&remote, parts.clone(), size, SegmentOwner::Repository).is_err()
        );
        assert!(SegmentReader::new(&remote, parts.clone(), size, SegmentOwner::Project).is_err());
        remote = remote.with_release_transfer_byte_budget(Some(size - 1));
        assert!(SegmentReader::new(&remote, parts, size, SegmentOwner::Release).is_err());
    }

    #[test]
    fn segmented_repository_checks_bounds_parts_and_reconstructed_identity_before_install() {
        let remote = S3Remote {
            profile: SegmentProfile::Standard,
            repository_byte_budget: None,
            project_byte_budget: None,
            release_transfer_byte_budget: None,
            resume_budget: Default::default(),
            transport: Transport {
                store: Box::new(object_store::memory::InMemory::new()),
                runtime: tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap(),
                prefix: Key::parse("segment-test").unwrap(),
            },
            id: Uuid::new_v4(),
        };
        let tmp = tempfile::tempdir().unwrap();
        let repo = Repository::initialize(tmp.path()).unwrap();
        let id = blob_id(b"distinct native identity");
        let body = vec![19; PART];
        let part = blob_id(&body);
        let tail = blob_id(b"?");
        let key = remote.repository_segment_key(id).unwrap();
        let mut descriptor = Segments {
            schema: 1,
            id: id.to_string(),
            bytes: MAX_OBJECT as u64 + 1,
            parts: vec![part.to_string(); 8],
        };
        let replace = |d: &Segments| {
            remote
                .transport
                .put(&key, encode(d).unwrap(), PutMode::Overwrite)
                .unwrap()
        };
        replace(&descriptor);
        assert_eq!(
            remote
                .install_repository_segments(&repo, id, &mut 0, None)
                .unwrap_err()
                .to_string(),
            "invalid S3 repository segment descriptor",
        );
        descriptor.parts.push(tail.to_string());
        replace(&descriptor);
        let mut over = MAX_TOTAL - 1;
        assert_eq!(
            remote
                .install_repository_segments(&repo, id, &mut over, None)
                .unwrap_err()
                .to_string(),
            "S3 transfer exceeds total byte limit",
        );
        assert_eq!(over, MAX_TOTAL - 1);
        assert_eq!(
            remote
                .install_repository_segments(&repo, id, &mut 0, None)
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound,
        );
        let part_key = remote.part_key(part).unwrap();
        let tail_key = remote.part_key(tail).unwrap();
        remote
            .transport
            .put(&part_key, vec![20; PART], PutMode::Create)
            .unwrap();
        assert_eq!(
            remote
                .install_repository_segments(&repo, id, &mut 0, None)
                .unwrap_err()
                .to_string(),
            "S3 repository Blob part does not match its declared identity",
        );
        remote
            .transport
            .put(&part_key, body, PutMode::Overwrite)
            .unwrap();
        assert_eq!(
            remote
                .install_repository_segments(&repo, id, &mut 0, None)
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound,
        );
        remote
            .transport
            .put(&tail_key, b"?".to_vec(), PutMode::Create)
            .unwrap();
        let err = remote
            .install_repository_segments(&repo, id, &mut 0, None)
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData, "{err}");
        assert!(repo.pool().blob_length(id).is_err());
    }
}

#[cfg(test)]
mod wide_boundary {
    use super::*;

    #[test]
    fn wide_segment_limit_tracks_the_operation_not_legacy_per_blob_ceiling() {
        let id = ObjectId([0x21; 32]);
        let bytes = MAX_SEGMENTED_BLOB + 1;
        let descriptor = Segments {
            schema: 1,
            id: id.to_string(),
            bytes,
            parts: vec![id.to_string(); bytes.div_ceil(PART as u64) as usize],
        };
        assert!(!descriptor.valid(id, SegmentProfile::Standard.primary_blob_budget()));
        assert!(descriptor.valid(id, SegmentProfile::Wide.primary_blob_budget()));
        let max = Segments {
            schema: 1,
            id: id.to_string(),
            bytes: MAX_TOTAL,
            parts: vec![id.to_string(); MAX_TOTAL.div_ceil(PART as u64) as usize],
        };
        assert!(encode(&max).unwrap().len() < MAX_WIDE_DESCRIPTOR);
        let mut total = 1;
        assert!(budget(&mut total, max.bytes).is_err());
        assert_eq!(total, 1);
    }
    #[test]
    fn wide_reader_checks_the_exact_large_body_using_one_verified_part_buffer() {
        use object_store::memory::InMemory;
        let remote = S3Remote::create_with_profile(
            Transport {
                store: Box::new(InMemory::new()),
                runtime: tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap(),
                prefix: Key::parse("wide-repository-model").unwrap(),
            },
            SegmentProfile::Wide,
        )
        .unwrap();
        let full = vec![0x52; PART];
        let tail = vec![0x7a];
        let bytes = MAX_SEGMENTED_BLOB + 1;
        let full_id = blob_id(&full);
        let tail_id = blob_id(&tail);
        let count = (MAX_SEGMENTED_BLOB / PART as u64) as usize;
        let mut hash = crate::object::blob_hasher(bytes);
        for _ in 0..count {
            hash.update(&full);
        }
        hash.update(&tail);
        let id = ObjectId(*hash.finalize().as_bytes());
        remote
            .transport
            .put(&remote.part_key(full_id).unwrap(), full, PutMode::Create)
            .unwrap();
        remote
            .transport
            .put(&remote.part_key(tail_id).unwrap(), tail, PutMode::Create)
            .unwrap();
        let mut parts = vec![full_id.to_string(); count];
        parts.push(tail_id.to_string());
        let recipe = Segments {
            schema: 1,
            id: id.to_string(),
            bytes,
            parts,
        };
        remote
            .transport
            .put(
                &remote.repository_segment_key(id).unwrap(),
                encode(&recipe).unwrap(),
                PutMode::Create,
            )
            .unwrap();
        let mut total = 0;
        let (length, mut reader) = remote.repository_segment_reader(id, &mut total).unwrap();
        assert_eq!(total, bytes);
        assert_eq!(length, bytes);
        assert_eq!(
            crate::pool::copy_hashed(&mut reader, &mut io::sink(), length).unwrap(),
            id
        );
        assert_eq!(reader.current.get_ref().len(), 1);
    }
}
