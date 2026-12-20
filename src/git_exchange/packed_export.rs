//! A private, streaming, no-delta Git pack sink for fresh bare exports.
use super::{GitId, GitKind, git_err, invalid, objs};
use gix::{
    features::{
        hash::crc32_update,
        zlib::{Status, stream::deflate},
    },
    hash,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, BufReader, BufWriter, Read, Seek, Write},
    path::{Path, PathBuf},
};

pub(super) struct PackedExport {
    dir: PathBuf,
    hash: hash::Kind,
    chunk: Chunk,
    compressor: deflate::Compress,
    buffer: Vec<u8>,
    entries: BTreeMap<GitId, Record>,
}

struct Chunk {
    out: BufWriter<File>,
    offset: u64,
    crc: u32,
}

struct Record {
    offset: u64,
    crc: u32,
    header: [u8; 10],
    length: usize,
}

impl Write for Chunk {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let n = self.out.write(data)?;
        self.offset += n as u64;
        self.crc = crc32_update(self.crc, &data[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

struct Compressed<'a> {
    chunk: &'a mut Chunk,
    compressor: &'a mut deflate::Compress,
    buffer: &'a mut [u8],
}

impl Compressed<'_> {
    fn write_buffer(&mut self, mut data: &[u8], finish: bool) -> io::Result<usize> {
        let input_len = data.len();
        while !data.is_empty() || finish {
            let (before_in, before_out) = (self.compressor.total_in(), self.compressor.total_out());
            let flush = if finish {
                deflate::FlushCompress::Finish
            } else {
                deflate::FlushCompress::None
            };
            let status = self
                .compressor
                .compress(data, self.buffer, flush)
                .map_err(git_err)?;
            let consumed = (self.compressor.total_in() - before_in) as usize;
            let emitted = (self.compressor.total_out() - before_out) as usize;
            self.chunk.write_all(&self.buffer[..emitted])?;
            data = &data[consumed..];
            if status == Status::StreamEnd {
                if !finish || !data.is_empty() {
                    return Err(invalid("Git pack zlib stream ended unexpectedly"));
                }
                return Ok(input_len);
            }
            if consumed == 0 && emitted == 0 {
                return Err(invalid("Git pack zlib writer stopped before completion"));
            }
        }
        Ok(input_len)
    }
}

impl Write for Compressed<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.write_buffer(data, false)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.write_buffer(&[], true).map(|_| ())
    }
}

struct Body<'a, W> {
    writer: &'a mut W,
    hasher: hash::Hasher,
    left: u64,
}

impl<W: Write> Write for Body<'_, W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.len() as u64 > self.left {
            return Err(invalid("Git packed object exceeds its declared length"));
        }
        let n = self.writer.write(data)?;
        self.hasher.update(&data[..n]);
        self.left -= n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        // The verifier's body writer cannot end a pack member early.
        Ok(())
    }
}

impl PackedExport {
    pub(super) fn create(bare: &Path, hash: hash::Kind) -> io::Result<Self> {
        let dir = bare.join("objects/pack");
        let file = File::create_new(dir.join("ravel-incomplete.pack"))?;
        let mut out = BufWriter::with_capacity(128 << 10, file);
        out.write_all(b"PACK\x00\x00\x00\x02\x00\x00\x00\x00")?;
        Ok(Self {
            dir,
            hash,
            chunk: Chunk {
                out,
                offset: 12,
                crc: 0,
            },
            compressor: deflate::Compress::new(),
            buffer: vec![0; 64 << 10],
            entries: BTreeMap::new(),
        })
    }

