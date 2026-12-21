//! Optional immutable Blob packs. A pack never replaces or retires loose data.
use crate::{
    format::Kind,
    object::{ObjectId, blob_hasher},
    pool::LoosePool,
    repository::Repository,
    selector::Revision,
};
use serde::Serialize;
use std::{
    collections::BTreeSet,
    fs::File,
    io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::Path,
    sync::Arc,
};
use tempfile::NamedTempFile;

mod codec;
mod ingest;
mod live;
mod streaming;
pub(crate) use ingest::CompactIngest;
pub(crate) use live::LivePack;
pub(crate) use streaming::StreamingPack;

pub use codec::PackEncoding;
use codec::{COMPACT_MAX, COMPACT_MIN, Decoder, Frame};

#[cfg(test)]
const MAGIC: &[u8; 8] = b"RVPK\0\x01\0\0";
const PREFIX: u64 = 12;
const ROW: u64 = 40;
pub(crate) const MAX_ROWS: usize = 1_000_000;
pub(crate) const MAX_BYTES: u64 = 16 << 30;
const MAX_DONORS: usize = 16;

#[derive(Debug, Serialize)]
pub struct PackRecovery {
    pub commit: String,
    pub checked_blobs: usize,
    pub needed_blobs: usize,
    pub installed_blobs: usize,
    pub donor_bytes: u64,
    pub dry_run: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Entry {
    id: ObjectId,
    offset: u64,
}

/// An explicitly opened physical pack. Lookup verifies the selected Blob's logical identity.
pub struct BlobPack {
    file: BufReader<File>,
    entries: Arc<Vec<Entry>>,
    data_end: u64,
    encoding: PackEncoding,
    payload: Vec<u8>,
    decoder: Decoder,
}

impl BlobPack {
    /// Size of one physical pack if no record uses compression. Raw packs
    /// with these exact decoded lengths have this size; compact packs do
    /// not exceed it.
    pub(crate) fn file_size_if_uncompressed(
        records: usize,
        payload: u64,
        encoding: PackEncoding,
    ) -> io::Result<u64> {
        if records > MAX_ROWS {
            return invalid("too many Blob pack records");
        }
        if payload > MAX_BYTES {
            return invalid("decoded Blob pack payload exceeds 16 GiB");
        }
        let records = records as u64;
        let metadata = PREFIX + records * encoding.header_bytes();
        let data = metadata
            .checked_add(payload)
            .filter(|n| encoding == PackEncoding::Compact || *n <= MAX_BYTES)
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "Blob pack exceeds data bound")
            })?;
        Ok(data + records * ROW + 32 + 8)
    }

    /// Pack the distinct Blob closure of an exact commit, without collecting or changing refs.
    pub fn write_revision(
        repo: &Repository,
        source: &Revision,
        destination: &Path,
    ) -> io::Result<(ObjectId, usize)> {
        Self::write_revision_encoded(repo, source, destination, PackEncoding::Raw)
    }

    pub fn write_revision_encoded(
        repo: &Repository,
        source: &Revision,
        destination: &Path,
        encoding: PackEncoding,
    ) -> io::Result<(ObjectId, usize)> {
        let commit = repo.inspect_revision(source)?.id;
        let blobs: Vec<_> = crate::bundle::closure_for_full_emission(repo, &[commit])?
            .into_iter()
            .filter_map(|(id, kind)| (kind == Kind::Blob).then_some(id))
            .collect();
        let count = blobs.len();
        Self::write_encoded(repo.pool(), blobs, destination, encoding)?;
        Ok((commit, count))
    }

    /// Publish one sorted, restartable pack without overwriting anything. All loose inputs
    /// remain unchanged, even if the process stops before publication.
    pub fn write(pool: &LoosePool, ids: Vec<ObjectId>, destination: &Path) -> io::Result<()> {
        Self::write_encoded(pool, ids, destination, PackEncoding::Raw)
    }

    pub fn write_encoded(
        pool: &LoosePool,
        ids: Vec<ObjectId>,
        destination: &Path,
        encoding: PackEncoding,
    ) -> io::Result<()> {
        let directory = destination
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut temp = NamedTempFile::new_in(directory)?;
        Self::write_encoded_stage(pool, ids, temp.as_file_mut(), encoding)?;
        temp.as_file().sync_all()?;
        Self::open(temp.path())?.verify_all()?;
        temp.persist_noclobber(destination)
            .map_err(|err| err.error)?;
        #[cfg(unix)]
        File::open(directory)?.sync_all()?;
        Ok(())
    }

    /// Emit a generation into an exclusively owned empty stage. The catalog
    /// caller still verifies the resolved layout and exact physical file.
    pub(crate) fn write_encoded_stage(
        pool: &LoosePool,
        mut ids: Vec<ObjectId>,
        file: &mut File,
        encoding: PackEncoding,
    ) -> io::Result<()> {
        if ids.len() > MAX_ROWS {
            return invalid("too many Blob pack records");
        }
        ids.sort_unstable();
        ids.dedup();
        {
            let mut writer = BufWriter::new(file);
            writer.write_all(encoding.magic())?;
            writer.write_all(&(ids.len() as u32).to_le_bytes())?;
            let mut next = PREFIX;
            let mut decoded_total = 0;
            let mut entries = Vec::with_capacity(ids.len());
            let mut payload = Vec::new();
            let mut compressor = None;
            for id in ids {
                let mut append = |frame: Frame, writer: &mut BufWriter<&mut File>| {
                    add_decoded(&mut decoded_total, frame.decoded)?;
                    entries.push(Entry { id, offset: next });
                    next = record_end(next, frame.stored, encoding)?;
                    frame.write(writer, encoding)
                };
                if encoding == PackEncoding::Compact {
                    let len = pool.blob_length(id)?;
                    if (COMPACT_MIN..=COMPACT_MAX).contains(&len) {
                        payload.clear();
                        pool.copy_blob_sized(id, len, &mut payload)?;
                        if let Some(coded) = compress_if_smaller(&mut compressor, &payload)? {
                            append(
                                Frame {
                                    id,
                                    decoded: len,
                                    stored: coded.len() as u64,
                                    compressed: true,
                                },
                                &mut writer,
                            )?;
                            writer.write_all(&coded)?;
                        } else {
                            append(Frame::raw(id, len), &mut writer)?;
                            writer.write_all(&payload)?;
                        }
                        continue;
                    }
                }
                pool.copy_framed_blob(id, &mut writer, |len, out| {
                    append(Frame::raw(id, len), out)
                })?;
            }
            write_index(&mut writer, entries, next, encoding)?;
            writer.flush()?;
        }
        Ok(())
    }

    pub fn open(path: &Path) -> io::Result<Self> {
        Self::open_limit(path, MAX_ROWS)
    }

    fn open_limit(path: &Path, limit: usize) -> io::Result<Self> {
        Self::open_impl::<true>(path, limit)
    }

    fn open_impl<const BATCHED: bool>(path: &Path, limit: usize) -> io::Result<Self> {
        Self::read_impl::<BATCHED>(open_pack_file(path)?, limit)
    }

    pub(crate) fn open_inventory(file: File) -> io::Result<Self> {
        if !file.metadata()?.is_file() {
            return invalid("Blob pack is not an ordinary inventory file");
        }
        Self::read_impl::<true>(file, MAX_ROWS)
    }

    fn read_impl<const BATCHED: bool>(file: File, limit: usize) -> io::Result<Self> {
        let mut file = BufReader::new(file);
        let length = file.get_ref().metadata()?.len();
        let PackIndex {
            encoding,
            entries,
            data_end,
        } = read_inventory::<BATCHED>(&mut file, length, limit)?;
        Ok(Self {
            file,
            entries: Arc::new(entries),
            data_end,
            encoding,
            payload: Vec::new(),
            decoder: Decoder::default(),
        })
    }

    /// Reconstruct an index in memory when the footer is missing or corrupt. No payload
    /// is accepted without checking the full logical Blob hash and strictly ordered IDs.
    pub fn recover_index(path: &Path) -> io::Result<Self> {
        Self::recover_index_limit(path, MAX_ROWS)
    }

    fn recover_index_limit(path: &Path, limit: usize) -> io::Result<Self> {
        let mut file = BufReader::new(open_pack_file(path)?);
        let (encoding, count) = read_header(&mut file, limit)?;
        if file.get_ref().metadata()?.len() < PREFIX + count as u64 * encoding.header_bytes() {
            return invalid("Blob pack records are truncated");
        }
        let mut entries = Vec::<Entry>::with_capacity(count);
        let mut payload = Vec::new();
        let mut decoder = Decoder::default();
        let mut offset = PREFIX;
        let mut decoded_total = 0;
        for _ in 0..count {
            let frame = Frame::read(&mut file, encoding)?;
            if entries
                .last()
                .is_some_and(|previous| previous.id >= frame.id)
            {
                return invalid("unordered Blob pack record headers");
            }
            add_decoded(&mut decoded_total, frame.decoded)?;
            let end = record_end(offset, frame.stored, encoding)?;
            copy_frame(
                &mut file,
                frame,
                &mut io::sink(),
                &mut payload,
                &mut decoder,
            )?;
            entries.push(Entry {
                id: frame.id,
                offset,
            });
            offset = end;
        }
        Ok(Self {
            file,
            entries: Arc::new(entries),
            data_end: offset,
            encoding,
            payload,
            decoder,
        })
    }

    pub fn encoding(&self) -> PackEncoding {
        self.encoding
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Index-validated framing spans, including each record header and encoded body.
    pub(crate) fn indexed_spans(&self) -> impl Iterator<Item = (ObjectId, u64)> + '_ {
        let endpoints = self
            .entries
            .iter()
            .skip(1)
            .map(|entry| entry.offset)
            .chain(std::iter::once(self.data_end));
        self.entries
            .iter()
            .zip(endpoints)
            .map(|(entry, end)| (entry.id, end - entry.offset))
    }

    pub(crate) fn into_ids(self) -> impl Iterator<Item = ObjectId> {
        let Self { entries, .. } = self;
        Arc::unwrap_or_clone(entries)
            .into_iter()
            .map(|entry| entry.id)
    }

    pub(crate) fn matches_ids(&self, ids: impl IntoIterator<Item = ObjectId>) -> bool {
        self.entries.iter().map(|entry| entry.id).eq(ids)
    }

    /// Read the exact indexed record headers, not their decoded bodies.
    /// The caller still verifies the entire physical file and every logical
    /// body before this measurement can influence publication.
    pub(crate) fn decoded_bytes(&mut self) -> io::Result<u64> {
        let mut decoded = 0;
        for index in 0..self.entries.len() {
            add_decoded(&mut decoded, self.open_entry(index)?.decoded)?;
        }
        Ok(decoded)
    }

    pub(crate) fn physical_len(&self) -> io::Result<u64> {
        self.file
            .get_ref()
            .metadata()
            .map(|metadata| metadata.len())
    }

    fn find(&self, id: ObjectId) -> io::Result<usize> {
        self.entries
            .binary_search_by_key(&id, |entry| entry.id)
            .map_err(|_| io::Error::new(io::ErrorKind::NotFound, "Blob is absent from pack"))
    }

    pub(crate) fn record_length(&mut self, id: ObjectId) -> io::Result<u64> {
        let index = self.find(id)?;
        Ok(self.open_entry(index)?.decoded)
    }

    pub(crate) fn copy_framed<W: Write>(
        &mut self,
        id: ObjectId,
        output: &mut W,
        prefix: impl FnOnce(u64, &mut W) -> io::Result<()>,
    ) -> io::Result<()> {
        let index = self.find(id)?;
        let entry = self.open_entry(index)?;
        prefix(entry.decoded, output)?;
        self.copy_frame(entry, output)
    }

    /// The caller verifies the exact Blob ID during destination publication.
    pub(crate) fn feed_record<T>(
        &mut self,
        id: ObjectId,
        consume: impl FnOnce(u64, &mut dyn Read) -> io::Result<T>,
    ) -> io::Result<T> {
        let index = self.find(id)?;
        let frame = self.open_entry(index)?;
        if frame.compressed {
            consume(
                frame.decoded,
                &mut self.decoder.bytes(&mut self.file, frame)?,
            )
        } else {
            consume(frame.decoded, &mut (&mut self.file).take(frame.decoded))
        }
    }

    /// Output bytes are provisional until the identity check succeeds.
    pub fn copy_blob(&mut self, id: ObjectId, mut output: impl Write) -> io::Result<()> {
        let index = self.find(id)?;
        self.read_entry(index, &mut output)
    }

    pub fn verify_all(&mut self) -> io::Result<()> {
        if self.prefers_buffered_scan() {
            self.verify_all_impl::<true>()
        } else {
            self.verify_all_impl::<false>()
        }
    }

    /// In addition to every logical Blob, check that the physical file is
    /// exactly the generation named by the catalog. Traverse payloads once
    /// even for compact records; compressed bytes also feed the outer hash.
    pub(crate) fn verify_catalog_identity(&mut self, expected: ObjectId) -> io::Result<()> {
        if self.checked_pack_identity()? != expected {
            return invalid("packed inventory file differs from committed physical identity");
        }
        Ok(())
    }

    pub(crate) fn checked_pack_identity(&mut self) -> io::Result<ObjectId> {
        self.catalog_identity_with_install(None)
    }

    /// Verify the encoded pack and each decoded Blob while installing it
    /// into an immutable destination pool. No metadata publication occurs.
    pub(crate) fn install_verified_catalog(
        &mut self,
        expected: ObjectId,
        pool: &LoosePool,
    ) -> io::Result<()> {
        if self.catalog_identity_with_install(Some(pool))? != expected {
            return invalid("installed Blob pack differs from its exact physical identity");
        }
        Ok(())
    }

    fn catalog_identity_with_install(&mut self, pool: Option<&LoosePool>) -> io::Result<ObjectId> {
        self.file.seek(SeekFrom::Start(0))?;
        let mut input = DigestReader {
            input: &mut self.file,
            hash: blake3::Hasher::new(),
        };
        let (encoding, count) = read_header(&mut input, MAX_ROWS)?;
        if encoding != self.encoding || count != self.entries.len() {
            return invalid("Blob pack header changed during catalog verification");
        }
        let mut decoded_total = 0;
        for (n, &entry) in self.entries.iter().enumerate() {
            let boundary = self.entries.get(n + 1).map_or(self.data_end, |e| e.offset);
            let frame = checked_frame(&mut input, encoding, entry, boundary)?;
            add_decoded(&mut decoded_total, frame.decoded)?;
            if let Some(pool) = pool {
                if frame.compressed {
                    let decoded = self.decoder.bytes(&mut input, frame)?;
                    pool.put_blob_expected(decoded, frame.decoded, frame.id)?;
                } else {
                    pool.put_blob_expected(
                        (&mut input).take(frame.decoded),
                        frame.decoded,
                        frame.id,
                    )?;
                }
            } else {
                copy_frame(
                    &mut input,
                    frame,
                    &mut io::sink(),
                    &mut self.payload,
                    &mut self.decoder,
                )?;
            }
        }
        // The index/footer were already verified on open. Include them
        // verbatim in the same physical digest, with an exact EOF check.
        let footer = count as u64 * ROW + 40;
        if io::copy(&mut (&mut input).take(footer + 1), &mut io::sink())? != footer {
            return invalid("packed inventory file differs from committed physical identity");
        }
        Ok(ObjectId(*input.hash.finalize().as_bytes()))
    }

    fn prefers_buffered_scan(&self) -> bool {
        !self.entries.is_empty()
            && self.data_end - PREFIX <= self.file.capacity() as u64 * self.entries.len() as u64
    }

    fn verify_all_impl<const SEQUENTIAL: bool>(&mut self) -> io::Result<()> {
        let mut next = None;
        let mut decoded_total = 0;
        for index in 0..self.entries.len() {
            let frame = if SEQUENTIAL {
                self.follow_entry(index, &mut next)?
            } else {
                self.open_entry(index)?
            };
            add_decoded(&mut decoded_total, frame.decoded)?;
            self.copy_frame(frame, &mut io::sink())?;
        }
        Ok(())
    }

    /// Verify the complete pack first, then restore only its exact Blobs.
    /// This never writes refs, indexes, or metadata objects.
    pub fn hydrate(&mut self, pool: &LoosePool) -> io::Result<usize> {
        self.verify_all()?;
        let reuse = self.prefers_buffered_scan();
        let mut next = None;
        for index in 0..self.entries.len() {
            let frame = if reuse {
                self.follow_entry(index, &mut next)?
            } else {
                self.open_entry(index)?
            };
            self.install_frame(frame, pool)?;
        }
        Ok(self.entries.len())
    }

    /// Recover only absent Blobs reachable from one exact commit. Each selected
    /// donor is verified before any writes; corrupted local files are never replaced.
    pub fn recover_revision(
        repo: &Repository,
        source: &Revision,
        paths: &[impl AsRef<Path>],
        rebuild_index: bool,
        dry_run: bool,
    ) -> io::Result<PackRecovery> {
        if !(1..=MAX_DONORS).contains(&paths.len()) {
            return invalid("Blob recovery requires 1–16 donor packs");
        }
        let commit = repo.inspect_revision(source)?.id;
        let mut missing = BTreeSet::new();
        let verified = crate::verify::walk_with_blob_check(
            repo,
            vec![(Kind::Commit, commit)],
            |_, _| Ok(()),
            |id| match repo.pool().verify_blob(id) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    missing.insert(id);
                    Ok(())
                }
                Err(error) => Err(error),
            },
        )?;
        let needed_blobs = missing.len();
        let mut donor_count = 0;
        let mut donor_bytes = 0u64;
        let mut plan = Vec::new();
        // The first named pack containing a needed ID is authoritative for
        // this recovery. Do not silently hide corrupt selected donor bytes.
        for path in paths {
            if missing.is_empty() {
                break;
            }
            let mut pack = if rebuild_index {
                Self::recover_index_limit(path.as_ref(), MAX_ROWS - donor_count)?
            } else {
                Self::open_limit(path.as_ref(), MAX_ROWS - donor_count)?
            };
            donor_count += pack.len();
            let selected: Vec<_> = if missing.len() < pack.len() {
                missing
                    .iter()
                    .filter_map(|id| pack.entries.binary_search_by_key(id, |entry| entry.id).ok())
                    .collect()
            } else {
                pack.entries
                    .iter()
                    .enumerate()
                    .filter_map(|(n, entry)| missing.contains(&entry.id).then_some(n))
                    .collect()
            };
            let mut next = None;
            for &index in &selected {
                let frame = pack.follow_entry(index, &mut next)?;
                add_decoded(&mut donor_bytes, frame.decoded)?;
                pack.copy_frame(frame, &mut io::sink())?;
                if !missing.remove(&frame.id) {
                    return invalid("Blob recovery plan selected one object more than once");
                }
            }
            if !selected.is_empty() {
                // Keep bounded scratch only for the donor currently being read.
                pack.decoder = Decoder::default();
                plan.push((pack, selected));
            }
        }
        if !missing.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!(
                    "donor packs cannot recover {} Blob(s); first missing {}; no objects installed",
                    missing.len(),
                    missing.first().unwrap()
                ),
            ));
        }
        if !dry_run {
            for (mut pack, selected) in plan {
                let mut next = None;
                for index in selected {
                    let frame = pack.follow_entry(index, &mut next)?;
                    pack.install_frame(frame, repo.pool())?;
                    #[cfg(test)]
                    if std::env::var_os("RAVEL_TEST_PACK_RECOVER_CUT").is_some() {
                        std::process::exit(90);
                    }
                }
            }
        }
        Ok(PackRecovery {
            commit: commit.to_string(),
            checked_blobs: verified.blobs,
            needed_blobs,
            installed_blobs: if dry_run { 0 } else { needed_blobs },
            donor_bytes,
            dry_run,
        })
    }

    fn read_entry(&mut self, index: usize, output: &mut impl Write) -> io::Result<()> {
        let frame = self.open_entry(index)?;
        self.copy_frame(frame, output)
    }

    fn copy_frame(&mut self, frame: Frame, output: &mut impl Write) -> io::Result<()> {
        copy_frame(
            &mut self.file,
            frame,
            output,
            &mut self.payload,
            &mut self.decoder,
        )
    }

    fn install_frame(&mut self, frame: Frame, pool: &LoosePool) -> io::Result<()> {
        if frame.compressed {
            let bytes = self.decoder.bytes(&mut self.file, frame)?;
            pool.put_blob_expected(bytes, frame.decoded, frame.id)?;
        } else {
            pool.put_blob_expected(
                (&mut self.file).take(frame.decoded),
                frame.decoded,
                frame.id,
            )?;
        }
        Ok(())
    }

    fn follow_entry(&mut self, index: usize, next: &mut Option<usize>) -> io::Result<Frame> {
        let boundary = self.entry_boundary(index);
        let small = boundary - self.entries[index].offset <= self.file.capacity() as u64;
        let result = if *next == Some(index) && small {
            self.at_entry(index)?
        } else {
            // Preserve the original aligned direct-read path for payloads
            // larger than the buffer rather than consume a stale small tail.
            self.open_entry(index)?
        };
        *next = Some(index + 1);
        Ok(result)
    }

    fn open_entry(&mut self, index: usize) -> io::Result<Frame> {
        self.file
            .seek(SeekFrom::Start(self.entries[index].offset))?;
        self.at_entry(index)
    }

    fn entry_boundary(&self, index: usize) -> u64 {
        self.entries
            .get(index + 1)
            .map_or(self.data_end, |next| next.offset)
    }

    /// Caller is positioned at this indexed record. Its verified exact end
    /// permits the next contiguous record to consume the existing read buffer.
    fn at_entry(&mut self, index: usize) -> io::Result<Frame> {
        let entry = self.entries[index];
        let boundary = self.entry_boundary(index);
        checked_frame(&mut self.file, self.encoding, entry, boundary)
    }
}

