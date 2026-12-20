//! A single immutable metadata group for an explicitly declared fresh receiver.
use super::*;
use crate::io::{open_regular_nofollow, read_bounded};
#[cfg(unix)]
use std::os::unix::fs::FileExt;
use std::{
    collections::BTreeMap,
    io::{BufReader, BufWriter, Cursor, SeekFrom},
};

const MAGIC: &[u8; 8] = b"RVMETA1\0";
const PACK_HEADER: u64 = 24;
const ROW: u64 = 48;
const MAX_ROWS: usize = 65_536;
// Bundle admission charges decoded content, not its native wire envelopes.
// Preserve every previously eligible payload; add only bounded framing bytes.
fn within_data_budget(count: usize, data: u64) -> bool {
    (1..=MAX_ROWS).contains(&count)
        && data <= crate::bundle::MAX_BYTES + count as u64 * HEADER as u64
}

struct Entry {
    id: ObjectId,
    offset: u64,
    wire: u32,
    kind: Kind,
}

impl Entry {
    fn encode(&self) -> [u8; ROW as usize] {
        let mut row = [0; ROW as usize];
        row[..32].copy_from_slice(&self.id.0);
        row[32..40].copy_from_slice(&self.offset.to_le_bytes());
        row[40..44].copy_from_slice(&self.wire.to_le_bytes());
        row[44] = self.kind as u8;
        row
    }
}

pub(super) struct MetadataPack {
    #[cfg(unix)]
    file: File,
    #[cfg(not(unix))]
    file: std::sync::Mutex<File>,
    entries: Vec<Entry>,
    declared_bytes: u64,
}

impl MetadataPack {
    pub(super) fn open(path: &Path, expected: GroupedMetadataStorage) -> io::Result<Self> {
        let mut file = open_regular_nofollow(path)?;
        let mut prefix = [0; PACK_HEADER as usize];
        file.read_exact(&mut prefix)?;
        if &prefix[..8] != MAGIC || prefix[12..16] != [0; 4] {
            return invalid("unrecognized metadata layout");
        }
        let count = u32::from_le_bytes(prefix[8..12].try_into().unwrap()) as usize;
        let data = u64::from_le_bytes(prefix[16..24].try_into().unwrap());
        if count != expected.records || !within_data_budget(count, data) {
            return invalid("metadata layout exceeds bounds");
        }
        let start = PACK_HEADER + data;
        if file.metadata()?.len() != expected.bytes || expected.bytes != start + count as u64 * ROW
        {
            return invalid("metadata layout file length differs");
        }
        file.seek(SeekFrom::Start(start))?;
        let mut index = std::io::BufReader::new(&mut file);
        let mut entries = Vec::<Entry>::with_capacity(count);
        let mut offset = PACK_HEADER;
        for _ in 0..count {
            let mut row = [0; ROW as usize];
            index.read_exact(&mut row)?;
            let id = ObjectId(row[..32].try_into().unwrap());
            let observed = u64::from_le_bytes(row[32..40].try_into().unwrap());
            let wire = u32::from_le_bytes(row[40..44].try_into().unwrap());
            let kind = Kind::try_from(row[44]).map_err(format_error)?;
            if kind == Kind::Blob
                || row[45..] != [0; 3]
                || entries.last().is_some_and(|prior| prior.id >= id)
                || observed != offset
                || !(HEADER as u64..=MAX_METADATA + HEADER as u64).contains(&u64::from(wire))
                || offset + u64::from(wire) > start
            {
                return invalid("metadata layout row is inconsistent");
            }
            entries.push(Entry {
                id,
                offset,
                wire,
                kind,
            });
            offset += u64::from(wire);
        }
        if offset != start {
            return invalid("metadata layout does not fill its data extent");
        }
        Ok(Self {
            #[cfg(unix)]
            file,
            #[cfg(not(unix))]
            file: std::sync::Mutex::new(file),
            entries,
            declared_bytes: expected.bytes,
        })
    }

    pub(super) fn observe(&self) -> io::Result<super::GroupedMetadataObservation> {
        #[cfg(unix)]
        let meta = self.file.metadata()?;
        #[cfg(not(unix))]
        let meta = self
            .file
            .lock()
            .map_err(|_| io::Error::other("metadata file lock poisoned"))?
            .metadata()?;
        if meta.len() != self.declared_bytes {
            return invalid("grouped metadata changed its declared length");
        }
        #[cfg(unix)]
        let allocated_bytes = {
            use std::os::unix::fs::MetadataExt;
            meta.blocks().checked_mul(512)
        };
        #[cfg(not(unix))]
        let allocated_bytes = None;
        Ok(super::GroupedMetadataObservation {
            records: self.entries.len(),
            file_bytes: meta.len(),
            allocated_bytes,
        })
    }