    pub(super) fn write_body(
        &mut self,
        kind: GitKind,
        length: u64,
        copy: impl FnOnce(&mut dyn Write) -> io::Result<()>,
    ) -> io::Result<GitId> {
        // Include the Git loose-object header in the existing standard object
        // hash, but only the separate pack header and zlib stream on disk.
        let chunk = &mut self.chunk;
        let offset = chunk.offset;
        chunk.crc = 0;
        let kind_bits = match kind {
            GitKind::Commit => 1,
            GitKind::Tree => 2,
            GitKind::Blob => 3,
            GitKind::Tag => 4,
        };
        let (header, header_bytes) = entry_header(kind_bits, length);
        chunk.write_all(&header[..header_bytes])?;
        self.compressor.reset();
        let mut compressed = Compressed {
            chunk,
            compressor: &mut self.compressor,
            buffer: &mut self.buffer,
        };
        let mut hasher = hash::hasher(self.hash);
        hasher.update(&objs::encode::loose_header(kind, length));
        let mut body = Body {
            writer: &mut compressed,
            hasher,
            left: length,
        };
        copy(&mut body)?;
        if body.left != 0 {
            return Err(invalid(
                "Git packed object ended before its declared length",
            ));
        }
        let id = body.hasher.try_finalize().map_err(git_err)?;
        compressed.flush()?;
        let chunk = &mut self.chunk;
        match self.entries.entry(id) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(Record {
                    offset,
                    crc: chunk.crc,
                    header,
                    length: header_bytes,
                });
            }
            std::collections::btree_map::Entry::Occupied(_) => {
                chunk.out.seek(io::SeekFrom::Start(offset))?;
                chunk.out.get_mut().set_len(offset)?;
                chunk.offset = offset;
            }
        }
        Ok(id)
    }

    pub(super) fn finish(self) -> io::Result<()> {
        self.seal().map(|_| ())
    }

    /// Native bridge targets already holding some names need only the exact
    /// missing members. Copy their checked no-delta frames without decoding
    /// or recompressing them, then build a new matching canonical index.
    pub(super) fn finish_selected(self, selected: &BTreeSet<GitId>) -> io::Result<Option<GitId>> {
        if selected.is_empty() {
            return Ok(None);
        }
        if selected.iter().any(|id| !self.entries.contains_key(id)) {
            return Err(invalid("selected Git bridge pack object was not staged"));
        }
        if selected.len() == self.entries.len() {
            return self.seal().map(Some);
        }
        let PackedExport {
            dir,
            hash,
            chunk,
            compressor,
            buffer,
            entries,
        } = self;
        let stream = chunk.out.into_inner().map_err(|e| e.into_error())?;
        let old_bytes = stream.metadata()?.len();
        let old_path = dir.join("ravel-incomplete.pack");
        let filtered_path = dir.join("ravel-selected.pack");
        drop(stream);
        let mut input = BufReader::with_capacity(128 << 10, File::open(&old_path)?);
        let mut ordered: Vec<_> = entries.into_iter().collect();
        ordered.sort_unstable_by_key(|(_, entry)| entry.offset);
        let file = File::create_new(&filtered_path)?;
        let mut out = BufWriter::with_capacity(128 << 10, file);
        out.write_all(b"PACK\x00\x00\x00\x02\x00\x00\x00\x00")?;
        let mut result = Chunk {
            out,
            offset: 12,
            crc: 0,
        };
        let mut kept = BTreeMap::new();
        for (i, (id, entry)) in ordered.iter().enumerate() {
            if !selected.contains(id) {
                continue;
            }
            let next = ordered.get(i + 1).map_or(old_bytes, |(_, n)| n.offset);
            let copy_bytes = next
                .checked_sub(entry.offset)
                .filter(|range| *range > entry.length as u64 && next <= old_bytes)
                .ok_or_else(|| invalid("selected Git pack frame is outside its staged extent"))?;
            input.seek(io::SeekFrom::Start(entry.offset))?;
            let offset = result.offset;
            result.crc = 0;
            if io::copy(&mut (&mut input).take(copy_bytes), &mut result)? != copy_bytes
                || result.crc != entry.crc
            {
                return Err(invalid(
                    "selected Git pack member changed before publication",
                ));
            }
            kept.insert(
                *id,
                Record {
                    offset,
                    crc: entry.crc,
                    length: entry.length,
                    header: entry.header,
                },
            );
        }
        if kept.len() != selected.len() {
            return Err(invalid("selected Git pack lost a requested member"));
        }
        result.flush()?;
        let Chunk { out, offset, crc } = result;
        drop(out);
        drop(input);
        fs::remove_file(&old_path)?;
        // Both names are inside the private scratch; the live bare
        // repository is still unchanged.
        fs::rename(filtered_path, &old_path)?;
        let file = fs::OpenOptions::new().write(true).open(&old_path)?;
        let chunk = Chunk {
            out: BufWriter::with_capacity(128 << 10, file),
            offset,
            crc,
        };
        Self {
            dir,
            hash,
            chunk,
            compressor,
            buffer,
            entries: kept,
        }
        .seal()
        .map(Some)
    }

    fn seal(self) -> io::Result<GitId> {
        let mut stream = self.chunk.out.into_inner().map_err(|e| e.into_error())?;
        let count = u32::try_from(self.entries.len())
            .map_err(|_| invalid("Git pack object count is not representable"))?;
        stream.seek(io::SeekFrom::Start(8))?;
        stream.write_all(&count.to_be_bytes())?;
        let stage_path = self.dir.join("ravel-incomplete.pack");
        let mut input = BufReader::with_capacity(128 << 10, File::open(&stage_path)?);
        let pack_id = Self::verify_members(
            self.hash,
            &self.entries,
            &mut input,
            count,
            stream.metadata()?.len(),
        )?;
        stream.seek(io::SeekFrom::End(0))?;
        stream.write_all(pack_id.as_slice())?;
        drop(stream);
        drop(input);

        let index = File::create_new(self.dir.join(format!("pack-{pack_id}.idx")))?;
        write_index(
            BufWriter::with_capacity(128 << 10, index),
            self.hash,
            pack_id,
            &self.entries,
        )?;
        fs::rename(stage_path, self.dir.join(format!("pack-{pack_id}.pack")))?;
        Ok(pack_id)
    }
    fn verify_members(
        hash: hash::Kind,
        entries: &BTreeMap<GitId, Record>,
        input: &mut impl Read,
        count: u32,
        pack_bytes: u64,
    ) -> io::Result<GitId> {
        let mut hasher = hash::hasher(hash);
        let mut pack_header = [0; 12];
        input.read_exact(&mut pack_header)?;
        if &pack_header[..8] != b"PACK\x00\x00\x00\x02" || pack_header[8..] != count.to_be_bytes() {
            return Err(invalid("Git pack header did not survive staging"));
        }
        hasher.update(&pack_header);
        let mut ordered: Vec<_> = entries.values().collect();
        ordered.sort_unstable_by_key(|entry| entry.offset);
        let mut current = 12u64;
        let mut scratch = vec![0; 128 << 10];
        for (i, entry) in ordered.iter().enumerate() {
            let next = ordered.get(i + 1).map_or(pack_bytes, |n| n.offset);
            if entry.offset != current || next <= current + entry.length as u64 || next > pack_bytes
            {
                return Err(invalid("Git pack member boundaries differ after staging"));
            }
            input.read_exact(&mut scratch[..entry.length])?;
            if scratch[..entry.length] != entry.header[..entry.length] {
                return Err(invalid("Git pack member header differs after staging"));
            }
            let mut crc = crc32_update(0, &scratch[..entry.length]);
            hasher.update(&scratch[..entry.length]);
            current += entry.length as u64;
            while current < next {
                let take = (next - current).min(scratch.len() as u64) as usize;
                input.read_exact(&mut scratch[..take])?;
                hasher.update(&scratch[..take]);
                crc = crc32_update(crc, &scratch[..take]);
                current += take as u64;
            }
            if crc != entry.crc {
                return Err(invalid("Git pack member CRC differs after staging"));
            }
        }
        if current != pack_bytes || input.read(&mut [0])? != 0 {
            return Err(invalid("Git pack has unexpected staged trailing bytes"));
        }
        hasher.try_finalize().map_err(git_err)
    }
}