struct PackIndex {
    encoding: PackEncoding,
    entries: Vec<Entry>,
    data_end: u64,
}

fn read_inventory<const BATCHED: bool>(
    file: &mut (impl Read + Seek),
    length: u64,
    limit: usize,
) -> io::Result<PackIndex> {
    let (encoding, count) = read_header(file, limit)?;
    let footer_len = count as u64 * ROW + 40;
    let Some(data_end) = length
        .checked_sub(footer_len)
        .filter(|n| (PREFIX..=MAX_BYTES).contains(n))
    else {
        return invalid("invalid Blob pack length");
    };
    file.seek(SeekFrom::Start(data_end))?;
    let mut index_digest = index_hasher(encoding);
    let mut entries = Vec::with_capacity(count);
    const INDEX_ROWS: usize = 256;
    let mut buffer = [0u8; INDEX_ROWS * ROW as usize];
    while entries.len() < count {
        let rows = (count - entries.len()).min(if BATCHED { INDEX_ROWS } else { 1 });
        let bytes = &mut buffer[..rows * ROW as usize];
        file.read_exact(bytes)?;
        index_digest.update(bytes);
        for row in bytes.chunks_exact(ROW as usize) {
            let id = ObjectId(row[..32].try_into().unwrap());
            let offset = u64::from_le_bytes(row[32..].try_into().unwrap());
            let sane = match entries.last() {
                Some(old) => {
                    let old: &Entry = old;
                    old.id < id && offset >= old.offset + encoding.header_bytes()
                }
                None => offset == PREFIX,
            };
            if !sane || record_end(offset, 0, encoding)? > data_end {
                return invalid("invalid Blob pack index row");
            }
            entries.push(Entry { id, offset });
        }
    }
    if (entries.is_empty() && data_end != PREFIX)
        || read::<32>(file)? != *index_digest.finalize().as_bytes()
        || u64::from_le_bytes(read(file)?) != data_end
    {
        return invalid("invalid Blob pack footer");
    }
    Ok(PackIndex {
        encoding,
        entries,
        data_end,
    })
}

