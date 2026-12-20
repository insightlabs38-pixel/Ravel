//! Private ordered writer for checked bundle Blob records. It never installs
//! a pack; final bytes return to the catalog's owned staging file.
use super::{
    COMPACT_MAX, COMPACT_MIN, Entry, Frame, MAX_BYTES, MAX_ROWS, PREFIX, PackEncoding, add_decoded,
    compress_if_smaller, invalid, record_end, write_index,
};
use crate::{
    object::{ObjectId, blob_id},
    pool::copy_hashed,
};
use std::{
    fs::File,
    io::{self, BufWriter, Read, Seek, SeekFrom, Write},
};
use tempfile::NamedTempFile;

const ENCODING: PackEncoding = PackEncoding::Compact;

enum Body {
    Stream,
    Buffered,
    Compressed(Vec<u8>),
}

pub(crate) struct StreamingPack {
    temp: NamedTempFile,
    writer: BufWriter<File>,
    index: Vec<Entry>,
    next: u64,
    decoded_total: u64,
    payload: Vec<u8>,
    compressor: Option<zstd::bulk::Compressor<'static>>,
}

impl StreamingPack {
    pub(crate) fn from_stage(temp: NamedTempFile) -> io::Result<Self> {
        let mut writer = BufWriter::new(temp.reopen()?);
        writer.write_all(ENCODING.magic())?;
        // The bundle count includes metadata records. The actual count is
        // backpatched only after every selected Blob has been checked.
        writer.write_all(&0u32.to_le_bytes())?;
        Ok(Self {
            temp,
            writer,
            index: Vec::new(),
            next: PREFIX,
            decoded_total: 0,
            payload: Vec::new(),
            compressor: None,
        })
    }

    /// Before consuming a record, guarantee it fits even if it does not
    /// compress. Existing frames contribute their actual stored lengths.
    pub(crate) fn admits_uncompressed(&self, len: u64, data_limit: u64) -> bool {
        self.index.len() < MAX_ROWS
            && self
                .decoded_total
                .checked_add(len)
                .is_some_and(|n| n <= MAX_BYTES)
            && self
                .next
                .checked_add(ENCODING.header_bytes())
                .and_then(|n| n.checked_add(len))
                .is_some_and(|end| end <= data_limit.min(MAX_BYTES))
    }

    pub(crate) fn push(&mut self, input: &mut impl Read, id: ObjectId, len: u64) -> io::Result<()> {
        if self.index.len() >= MAX_ROWS || self.index.last().is_some_and(|entry| entry.id >= id) {
            return invalid("streaming pack Blob records are not strictly sorted or exceed bounds");
        }
        add_decoded(&mut self.decoded_total, len)?;
        let mut frame = Frame::raw(id, len);
        let bytes = if (COMPACT_MIN..=COMPACT_MAX).contains(&len) {
            let len = len as usize;
            if len > self.payload.len() {
                self.payload
                    .try_reserve(len - self.payload.len())
                    .map_err(io::Error::other)?;
                self.payload.resize(len, 0);
            }
            let payload = &mut self.payload[..len];
            input.read_exact(payload)?;
            if blob_id(payload) != id {
                return invalid("bundle Blob does not match its declared identity");
            }
            if let Some(coded) = compress_if_smaller(&mut self.compressor, payload)? {
                frame.stored = coded.len() as u64;
                frame.compressed = true;
                Body::Compressed(coded)
            } else {
                Body::Buffered
            }
        } else {
            Body::Stream
        };
        let next = record_end(self.next, frame.stored, ENCODING)?;
        frame.write(&mut self.writer, ENCODING)?;
        match bytes {
            Body::Compressed(data) => self.writer.write_all(&data)?,
            Body::Buffered => self.writer.write_all(&self.payload[..len as usize])?,
            Body::Stream => {
                let mut exact = input.take(len);
                if copy_hashed(&mut exact, &mut self.writer, len)? != id {
                    return invalid("bundle Blob does not match its declared identity");
                }
            }
        }
        self.index.push(Entry {
            id,
            offset: self.next,
        });
        self.next = next;
        Ok(())
    }

    pub(crate) fn finish(mut self) -> io::Result<(NamedTempFile, usize)> {
        if self.index.is_empty() {
            return invalid("packed restore requires at least one Blob; use ordinary restore");
        }
        let count = self.index.len();
        write_index(&mut self.writer, self.index, self.next, ENCODING)?;
        // Seeking the buffered file drains all pending payload and index bytes.
        self.writer
            .seek(SeekFrom::Start(ENCODING.magic().len() as u64))?;
        self.writer.write_all(&(count as u32).to_le_bytes())?;
        self.writer.flush()?;
        // The catalog syncs the same file after independently verifying it.
        Ok((self.temp, count))
    }

