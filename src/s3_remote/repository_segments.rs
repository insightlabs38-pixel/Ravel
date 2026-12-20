//! Bounded standalone S3 Blob transport. Legacy raw objects remain unchanged.
use super::*;
use project_bank::PartWriter;
use resume::PartStage;

const MAX_DESCRIPTOR: usize = 8192;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Segments {
    schema: u8,
    id: String,
    bytes: u64,
    parts: Vec<String>,
}

impl Segments {
    fn valid(&self, id: ObjectId) -> bool {
        self.schema == 1
            && self.id == id.to_string()
            && self.bytes > MAX_OBJECT as u64
            && self.bytes <= MAX_SEGMENTED_BLOB
            && self.parts.len() as u64 == self.bytes.div_ceil(PART as u64)
    }
}

impl S3Remote {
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
        if !(MAX_OBJECT as u64 + 1..=MAX_SEGMENTED_BLOB).contains(&bytes) {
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
        let mut writer = PartWriter::new(|data: Vec<u8>| {
            let part = blob_id(&data);
            let (_, uploaded) = self
                .transport
                .confirm_batch(vec![(self.part_key(part)?, data)], reconcile)?;
            written += uploaded;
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
        if !descriptor.valid(id) {
            return Err(invalid(
                "S3 segmented repository Blob did not fill its declared length",
            ));
        }
        let encoded = encode(&descriptor)?;
        if encoded.len() > MAX_DESCRIPTOR {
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
        let result = self
            .transport
            .get(&self.repository_segment_key(id)?, MAX_DESCRIPTOR)?
            .ok_or_else(|| missing("S3 remote Blob is missing"))?;
        let descriptor: Segments = decode(&result.bytes)?;
        if !descriptor.valid(id) {
            return Err(invalid("invalid S3 repository segment descriptor"));
        }
        // Charge logical bytes, including repeated parts, before requesting any of them.
        budget(total, descriptor.bytes)?;
        let len = descriptor.bytes;
        let parts = decode_part_ids(descriptor.parts.iter().map(String::as_str))?;
        let reader = SegmentReader::new(self, parts, len, SegmentOwner::Repository)?;
        // Both consumers verify the reconstructed native Blob before publication.
        Ok((len, reader))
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
}

pub(super) struct SegmentReader<'a> {
    remote: &'a S3Remote,
    cache: Option<&'a PartStage>,
    owner: SegmentOwner,
    remaining: u64,
    parts: std::vec::IntoIter<ObjectId>,
    current: io::Cursor<Vec<u8>>,
}

impl<'a> SegmentReader<'a> {
    pub(super) fn new(
        remote: &'a S3Remote,
        parts: Vec<ObjectId>,
        bytes: u64,
        owner: SegmentOwner,
    ) -> io::Result<Self> {
        if bytes == 0
            || bytes > MAX_SEGMENTED_BLOB
            || parts.len() as u64 != bytes.div_ceil(PART as u64)
        {
            return Err(invalid("invalid S3 Blob part inventory"));
        }
        Ok(Self {
            remote,
            cache: None,
            owner,
            remaining: bytes,
            parts: parts.into_iter(),
            current: io::Cursor::new(Vec::new()),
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
        self.current = io::Cursor::new(Vec::new());
        let &id = self
            .parts
            .as_slice()
            .first()
            .ok_or_else(|| invalid("incomplete S3 Blob part inventory"))?;
        let bytes = self.remaining.min(PART as u64) as usize;
        let part = match self.cache {
            Some(cache) => cache.fetch(id, bytes, || {
                self.remote.fetch_part_body(id, bytes, self.owner)
            })?,
            None => self.remote.fetch_checked_part(id, bytes, self.owner)?,
        };
        // Advance only when the whole part checked successfully. Retried
        // short/Interrupted reads cannot skip a remote part.
        let _ = self.parts.next();
        self.remaining -= bytes as u64;
        self.current = io::Cursor::new(part);
        self.current.read(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segmented_repository_checks_bounds_parts_and_reconstructed_identity_before_install() {
        let remote = S3Remote {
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