/// Seek through checked selected records without pretending to verify the
/// complete pack. The independently pinned consumer supplies exact Blob IDs.
#[cfg(feature = "s3")]
pub(crate) struct ProjectedBlobPack<R> {
    input: BufReader<R>,
    index: PackIndex,
    scratch: Vec<u8>,
    decoder: Decoder,
}

#[cfg(feature = "s3")]
impl<R: Read + Seek> ProjectedBlobPack<R> {
    pub(crate) fn open(input: R, len: u64) -> io::Result<Self> {
        let mut input = BufReader::new(input);
        let index = read_inventory::<true>(&mut input, len, MAX_ROWS)?;
        Ok(Self {
            input,
            index,
            scratch: Vec::new(),
            decoder: Decoder::default(),
        })
    }

    pub(crate) fn ids(&self) -> impl Iterator<Item = ObjectId> + '_ {
        self.index.entries.iter().map(|entry| entry.id)
    }

    pub(crate) fn copy_exact(
        &mut self,
        id: ObjectId,
        expected: u64,
        mut output: &mut dyn Write,
    ) -> io::Result<()> {
        let frame = self.open_exact_frame(id, expected)?;
        copy_frame(
            &mut self.input,
            frame,
            &mut output,
            &mut self.scratch,
            &mut self.decoder,
        )
    }

    /// Supply one exactly framed record to the owner of the destination
    /// writer; its content ID is checked before the body can be installed.
    pub(crate) fn feed_exact(
        &mut self,
        id: ObjectId,
        expected: u64,
        consume: impl FnOnce(&mut dyn Read) -> io::Result<()>,
    ) -> io::Result<()> {
        let frame = self.open_exact_frame(id, expected)?;
        if frame.compressed {
            consume(&mut self.decoder.bytes(&mut self.input, frame)?)
        } else {
            consume(&mut (&mut self.input).take(frame.decoded))
        }
    }

    fn open_exact_frame(&mut self, id: ObjectId, expected: u64) -> io::Result<Frame> {
        let entries = &self.index.entries;
        let n = entries
            .binary_search_by_key(&id, |entry| entry.id)
            .map_err(|_| {
                io::Error::new(io::ErrorKind::NotFound, "selected Blob is absent from pack")
            })?;
        let entry = entries[n];
        let boundary = entries.get(n + 1).map_or(self.index.data_end, |e| e.offset);
        self.input.seek(SeekFrom::Start(entry.offset))?;
        let frame = checked_frame(&mut self.input, self.index.encoding, entry, boundary)?;
        if frame.decoded != expected {
            return invalid("selected Blob does not match its declared length");
        }
        Ok(frame)
    }

    pub(crate) fn into_inner(self) -> R {
        self.input.into_inner()
    }
}