fn entry_header(kind: u8, mut size: u64) -> ([u8; 10], usize) {
    let mut head = [0; 10];
    head[0] = (kind << 4) | (size & 15) as u8;
    size >>= 4;
    let mut n = 1;
    while size != 0 {
        head[n - 1] |= 0x80;
        head[n] = (size & 127) as u8;
        size >>= 7;
        n += 1;
    }
    (head, n)
}

fn write_index<W: Write>(
    out: W,
    kind: hash::Kind,
    pack: GitId,
    records: &BTreeMap<GitId, Record>,
) -> io::Result<()> {
    let mut out = hash::io::Write::new(out, kind);
    out.write_all(b"\xfftOc\x00\x00\x00\x02")?;
    let mut fanout = [0u32; 256];
    for id in records.keys() {
        fanout[usize::from(id.as_slice()[0])] += 1;
    }
    let mut cumulative = 0;
    for n in fanout {
        cumulative += n;
        out.write_all(&cumulative.to_be_bytes())?;
    }
    for id in records.keys() {
        out.write_all(id.as_slice())?;
    }
    for record in records.values() {
        out.write_all(&record.crc.to_be_bytes())?;
    }
    let mut wide = 0u32;
    for record in records.values() {
        let value = if record.offset < 1 << 31 {
            record.offset as u32
        } else {
            let i = wide | (1 << 31);
            wide += 1;
            i
        };
        out.write_all(&value.to_be_bytes())?;
    }
    for record in records.values().filter(|row| row.offset >= 1 << 31) {
        out.write_all(&record.offset.to_be_bytes())?;
    }
    out.write_all(pack.as_slice())?;
    let index_hash = out.hash.try_finalize().map_err(git_err)?;
    out.inner.write_all(index_hash.as_slice())?;
    out.inner.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_preserves_wide_offsets_and_both_digest_widths() {
        for kind in [hash::Kind::Sha1, hash::Kind::Sha256] {
            let id =
                |byte: u8| GitId::try_from(vec![byte; kind.len_in_bytes()].as_slice()).unwrap();
            let rows = BTreeMap::from([
                (
                    id(1),
                    Record {
                        offset: 12,
                        crc: 5,
                        header: [0; 10],
                        length: 1,
                    },
                ),
                (
                    id(2),
                    Record {
                        offset: (1 << 32) + 131,
                        crc: 6,
                        header: [0; 10],
                        length: 1,
                    },
                ),
            ]);
            let mut index = Vec::new();
            write_index(&mut index, kind, id(3), &rows).unwrap();
            let offsets = 8 + 4 * 256 + 2 * kind.len_in_bytes() + 2 * 4;
            assert_eq!(&index[offsets..offsets + 4], &12u32.to_be_bytes());
            assert_eq!(
                &index[offsets + 4..offsets + 8],
                &0x8000_0000u32.to_be_bytes()
            );
            assert_eq!(
                &index[offsets + 8..offsets + 16],
                &((1u64 << 32) + 131).to_be_bytes()
            );
            assert_eq!(index.len(), offsets + 16 + 2 * kind.len_in_bytes());
        }
    }

    #[test]
    fn complete_staged_readback_rejects_a_changed_member() {
        let kind = hash::Kind::Sha256;
        let id = GitId::try_from([1; 32].as_slice()).unwrap();
        let bytes = [0x31, 0x78, 0x9c, 0, 7];
        let mut encoded = b"PACK\x00\x00\x00\x02\x00\x00\x00\x01".to_vec();
        encoded.extend(bytes);
        let rows = BTreeMap::from([(
            id,
            Record {
                offset: 12,
                crc: crc32_update(0, &bytes),
                header: [0x31, 0, 0, 0, 0, 0, 0, 0, 0, 0],
                length: 1,
            },
        )]);
        let length = encoded.len() as u64;
        PackedExport::verify_members(kind, &rows, &mut encoded.as_slice(), 1, length).unwrap();
        // A toy staged record, not a real repository, tests the write/read barrier.
        *encoded.last_mut().unwrap() ^= 1;
        let error = PackedExport::verify_members(kind, &rows, &mut encoded.as_slice(), 1, length)
            .unwrap_err();
        assert!(error.to_string().contains("CRC"));
    }
}