    fn entry(&self, id: ObjectId) -> Option<&Entry> {
        self.entries
            .binary_search_by_key(&id, |entry| entry.id)
            .ok()
            .map(|pos| &self.entries[pos])
    }

    pub(super) fn kind(&self, id: ObjectId) -> Option<Kind> {
        self.entry(id).map(|entry| entry.kind)
    }

    pub(super) fn get(
        &self,
        id: ObjectId,
        kind: Kind,
        decoder: Option<&mut MetadataWalkDecoder>,
    ) -> io::Result<MetadataObject> {
        self.get_sized(id, kind, decoder).map(|(object, _)| object)
    }

    pub(super) fn get_sized(
        &self,
        id: ObjectId,
        kind: Kind,
        decoder: Option<&mut MetadataWalkDecoder>,
    ) -> io::Result<(MetadataObject, u64)> {
        let entry = self
            .entry(id)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "metadata absent from pack"))?;
        if entry.kind != kind {
            return invalid("metadata pack record has the wrong type");
        }
        let mut reader = Range {
            pack: self,
            at: entry.offset,
            left: u64::from(entry.wire),
        };
        read_metadata_range(&mut reader, u64::from(entry.wire), id, kind, decoder)
    }

    fn exact_wire(&self, id: ObjectId, kind: Kind) -> io::Result<Vec<u8>> {
        let entry = self
            .entry(id)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "metadata absent from pack"))?;
        if entry.kind != kind {
            return invalid("metadata pack record has the wrong type");
        }
        let mut raw = vec![0; entry.wire as usize];
        Range {
            pack: self,
            at: entry.offset,
            left: u64::from(entry.wire),
        }
        .read_exact(&mut raw)?;
        Ok(raw)
    }

    #[cfg(unix)]
    fn at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        self.file.read_at(buf, offset)
    }

    #[cfg(not(unix))]
    fn at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        let mut file = self
            .file
            .lock()
            .map_err(|_| io::Error::other("metadata file lock poisoned"))?;
        file.seek(SeekFrom::Start(offset))?;
        file.read(buf)
    }
}

struct Range<'a> {
    pack: &'a MetadataPack,
    at: u64,
    left: u64,
}

impl Read for Range<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let request = self.left.min(out.len() as u64) as usize;
        if request == 0 {
            return Ok(0);
        }
        let n = self.pack.at(&mut out[..request], self.at)?;
        self.at += n as u64;
        self.left -= n as u64;
        Ok(n)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize)]
pub struct GroupedMetadataStorage {
    pub records: usize,
    pub bytes: u64,
}

impl LoosePool {
    pub(crate) fn observe_grouped_metadata(
        &self,
        mut retained_only: impl FnMut(ObjectId) -> bool,
    ) -> io::Result<Option<(super::GroupedMetadataObservation, usize)>> {
        self.metadata_pack
            .get()
            .map(|pack| {
                let physical = pack.observe()?;
                let retained = pack
                    .entries
                    .iter()
                    .filter(|entry| retained_only(entry.id))
                    .count();
                Ok((physical, retained))
            })
            .transpose()
    }

    pub(crate) fn group_fresh_clone_metadata(
        &self,
        source: &LoosePool,
        paths: &BTreeMap<ObjectId, Kind>,
        charge: impl FnMut(u64) -> io::Result<()>,
    ) -> io::Result<Option<GroupedMetadataStorage>> {
        let count = paths.values().filter(|&&kind| kind != Kind::Blob).count();
        if !(512..=MAX_ROWS).contains(&count) {
            return Ok(None);
        }
        self.write_sorted_metadata_group(
            count,
            paths
                .iter()
                .filter_map(|(&id, &kind)| (kind != Kind::Blob).then_some((id, kind))),
            |id, kind| {
                let wire = match source.metadata_pack.get().filter(|p| p.kind(id).is_some()) {
                    Some(pack) => pack.exact_wire(id, kind)?,
                    None => {
                        let input = source.open_object(id)?;
                        let len = input.metadata()?.len();
                        if !(HEADER as u64..=MAX_METADATA + HEADER as u64).contains(&len) {
                            return invalid("metadata record exceeds pack bounds");
                        }
                        let raw = read_bounded(input, len)?;
                        if raw.len() as u64 != len {
                            return invalid("metadata record changed length");
                        }
                        raw
                    }
                };
                Ok(wire)
            },
            charge,
        )
        .map(Some)
    }