/// Admit the entire bounded physical pack in one forward pass. The
/// verified manifest supplies every logical Blob identity and decoded length;
/// physical offsets are witnessed by the consumed records and their footer.
#[cfg(feature = "s3")]
pub(crate) fn install_exact_pack_stream(
    source: &mut impl Read,
    len: u64,
    expected_pack: ObjectId,
    items: &std::collections::BTreeMap<ObjectId, u64>,
    pool: &LoosePool,
) -> io::Result<()> {
    let mut input = DigestReader {
        input: source,
        hash: blake3::Hasher::new(),
    };
    let (encoding, count) = read_header(&mut input, items.len().min(MAX_ROWS))?;
    if count != items.len() {
        return invalid("streamed Blob pack count differs from its exact manifest");
    }
    let Some(data_end) = len
        .checked_sub(count as u64 * ROW + 40)
        .filter(|n| (PREFIX..=MAX_BYTES).contains(n))
    else {
        return invalid("streamed Blob pack has an invalid physical length");
    };
    let mut index_expected = index_hasher(encoding);
    let mut offset = PREFIX;
    let mut decoded_total = 0;
    let mut decoder = Decoder::default();
    for (&id, &size) in items {
        let frame = Frame::read(&mut input, encoding)?;
        let next = record_end(offset, frame.stored, encoding)?;
        if frame.id != id || frame.decoded != size || next > data_end {
            return invalid("streamed Blob record differs from its exact manifest");
        }
        add_decoded(&mut decoded_total, size)?;
        index_expected.update(&id.0);
        index_expected.update(&offset.to_le_bytes());
        if frame.compressed {
            pool.put_blob_expected(decoder.bytes(&mut input, frame)?, size, id)?;
        } else {
            pool.put_blob_expected((&mut input).take(size), size, id)?;
        }
        offset = next;
    }
    if offset != data_end {
        return invalid("streamed Blob pack has undeclared record bytes");
    }
    let mut index_observed = index_hasher(encoding);
    for _ in 0..count {
        index_observed.update(&read::<{ ROW as usize }>(&mut input)?);
    }
    let index_expected = index_expected.finalize();
    if index_observed.finalize() != index_expected
        || read::<32>(&mut input)? != *index_expected.as_bytes()
        || u64::from_le_bytes(read(&mut input)?) != data_end
        || input.read(&mut [0])? != 0
        || ObjectId(*input.hash.finalize().as_bytes()) != expected_pack
    {
        return invalid("streamed Blob pack does not match its exact physical identity");
    }
    Ok(())
}

