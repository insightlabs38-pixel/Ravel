//! Compress imported bodies once into a private spool, then sort only the
//! small index and stream exact physical frames into ordinary compact packs.
use super::{
    COMPACT_MAX, COMPACT_MIN, Frame, MAX_BYTES, MAX_ROWS, PackEncoding, compress_if_smaller,
    invalid,
};
use crate::{
    object::{ObjectId, blob_id},
    pool::LoosePool,
};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, BufReader, BufWriter, Seek, SeekFrom, Write},
};

const ENCODING: PackEncoding = PackEncoding::Compact;

struct Record {
    offset: u64,
    decoded: u64,
}

pub(crate) struct CompactIngest {
    spool: File,
    output: BufWriter<File>,
    entries: BTreeMap<ObjectId, Record>,
    next: u64,
    compressor: Option<zstd::bulk::Compressor<'static>>,
}

impl CompactIngest {
    pub(crate) fn new(pool: &LoosePool) -> io::Result<Self> {
        let spool = tempfile::tempfile_in(pool.root())?;
        Ok(Self {
            output: BufWriter::new(spool.try_clone()?),
            spool,
            entries: BTreeMap::new(),
            next: 0,
            compressor: None,
        })
    }

    pub(crate) fn store(&mut self, payload: &[u8]) -> io::Result<ObjectId> {
        let id = blob_id(payload);
        if self.entries.contains_key(&id) {
            return Ok(id);
        }
        let len = payload.len() as u64;
        if len > MAX_BYTES {
            return invalid("one compact input Blob exceeds the pack's decoded byte bound");
        }
        let compressed = if (COMPACT_MIN..=COMPACT_MAX).contains(&len) {
            compress_if_smaller(&mut self.compressor, payload)?
        } else {
            None
        };
        let (frame, body) = match compressed.as_deref() {
            Some(body) => (
                Frame {
                    id,
                    decoded: len,
                    stored: body.len() as u64,
                    compressed: true,
                },
                body,
            ),
            None => (Frame::raw(id, len), payload),
        };
        let next = self
            .next
            .checked_add(ENCODING.header_bytes())
            .and_then(|n| n.checked_add(frame.stored))
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "compact import spool length overflow",
                )
            })?;
        frame.write(&mut self.output, ENCODING)?;
        self.output.write_all(body)?;
        self.entries.insert(
            id,
            Record {
                offset: self.next,
                decoded: len,
            },
        );
        self.next = next;
        Ok(id)
    }

    /// Install only into the still-unpublished import pool. The catalog
    /// independently validates physical and logical bytes before admitting it.
    pub(crate) fn install(self, pool: &LoosePool) -> io::Result<usize> {
        self.install_with_bounds(pool, MAX_ROWS, MAX_BYTES, false)
    }

    /// The caller has checked the existing reader fence. Catalog
    /// publication remains additive and never retires an existing route.
    pub(crate) fn install_fenced(self, pool: &LoosePool) -> io::Result<usize> {
        self.install_with_bounds(pool, MAX_ROWS, MAX_BYTES, true)
    }

    fn install_with_bounds(
        mut self,
        pool: &LoosePool,
        max_rows: usize,
        max_bytes: u64,
        additive: bool,
    ) -> io::Result<usize> {
        self.output.flush()?;
        if self.output.get_ref().metadata()?.len() != self.next {
            return invalid("compact import spool length disagrees with written records");
        }
        drop(self.output);
        let mut input = BufReader::new(self.spool.try_clone()?);
        let mut builder: Option<crate::pack_catalog::RestorePack> = None;
        let mut decoded = 0;
        let mut rows = 0;
        let mut installed = 0;
        for (id, record) in self.entries {
            if record.decoded > max_bytes {
                return invalid("compact record exceeds its pack batch budget");
            }
            if rows == max_rows || decoded > max_bytes - record.decoded {
                let complete = builder
                    .take()
                    .ok_or_else(|| io::Error::other("compact import lost its pack builder"))?;
                if additive {
                    complete.publish_additive()?;
                } else {
                    complete.publish()?;
                }
                installed += 1;
                decoded = 0;
                rows = 0;
            }
            if builder.is_none() {
                builder = Some(pool.begin_private_restore_pack()?);
            }
            input.seek(SeekFrom::Start(record.offset))?;
            builder
                .as_mut()
                .ok_or_else(|| io::Error::other("compact import lost its pack stage"))?
                .push_preframed(&mut input, id, record.decoded)?;
            decoded += record.decoded;
            rows += 1;
        }
        if let Some(builder) = builder {
            if additive {
                builder.publish_additive()?;
            } else {
                builder.publish()?;
            }
            installed += 1;
        }
        Ok(installed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_damaged_private_spool_cannot_attach_a_pack() {
        let temp = tempfile::tempdir().unwrap();
        let pool = LoosePool::open(temp.path()).unwrap();
        let mut spool = CompactIngest::new(&pool).unwrap();
        let id = spool.store(b"exact known content").unwrap();
        spool.output.flush().unwrap();
        let mut damaged = spool.spool.try_clone().unwrap();
        damaged
            .seek(SeekFrom::Start(ENCODING.header_bytes()))
            .unwrap();
        damaged.write_all(b"?").unwrap();
        assert!(spool.install(&pool).is_err());
        assert!(pool.verify_blob(id).is_err());
    }

    #[test]
    fn sorted_spool_rotates_packs_without_dropping_duplicate_or_distinct_content() {
        let temp = tempfile::tempdir().unwrap();
        let pool = LoosePool::open(temp.path()).unwrap();
        let mut spool = CompactIngest::new(&pool).unwrap();
        let rows: Vec<_> = [9, 1, 7, 3, 4]
            .map(|byte| {
                let bytes = vec![byte; 4096];
                let id = spool.store(&bytes).unwrap();
                assert_eq!(spool.store(&bytes).unwrap(), id);
                (id, bytes)
            })
            .into();
        assert_eq!(spool.install_with_bounds(&pool, 3, 8192, false).unwrap(), 3);
        for (id, bytes) in rows {
            let mut restored = Vec::new();
            pool.copy_blob_sized(id, bytes.len() as u64, &mut restored)
                .unwrap();
            assert_eq!(restored, bytes);
        }
    }
}