    fn write_sorted_metadata_group(
        &self,
        count: usize,
        objects: impl IntoIterator<Item = (ObjectId, Kind)>,
        mut wire_record: impl FnMut(ObjectId, Kind) -> io::Result<Vec<u8>>,
        mut charge: impl FnMut(u64) -> io::Result<()>,
    ) -> io::Result<GroupedMetadataStorage> {
        if self.metadata_pack.get().is_some() {
            return invalid("fresh clone already has a metadata pack");
        }
        let mut tmp = NamedTempFile::new_in(&self.objects)?;
        let mut entries = Vec::with_capacity(count);
        let mut offset = PACK_HEADER;
        let mut decoder = MetadataWalkDecoder::default();
        {
            let mut dst = BufWriter::new(tmp.as_file_mut());
            dst.write_all(&[0; PACK_HEADER as usize])?;
            for (id, kind) in objects {
                let wire = wire_record(id, kind)?;
                let len = wire.len() as u64;
                if !within_data_budget(count, offset - PACK_HEADER + len) {
                    return invalid("metadata pack exceeds its data budget");
                }
                read_metadata_range(&mut Cursor::new(&wire), len, id, kind, Some(&mut decoder))?;
                // Exact source wire has passed the same header and canonical
                // identity checks. Charge decoded transfer bytes as loose does.
                charge(u64::from_le_bytes(wire[8..16].try_into().unwrap()))?;
                entries.push(Entry {
                    id,
                    offset,
                    wire: len as u32,
                    kind,
                });
                dst.write_all(&wire)?;
                offset += len;
            }
            if entries.len() != count {
                return invalid("metadata group record count differs from its inventory");
            }
            for entry in &entries {
                dst.write_all(&entry.encode())?;
            }
            dst.flush()?;
        }
        tmp.as_file_mut().rewind()?;
        tmp.write_all(MAGIC)?;
        tmp.write_all(&(entries.len() as u32).to_le_bytes())?;
        tmp.write_all(&[0; 4])?;
        tmp.write_all(&(offset - PACK_HEADER).to_le_bytes())?;
        tmp.as_file_mut().sync_all()?;
        let final_path = self.objects.join("metadata-v1.pack");
        let size = offset + entries.len() as u64 * ROW;
        tmp.persist_noclobber(&final_path).map_err(|e| e.error)?;
        sync_dir(&self.objects)?;
        let storage = GroupedMetadataStorage {
            records: count,
            bytes: size,
        };
        self.attach_declared_metadata_group(storage)?;
        Ok(storage)
    }

    pub(crate) fn attach_declared_metadata_group(
        &self,
        storage: GroupedMetadataStorage,
    ) -> io::Result<()> {
        let pack = MetadataPack::open(&self.objects.join("metadata-v1.pack"), storage)?;
        self.metadata_pack
            .set(pack)
            .map_err(|_| io::Error::other("metadata pack already attached"))
    }
}

/// One bounded direct-ingest group. Overflow records can remain loose;
/// the existing one-group reader and all native object IDs stay unchanged.
pub(crate) struct MetadataIngest {
    spool: NamedTempFile,
    output: BufWriter<File>,
    records: BTreeMap<ObjectId, Entry>,
    next: u64,
}

impl MetadataIngest {
    pub(crate) fn new(pool: &LoosePool) -> io::Result<Self> {
        let spool = NamedTempFile::new_in(&pool.objects)?;
        Ok(Self {
            output: BufWriter::new(spool.reopen()?),
            spool,
            records: BTreeMap::new(),
            next: 0,
        })
    }