struct DigestReader<R> {
    input: R,
    hash: blake3::Hasher,
}
impl<R: Read> Read for DigestReader<R> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let n = self.input.read(bytes)?;
        self.hash.update(&bytes[..n]);
        Ok(n)
    }
}

fn checked_frame(
    input: &mut impl Read,
    encoding: PackEncoding,
    entry: Entry,
    boundary: u64,
) -> io::Result<Frame> {
    let frame = Frame::read(input, encoding)?;
    if frame.id != entry.id || record_end(entry.offset, frame.stored, encoding)? != boundary {
        return invalid("Blob pack header does not match its index");
    }
    Ok(frame)
}

fn copy_frame(
    input: &mut impl Read,
    frame: Frame,
    output: &mut impl Write,
    raw: &mut Vec<u8>,
    decoder: &mut Decoder,
) -> io::Result<()> {
    if frame.compressed {
        output.write_all(decoder.bytes(input, frame)?)
    } else {
        copy_checked_reusing(input, frame.id, frame.decoded, output, raw)
    }
}

fn add_decoded(total: &mut u64, bytes: u64) -> io::Result<()> {
    *total = total
        .checked_add(bytes)
        .filter(|n| *n <= MAX_BYTES)
        .ok_or_else(|| io::Error::other("decoded Blob pack payload exceeds 16 GiB"))?;
    Ok(())
}