    /// Copy a bounded encoded frame from a private import spool. The
    /// eventual catalog install verifies every logical body and frame again.
    pub(crate) fn push_preframed(
        &mut self,
        input: &mut impl Read,
        id: ObjectId,
        len: u64,
    ) -> io::Result<()> {
        if self.index.len() >= MAX_ROWS || self.index.last().is_some_and(|entry| entry.id >= id) {
            return invalid("streaming pack Blob records are not strictly sorted or exceed bounds");
        }
        let frame = Frame::read(input, ENCODING)?;
        if frame.id != id || frame.decoded != len {
            return invalid("compact import frame differs from its staged identity");
        }
        add_decoded(&mut self.decoded_total, len)?;
        let next = record_end(self.next, frame.stored, ENCODING)?;
        frame.write(&mut self.writer, ENCODING)?;
        if io::copy(&mut input.take(frame.stored), &mut self.writer)? != frame.stored {
            return invalid("truncated compact import frame");
        }
        self.index.push(Entry {
            id,
            offset: self.next,
        });
        self.next = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{blob_pack::BlobPack, object::blob_hasher, pool::LoosePool};
    use std::fs;

    #[test]
    fn preflight_charges_the_actual_written_frames_and_each_new_header() {
        let t = tempfile::tempdir().unwrap();
        let mut pack = StreamingPack::from_stage(NamedTempFile::new_in(t.path()).unwrap()).unwrap();
        let first = [33u8; 4096];
        pack.push(&mut first.as_slice(), blob_id(&first), first.len() as u64)
            .unwrap();
        assert!(pack.next < PREFIX + ENCODING.header_bytes() + first.len() as u64);
        let limit = pack.next + ENCODING.header_bytes() + 31;
        assert!(pack.admits_uncompressed(31, limit));
        assert!(!pack.admits_uncompressed(32, limit));
        pack.decoded_total = MAX_BYTES - 30;
        assert!(!pack.admits_uncompressed(31, limit));
        assert!(pack.admits_uncompressed(30, limit));
    }

    #[test]
    fn streamed_records_match_the_existing_compact_format_and_exact_body_bounds() {
        let t = tempfile::tempdir().unwrap();
        let pool = LoosePool::open(t.path()).unwrap();
        let mut records = [
            Vec::new(),
            vec![4; 255],
            vec![2; 256],
            vec![7; 4096],
            (0..4096).map(|i| (i % 251) as u8).collect(),
        ]
        .map(|bytes| (blob_id(&bytes), bytes));
        records.sort_by_key(|(id, _)| *id);
        let expected = t.path().join("existing");
        for (id, bytes) in &records {
            assert_eq!(
                pool.put_blob(bytes.as_slice(), bytes.len() as u64).unwrap(),
                *id
            );
        }
        let ids = records.iter().map(|(id, _)| *id).collect();
        BlobPack::write_encoded(&pool, ids, &expected, PackEncoding::Compact).unwrap();

        let mut pack = StreamingPack::from_stage(NamedTempFile::new_in(t.path()).unwrap()).unwrap();
        for (id, bytes) in &records {
            let mut following = bytes.to_vec();
            following.extend_from_slice(b"later frame");
            let mut input = following.as_slice();
            pack.push(&mut input, *id, bytes.len() as u64).unwrap();
            assert_eq!(input, b"later frame");
        }
        let (file, count) = pack.finish().unwrap();
        assert_eq!(count, records.len());
        assert_eq!(fs::read(file.path()).unwrap(), fs::read(expected).unwrap());
        BlobPack::open(file.path()).unwrap().verify_all().unwrap();

        let mut wrong =
            StreamingPack::from_stage(NamedTempFile::new_in(t.path()).unwrap()).unwrap();
        assert!(wrong.push(&mut b"x".as_slice(), blob_id(b"y"), 1).is_err());
        let mut short =
            StreamingPack::from_stage(NamedTempFile::new_in(t.path()).unwrap()).unwrap();
        assert!(short.push(&mut b"x".as_slice(), blob_id(b"xy"), 2).is_err());
        let mut repeated =
            StreamingPack::from_stage(NamedTempFile::new_in(t.path()).unwrap()).unwrap();
        repeated
            .push(&mut b"x".as_slice(), blob_id(b"x"), 1)
            .unwrap();
        assert!(
            repeated
                .push(&mut b"x".as_slice(), blob_id(b"x"), 1)
                .is_err()
        );
    }

    #[test]
    fn records_over_the_compact_limit_are_streamed_and_verified_in_full() {
        const LEN: u64 = COMPACT_MAX + 17;
        let tmp = tempfile::tempdir().unwrap();
        let mut hash = blob_hasher(LEN);
        let block = [82; 64 << 10];
        for _ in 0..LEN / block.len() as u64 {
            hash.update(&block);
        }
        hash.update(&block[..(LEN % block.len() as u64) as usize]);
        let id = ObjectId(*hash.finalize().as_bytes());
        let mut pack =
            StreamingPack::from_stage(NamedTempFile::new_in(tmp.path()).unwrap()).unwrap();
        pack.push(&mut io::repeat(82), id, LEN).unwrap();
        assert!(pack.payload.is_empty());
        let (file, count) = pack.finish().unwrap();
        assert_eq!(count, 1);
        let mut checked = BlobPack::open(file.path()).unwrap();
        checked.verify_all().unwrap();
        assert!(file.as_file().metadata().unwrap().len() > LEN);
    }
}