    pub(crate) fn store(&mut self, object: &MetadataObject) -> io::Result<Option<ObjectId>> {
        let kind = object.kind();
        // Annotated refs may inspect tags during translation, so leave tags
        // immediately readable through the ordinary pool.
        if !matches!(kind, Kind::Tree | Kind::Commit) {
            return Ok(None);
        }
        let payload = object.canonical().map_err(format_error)?;
        let id = payload_id(kind, &payload);
        if self.records.contains_key(&id) {
            return Ok(Some(id));
        }
        if self.records.len() == MAX_ROWS {
            return Ok(None);
        }
        let (codec, stored) = metadata_payload_encoding(&payload)?;
        let wire = HEADER as u64 + stored.len() as u64;
        let after = self.next.checked_add(wire).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "metadata spool length overflow")
        })?;
        if !within_data_budget(self.records.len() + 1, after) {
            return Ok(None);
        }
        self.output.write_all(&header(
            kind as u8,
            codec,
            payload.len() as u64,
            stored.len() as u64,
        ))?;
        self.output.write_all(&stored)?;
        self.records.insert(
            id,
            Entry {
                id,
                offset: self.next,
                wire: wire as u32,
                kind,
            },
        );
        self.next = after;
        Ok(Some(id))
    }

    pub(crate) fn install(
        mut self,
        pool: &LoosePool,
    ) -> io::Result<Option<GroupedMetadataStorage>> {
        self.output.flush()?;
        if self.output.get_ref().metadata()?.len() != self.next {
            return invalid("metadata spool length disagrees with written records");
        }
        drop(self.output);
        let mut input = BufReader::new(self.spool.reopen()?);
        let mut read_wire = |id, kind| {
            let record = self
                .records
                .get(&id)
                .filter(|entry| entry.kind == kind)
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        "metadata missing from import spool",
                    )
                })?;
            input.seek(SeekFrom::Start(record.offset))?;
            let mut wire = vec![0; record.wire as usize];
            input.read_exact(&mut wire)?;
            Ok::<_, io::Error>(wire)
        };
        if self.records.len() < 512 {
            // The established metadata format is for substantial groups only.
            // Small histories retain ordinary metadata objects.
            pool.populate_provisional(|population| {
                let mut decoder = MetadataWalkDecoder::default();
                for (&id, entry) in &self.records {
                    let wire = read_wire(id, entry.kind)?;
                    let (metadata, _) = read_metadata_range(
                        &mut Cursor::new(&wire),
                        wire.len() as u64,
                        id,
                        entry.kind,
                        Some(&mut decoder),
                    )?;
                    population.put_metadata(&metadata, id)?;
                }
                Ok(())
            })?;
            return Ok(None);
        }
        pool.write_sorted_metadata_group(
            self.records.len(),
            self.records.iter().map(|(&id, entry)| (id, entry.kind)),
            read_wire,
            |_| Ok(()),
        )
        .map(Some)
    }
}

#[cfg(test)]
mod budget_tests {
    use super::*;

    #[test]
    fn a_corrupt_metadata_spool_refuses_group_installation() {
        let dir = tempfile::tempdir().unwrap();
        let pool = LoosePool::open(dir.path()).unwrap();
        let mut spool = MetadataIngest::new(&pool).unwrap();
        for i in 0..512 {
            let tree = MetadataObject::Tree(vec![crate::format::TreeEntry {
                name: format!("leaf-{i}").into_bytes(),
                mode: crate::format::Mode::File,
                child: crate::object::blob_id(b"fixed content"),
            }]);
            assert!(spool.store(&tree).unwrap().is_some());
        }
        spool.output.flush().unwrap();
        let mut file = spool.spool.reopen().unwrap();
        file.write_all(b"invalid wire").unwrap();
        assert!(spool.install(&pool).is_err());
        assert!(!pool.objects.join("metadata-v1.pack").exists());
    }

    #[test]
    fn direct_metadata_group_overflow_can_stay_readable_as_loose() {
        fn tree(i: usize) -> MetadataObject {
            MetadataObject::Tree(vec![crate::format::TreeEntry {
                name: format!("tree-{i}").into_bytes(),
                mode: crate::format::Mode::File,
                child: crate::object::blob_id(b"shared body"),
            }])
        }
        let dir = tempfile::tempdir().unwrap();
        let pool = LoosePool::open(dir.path()).unwrap();
        let mut spool = MetadataIngest::new(&pool).unwrap();
        let first = spool.store(&tree(0)).unwrap().unwrap();
        for i in 1..MAX_ROWS {
            assert!(spool.store(&tree(i)).unwrap().is_some());
        }
        assert_eq!(spool.store(&tree(0)).unwrap(), Some(first));
        let extra = tree(MAX_ROWS);
        assert!(spool.store(&extra).unwrap().is_none());
        let extra_id = pool.put_metadata(&extra).unwrap();
        let storage = spool.install(&pool).unwrap().unwrap();
        assert_eq!(storage.records, MAX_ROWS);
        assert_eq!(
            pool.get_metadata(first, Kind::Tree)
                .unwrap()
                .canonical()
                .unwrap(),
            tree(0).canonical().unwrap(),
        );
        assert_eq!(
            pool.get_metadata(extra_id, Kind::Tree)
                .unwrap()
                .canonical()
                .unwrap(),
            extra.canonical().unwrap(),
        );
    }

    #[test]
    fn metadata_pack_accepts_the_exact_native_wire_overhead_at_transfer_limit() {
        assert!(!within_data_budget(MAX_ROWS + 1, 0));
        for count in [512, MAX_ROWS] {
            let expected = crate::bundle::MAX_BYTES + (count * HEADER) as u64;
            assert!(within_data_budget(count, expected));
            assert!(!within_data_budget(count, expected + 1));
        }
    }
}