fn read<const N: usize>(file: &mut impl Read) -> io::Result<[u8; N]> {
    let mut buf = [0; N];
    file.read_exact(&mut buf)?;
    Ok(buf)
}

pub(crate) fn open_pack_file(path: &Path) -> io::Result<File> {
    crate::io::open_regular_nofollow(path)
}

fn read_header(file: &mut impl Read, limit: usize) -> io::Result<(PackEncoding, usize)> {
    let magic = read::<8>(file)?;
    let encoding = if magic == *PackEncoding::Raw.magic() {
        PackEncoding::Raw
    } else if magic == *PackEncoding::Compact.magic() {
        PackEncoding::Compact
    } else {
        return invalid("unsupported Blob pack format");
    };
    let count = u32::from_le_bytes(read(file)?) as usize;
    if count > limit {
        return invalid("Blob pack index exceeds its remaining record budget");
    }
    Ok((encoding, count))
}

fn copy_checked_reusing(
    input: &mut impl Read,
    id: ObjectId,
    len: u64,
    output: &mut impl Write,
    buffer: &mut Vec<u8>,
) -> io::Result<()> {
    let size = if len >= 128 << 10 {
        256 << 10
    } else if len >= 32 << 10 {
        64 << 10
    } else {
        16 << 10
    };
    if buffer.len() < size {
        buffer
            .try_reserve_exact(size - buffer.len())
            .map_err(io::Error::other)?;
        buffer.resize(size, 0);
    }
    copy_checked_with(input, id, len, output, &mut buffer[..size])
}

#[cfg(test)]
fn copy_checked(
    input: &mut impl Read,
    id: ObjectId,
    len: u64,
    output: &mut impl Write,
) -> io::Result<()> {
    copy_checked_with(input, id, len, output, &mut [0; 16 << 10])
}

fn copy_checked_with(
    input: &mut impl Read,
    id: ObjectId,
    mut len: u64,
    output: &mut impl Write,
    buf: &mut [u8],
) -> io::Result<()> {
    let mut h = blob_hasher(len);
    while len > 0 {
        let n = len.min(buf.len() as u64) as usize;
        input.read_exact(&mut buf[..n])?;
        h.update(&buf[..n]);
        output.write_all(&buf[..n])?;
        len -= n as u64;
    }
    if h.finalize().as_bytes() != &id.0 {
        return invalid("Blob pack payload does not match its logical identity");
    }
    Ok(())
}

fn record_end(offset: u64, len: u64, encoding: PackEncoding) -> io::Result<u64> {
    offset
        .checked_add(encoding.header_bytes())
        .and_then(|n| n.checked_add(len))
        .filter(|n| *n <= MAX_BYTES)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Blob pack exceeds data bound"))
}

fn compress_if_smaller(
    compressor: &mut Option<zstd::bulk::Compressor<'_>>,
    payload: &[u8],
) -> io::Result<Option<Vec<u8>>> {
    if compressor.is_none() {
        *compressor = Some(zstd::bulk::Compressor::new(1)?);
    }
    let coded = compressor
        .as_mut()
        .ok_or_else(|| io::Error::other("no compact Blob encoder"))?
        .compress(payload)?;
    Ok(((coded.len() + 32) * 100 <= payload.len() * 95).then_some(coded))
}

fn write_index(
    out: &mut impl Write,
    entries: impl IntoIterator<Item = Entry>,
    next: u64,
    encoding: PackEncoding,
) -> io::Result<()> {
    let mut index_digest = index_hasher(encoding);
    for entry in entries {
        let mut row = [0; ROW as usize];
        row[..32].copy_from_slice(&entry.id.0);
        row[32..].copy_from_slice(&entry.offset.to_le_bytes());
        index_digest.update(&row);
        out.write_all(&row)?;
    }
    out.write_all(index_digest.finalize().as_bytes())?;
    out.write_all(&next.to_le_bytes())
}

fn index_hasher(encoding: PackEncoding) -> blake3::Hasher {
    let mut h = blake3::Hasher::new();
    h.update(match encoding {
        PackEncoding::Raw => b"RAVEL\0BLOB-PACK-INDEX\0v1\0",
        PackEncoding::Compact => b"RAVEL\0BLOB-PACK-INDEX\0v2\0",
    });
    h
}

fn invalid<T>(message: &str) -> io::Result<T> {
    Err(io::Error::new(io::ErrorKind::InvalidData, message))
}

#[cfg(test)]
mod repair_cut_tests {
    use super::*;
    use crate::format::Identity;
    use std::{fs, process::Command};

    #[test]
    fn repair_child() {
        let Some(root) = std::env::var_os("RAVEL_TEST_PACK_RECOVER_ROOT") else {
            return;
        };
        let root = Path::new(&root);
        let repo = Repository::open(root).unwrap();
        let _ = BlobPack::recover_revision(
            &repo,
            &Revision::Current,
            &[root.join("donor.pack")],
            false,
            false,
        );
        panic!("Blob recovery process cut did not run");
    }

    #[test]
    fn packed_blob_cut_keeps_only_verified_progress_then_retries() {
        verify_recovery_cut(PackEncoding::Raw, [b"alpha", b"omega"]);
    }

    #[test]
    fn compact_blob_cut_keeps_only_verified_progress_then_retries() {
        verify_recovery_cut(PackEncoding::Compact, [&[31; 4096], &[13; 8192]]);
    }

    fn verify_recovery_cut(encoding: PackEncoding, blobs: [&[u8]; 2]) {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        let repo = Repository::initialize(root).unwrap();
        let ids = blobs.map(crate::object::blob_id);
        for (name, bytes) in [("a", blobs[0]), ("z", blobs[1])] {
            fs::write(root.join(name), bytes).unwrap();
        }
        repo.stage_files(vec!["a".parse().unwrap(), "z".parse().unwrap()])
            .unwrap();
        let main = "main".parse().unwrap();
        let tip = repo
            .commit_staged(
                &main,
                Identity {
                    name: b"cut".to_vec(),
                    email: b"cut@example.test".to_vec(),
                    seconds: 1,
                    offset_minutes: 0,
                },
                b"pack cut".to_vec(),
            )
            .unwrap();
        let pack = root.join("donor.pack");
        BlobPack::write_encoded(repo.pool(), ids.to_vec(), &pack, encoding).unwrap();
        for id in ids {
            let hex = id.to_string();
            let source = root
                .join(".ravel/pool/objects")
                .join(&hex[..2])
                .join(&hex[2..]);
            fs::rename(source, root.join(format!("{id}.away"))).unwrap();
        }
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "blob_pack::repair_cut_tests::repair_child"])
            .env("RAVEL_TEST_PACK_RECOVER_ROOT", root)
            .env("RAVEL_TEST_PACK_RECOVER_CUT", "1")
            .output()
            .unwrap();
        assert_eq!(child.status.code(), Some(90), "{child:?}");
        let reopened = Repository::open(root).unwrap();
        assert_eq!(reopened.read_branch(&main).unwrap(), Some(tip));
        assert_eq!(
            ids.iter()
                .filter(|&&id| reopened.pool().verify_blob(id).is_ok())
                .count(),
            1
        );
        let retry =
            BlobPack::recover_revision(&reopened, &Revision::Current, &[pack], false, false)
                .unwrap();
        assert_eq!(retry.installed_blobs, 1);
        reopened.verify(true).unwrap();
    }
}

#[cfg(test)]
mod scan_tests {
    use super::*;
    use crate::object::blob_id;
    use std::{fs, hint::black_box, time::Instant};

    fn fixture(path: &Path, count: u32, bytes: usize) {
        let mut rows: Vec<_> = (0..count)
            .map(|n| {
                let mut payload = vec![0x81; bytes];
                payload[..4].copy_from_slice(&n.to_le_bytes());
                (blob_id(&payload), n)
            })
            .collect();
        rows.sort_unstable();
        let mut out = BufWriter::new(File::create(path).unwrap());
        out.write_all(MAGIC).unwrap();
        out.write_all(&count.to_le_bytes()).unwrap();
        let mut index = Vec::new();
        let mut pos = PREFIX;
        let mut data = vec![0x81; bytes];
        for (id, n) in rows {
            index.extend_from_slice(&id.0);
            index.extend_from_slice(&pos.to_le_bytes());
            out.write_all(&id.0).unwrap();
            out.write_all(&(bytes as u64).to_le_bytes()).unwrap();
            data[..4].copy_from_slice(&n.to_le_bytes());
            out.write_all(&data).unwrap();
            pos = record_end(pos, bytes as u64, PackEncoding::Raw).unwrap();
        }
        out.write_all(&index).unwrap();
        let mut digest = index_hasher(PackEncoding::Raw);
        digest.update(&index);
        out.write_all(digest.finalize().as_bytes()).unwrap();
        out.write_all(&pos.to_le_bytes()).unwrap();
        out.flush().unwrap();
        out.get_ref().sync_all().unwrap();
    }

    #[test]
    fn batched_index_and_contiguous_reads_reject_damage_across_batch_boundaries() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("fixture.pack");
        fixture(&path, 519, 97);
        let mut pack = BlobPack::open(&path).unwrap();
        let stock = BlobPack::open_impl::<false>(&path, MAX_ROWS).unwrap();
        assert_eq!(stock.entries, pack.entries);
        pack.copy_blob(pack.entries[287].id, io::sink()).unwrap();
        pack.verify_all().unwrap();
        let good = fs::read(&path).unwrap();
        let index = pack.data_end as usize;
        let footer = index + pack.len() * ROW as usize;

        let mut broken = good.clone();
        let offset = index + 256 * ROW as usize + 32;
        broken[offset..offset + 8].copy_from_slice(&PREFIX.to_le_bytes());
        let mut digest = index_hasher(PackEncoding::Raw);
        digest.update(&broken[index..footer]);
        broken[footer..footer + 32].copy_from_slice(digest.finalize().as_bytes());
        fs::write(&path, broken).unwrap();
        assert!(BlobPack::open(&path).is_err());
        assert!(BlobPack::open_impl::<false>(&path, MAX_ROWS).is_err());

        let mut broken = good;
        broken[(pack.entries[256].offset + ROW) as usize] ^= 1;
        fs::write(&path, broken).unwrap();
        let mut candidate = BlobPack::open(&path).unwrap();
        candidate
            .copy_blob(candidate.entries[255].id, io::sink())
            .unwrap();
        let error = candidate.verify_all().unwrap_err();
        let stock_error = candidate.verify_all_impl::<false>().unwrap_err();
        assert_eq!(error.to_string(), stock_error.to_string());
        assert!(BlobPack::recover_index(&path).is_err());
    }

    #[test]
    #[ignore = "warm physical Blob pack verification and index A/B"]
    fn contiguous_pack_io_comparison() {
        let scratch =
            std::env::var_os("RAVEL_PACK_BENCH_DIR").expect("explicit benchmark directory");
        let t = tempfile::tempdir_in(scratch).unwrap();
        for (count, bytes) in [(65_536, 256), (512, 32_768)] {
            let path = t.path().join(format!("{count}.pack"));
            fixture(&path, count, bytes);
            let entries = BlobPack::open(&path).unwrap().entries;
            let index = |batched| {
                let start = Instant::now();
                let result = black_box(if batched {
                    BlobPack::open(&path)
                } else {
                    BlobPack::open_impl::<false>(&path, MAX_ROWS)
                })
                .unwrap();
                let us = start.elapsed().as_micros();
                assert_eq!(result.entries, entries);
                us
            };
            let scan = |contiguous| {
                let mut pack = BlobPack::open(&path).unwrap();
                let start = Instant::now();
                black_box(if contiguous {
                    pack.verify_all()
                } else {
                    pack.verify_all_impl::<false>()
                })
                .unwrap();
                start.elapsed().as_micros()
            };
            for n in 0..8 {
                let (a, b, c, d) = if n % 2 == 0 {
                    (index(false), index(true), scan(false), scan(true))
                } else {
                    let b = index(true);
                    let a = index(false);
                    let d = scan(true);
                    let c = scan(false);
                    (a, b, c, d)
                };
                println!("{count},{bytes},{n},{a},{b},{c},{d}");
            }
        }
    }
}

#[cfg(test)]
mod raw_buffer_holdout {
    use super::*;
    use std::time::Instant;

    #[test]
    #[ignore = "physical v1 pack payload buffer A/B"]
    fn raw_payload_buffer_comparison() {
        let parent = std::env::var_os("RAVEL_RAW_PACK_BENCH_DIR").expect("physical benchmark root");
        let root = tempfile::tempdir_in(parent).unwrap();
        let dir = root.path().join("loose");
        std::fs::create_dir(&dir).unwrap();
        let pool = LoosePool::open(&dir).unwrap();
        println!("fixture,records,payload_bytes,min_len,buffer_kib,round,stock_us,reused_us");
        for (name, records, common, large) in [
            ("tiny", 4096, 256, 256),
            ("medium", 256, 32768, 32768),
            ("large", 12, 8 << 20, 8 << 20),
            ("mixed", 256, 1024, 2 << 20),
        ] {
            let mut ids = Vec::with_capacity(records);
            let mut state = 23953u64;
            let mut total = 0;
            for n in 0..records {
                let size = if n % 16 == 0 { large } else { common };
                let mut bytes = vec![0u8; size + n % 17];
                for word in bytes.chunks_mut(8) {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    word.copy_from_slice(&state.to_le_bytes()[..word.len()]);
                }
                ids.push(pool.put_blob(bytes.as_slice(), bytes.len() as u64).unwrap());
                total += bytes.len();
            }
            let file = root.path().join(format!("{name}.pack"));
            BlobPack::write(&pool, ids, &file).unwrap();
            let mut reader = BlobPack::open(&file).unwrap();
            let order: Vec<_> = (0..records).map(|n| n * 83 % records).collect();
            for kib in [0, 16, 64, 256, 1024] {
                let mut scratch = vec![0u8; kib << 10];
                let mut measure = |candidate| {
                    let started = Instant::now();
                    // Match all pack open/entry bounds and hash checks; choose
                    // only the payload buffer in this control.
                    for &index in &order {
                        let frame = reader.open_entry(index).unwrap();
                        let (id, len) = (frame.id, frame.decoded);
                        if candidate && kib == 0 {
                            copy_checked_reusing(
                                &mut reader.file,
                                id,
                                len,
                                &mut io::sink(),
                                &mut scratch,
                            )
                            .unwrap();
                        } else if candidate {
                            copy_checked_with(
                                &mut reader.file,
                                id,
                                len,
                                &mut io::sink(),
                                &mut scratch,
                            )
                            .unwrap();
                        } else {
                            copy_checked(&mut reader.file, id, len, &mut io::sink()).unwrap();
                        }
                    }
                    started.elapsed().as_micros()
                };
                measure(false);
                measure(true);
                for round in 0..8 {
                    let (old, new) = if round % 2 == 0 {
                        (measure(false), measure(true))
                    } else {
                        let new = measure(true);
                        (measure(false), new)
                    };
                    println!("{name},{records},{total},{common},{kib},{round},{old},{new}");
                }
            }
        }
    }
}
