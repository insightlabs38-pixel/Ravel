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
pub(crate) const MAX_METADATA_GROUPS: usize = 16;
const MAX_GROUP_ROWS: usize = MAX_METADATA_GROUPS * MAX_ROWS;
const LEGACY_NAME: &str = "metadata-v1.pack";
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

/// A legacy group or one catalog of disjoint sorted groups, opened together.
pub(super) struct MetadataPacks {
    packs: Vec<MetadataPack>,
}

impl MetadataPacks {
    fn single(pack: MetadataPack) -> Self {
        Self { packs: vec![pack] }
    }

    fn disjoint(packs: Vec<MetadataPack>) -> io::Result<Self> {
        let mut previous = None;
        for part in &packs {
            let first = part
                .entries
                .first()
                .ok_or_else(|| io::Error::other("empty metadata group"))?
                .id;
            if previous.is_some_and(|last| last >= first) {
                return invalid("metadata groups overlap or are not in canonical order");
            }
            previous = part.entries.last().map(|last| last.id);
        }
        Ok(Self { packs })
    }

    fn find(&self, id: ObjectId) -> Option<&MetadataPack> {
        let i = self
            .packs
            .partition_point(|pack| pack.entries.last().is_some_and(|last| last.id < id));
        self.packs.get(i)
    }

    pub(super) fn declared_name(&self, name: &std::ffi::OsStr) -> bool {
        if self.packs.len() == 1 {
            name == LEGACY_NAME
        } else {
            (0..self.packs.len()).any(|i| name == numbered_name(i).as_str())
        }
    }

    pub(super) fn kind(&self, id: ObjectId) -> Option<Kind> {
        self.find(id).and_then(|pack| pack.kind(id))
    }

    fn required(&self, id: ObjectId) -> io::Result<&MetadataPack> {
        self.find(id)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "metadata absent from groups"))
    }

    pub(super) fn get(
        &self,
        id: ObjectId,
        kind: Kind,
        decoder: Option<&mut MetadataWalkDecoder>,
    ) -> io::Result<MetadataObject> {
        self.required(id)?.get(id, kind, decoder)
    }

    pub(super) fn get_sized(
        &self,
        id: ObjectId,
        kind: Kind,
        decoder: Option<&mut MetadataWalkDecoder>,
    ) -> io::Result<(MetadataObject, u64)> {
        self.required(id)?.get_sized(id, kind, decoder)
    }

    fn exact_wire(&self, id: ObjectId, kind: Kind) -> io::Result<Vec<u8>> {
        self.required(id)?.exact_wire(id, kind)
    }

    fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.packs.iter().flat_map(|pack| &pack.entries)
    }

    pub(super) fn observe(&self) -> io::Result<super::GroupedMetadataObservation> {
        let mut report = super::GroupedMetadataObservation {
            records: 0,
            file_bytes: 0,
            allocated_bytes: cfg!(unix).then_some(0),
        };
        for group in &self.packs {
            let part = group.observe()?;
            report.records += part.records;
            report.file_bytes += part.file_bytes;
            report.allocated_bytes = report
                .allocated_bytes
                .zip(part.allocated_bytes)
                .and_then(|(previous, bytes)| previous.checked_add(bytes));
        }
        Ok(report)
    }
}

pub(crate) fn numbered_name(index: usize) -> String {
    format!("metadata-v1-{index:02}.pack")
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

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum MetadataGroupLayout {
    Single(GroupedMetadataStorage),
    Multiple(Vec<GroupedMetadataStorage>),
}

impl MetadataGroupLayout {
    pub(crate) fn summary(&self) -> GroupedMetadataStorage {
        match self {
            Self::Single(single) => *single,
            Self::Multiple(groups) => GroupedMetadataStorage {
                records: groups.iter().map(|group| group.records).sum(),
                bytes: groups.iter().map(|group| group.bytes).sum(),
            },
        }
    }

    pub(crate) fn group_count(&self) -> usize {
        match self {
            Self::Single(_) => 1,
            Self::Multiple(groups) => groups.len(),
        }
    }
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
                    .entries()
                    .filter(|entry| retained_only(entry.id))
                    .count();
                Ok((physical, retained))
            })
            .transpose()
    }

    /// Write a private clone's fresh layout. Offline shared-pool checkpoint
    /// v1 separately keeps its legacy singleton representation.
    pub(crate) fn group_fresh_clone_metadata(
        &self,
        source: &LoosePool,
        paths: &BTreeMap<ObjectId, Kind>,
        multiple: bool,
        charge: impl FnMut(u64) -> io::Result<()>,
    ) -> io::Result<Option<MetadataGroupLayout>> {
        let count = paths.values().filter(|&&kind| kind != Kind::Blob).count();
        let max = if multiple { MAX_GROUP_ROWS } else { MAX_ROWS };
        if !(512..=max).contains(&count) {
            return Ok(None);
        }
        self.write_metadata_layout(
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

    fn write_metadata_layout(
        &self,
        count: usize,
        objects: impl IntoIterator<Item = (ObjectId, Kind)>,
        mut wire_record: impl FnMut(ObjectId, Kind) -> io::Result<Vec<u8>>,
        mut charge: impl FnMut(u64) -> io::Result<()>,
    ) -> io::Result<MetadataGroupLayout> {
        if !(512..=MAX_GROUP_ROWS).contains(&count) || self.metadata_pack.get().is_some() {
            return invalid("fresh metadata layout count or state differs");
        }
        if count <= MAX_ROWS {
            return self
                .write_sorted_metadata_group(count, objects, wire_record, charge)
                .map(MetadataGroupLayout::Single);
        }

        let group_count = count.div_ceil(MAX_ROWS);
        let mut layout = Vec::with_capacity(group_count);
        let mut packs = Vec::with_capacity(group_count);
        let mut inventory = objects.into_iter();
        let mut remaining = count;
        while remaining != 0 {
            let part = remaining.min(MAX_ROWS);
            let (storage, open) = self.write_metadata_group(
                &numbered_name(layout.len()),
                part,
                inventory.by_ref().take(part),
                &mut wire_record,
                &mut charge,
            )?;
            layout.push(storage);
            packs.push(open);
            remaining -= part;
        }
        if inventory.next().is_some() {
            return invalid("metadata layout retains records beyond its inventory");
        }
        check_group_catalog(&layout)?;
        self.metadata_pack
            .set(MetadataPacks::disjoint(packs)?)
            .map_err(|_| io::Error::other("metadata packs already attached"))?;
        Ok(MetadataGroupLayout::Multiple(layout))
    }

    fn write_sorted_metadata_group(
        &self,
        count: usize,
        objects: impl IntoIterator<Item = (ObjectId, Kind)>,
        wire_record: impl FnMut(ObjectId, Kind) -> io::Result<Vec<u8>>,
        charge: impl FnMut(u64) -> io::Result<()>,
    ) -> io::Result<GroupedMetadataStorage> {
        if self.metadata_pack.get().is_some() {
            return invalid("fresh clone already has a metadata pack");
        }
        let (storage, pack) =
            self.write_metadata_group(LEGACY_NAME, count, objects, wire_record, charge)?;
        self.metadata_pack
            .set(MetadataPacks::single(pack))
            .map_err(|_| io::Error::other("metadata pack already attached"))?;
        Ok(storage)
    }

    fn write_metadata_group(
        &self,
        name: &str,
        count: usize,
        objects: impl IntoIterator<Item = (ObjectId, Kind)>,
        mut wire_record: impl FnMut(ObjectId, Kind) -> io::Result<Vec<u8>>,
        mut charge: impl FnMut(u64) -> io::Result<()>,
    ) -> io::Result<(GroupedMetadataStorage, MetadataPack)> {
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
        let final_path = self.objects.join(name);
        let size = offset + entries.len() as u64 * ROW;
        tmp.persist_noclobber(&final_path).map_err(|e| e.error)?;
        sync_dir(&self.objects)?;
        let storage = GroupedMetadataStorage {
            records: count,
            bytes: size,
        };
        let pack = MetadataPack::open(&final_path, storage)?;
        Ok((storage, pack))
    }

    pub(crate) fn attach_declared_metadata_group(
        &self,
        storage: GroupedMetadataStorage,
    ) -> io::Result<()> {
        let pack = MetadataPack::open(&self.objects.join(LEGACY_NAME), storage)?;
        self.metadata_pack
            .set(MetadataPacks::single(pack))
            .map_err(|_| io::Error::other("metadata pack already attached"))
    }

    pub(crate) fn attach_declared_metadata_groups(
        &self,
        storage: &[GroupedMetadataStorage],
    ) -> io::Result<()> {
        check_group_catalog(storage)?;
        let packs = storage
            .iter()
            .enumerate()
            .map(|(i, &entry)| MetadataPack::open(&self.objects.join(numbered_name(i)), entry))
            .collect::<io::Result<Vec<_>>>()?;
        self.metadata_pack
            .set(MetadataPacks::disjoint(packs)?)
            .map_err(|_| io::Error::other("metadata pack already attached"))
    }
}

pub(crate) fn check_group_catalog(storage: &[GroupedMetadataStorage]) -> io::Result<()> {
    if !(2..=MAX_METADATA_GROUPS).contains(&storage.len()) {
        return invalid("metadata group catalog has an invalid group count");
    }
    let mut records = 0usize;
    let mut bytes = 0u64;
    for entry in storage {
        if !(1..=MAX_ROWS).contains(&entry.records) {
            return invalid("metadata group catalog has an invalid record count");
        }
        records += entry.records;
        bytes = bytes
            .checked_add(entry.bytes)
            .ok_or_else(|| io::Error::other("metadata group byte total overflow"))?;
    }
    if bytes
        > crate::bundle::MAX_BYTES
            + records as u64 * (HEADER as u64 + ROW)
            + storage.len() as u64 * PACK_HEADER
    {
        return invalid("metadata group catalog exceeds its data budget");
    }
    Ok(())
}

/// Direct metadata staging is bounded independently of the number of groups.
/// Large sorted inventories are divided into the existing pack record format.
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
        if self.records.len() == MAX_GROUP_ROWS {
            return Ok(None);
        }
        let (codec, stored) = metadata_payload_encoding(&payload)?;
        let wire = HEADER as u64 + stored.len() as u64;
        let after = self.next.checked_add(wire).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "metadata spool length overflow")
        })?;
        if after > crate::bundle::MAX_BYTES + (self.records.len() + 1) as u64 * HEADER as u64 {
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

    pub(crate) fn install(mut self, pool: &LoosePool) -> io::Result<Option<MetadataGroupLayout>> {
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
        pool.write_metadata_layout(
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
    fn direct_metadata_group_splits_at_65536_and_reopens_both_ranges() {
        fn tree(i: usize) -> MetadataObject {
            MetadataObject::Tree(vec![crate::format::TreeEntry {
                name: format!("tree-{i}").into_bytes(),
                mode: crate::format::Mode::File,
                child: crate::object::blob_id(b"shared body"),
            }])
        }
        let dir = tempfile::tempdir().unwrap();
        let mut first = None;
        let mut extra_id = None;
        let mut loose_id = None;
        let mut catalog = Vec::new();
        let mut tip = None;
        let mut all_trees = Vec::with_capacity(MAX_ROWS + 1);
        let extra = tree(MAX_ROWS);
        let loose = tree(MAX_ROWS + 1);
        let repo = crate::repository::Repository::initialize_git_import(dir.path(), |repo| {
            let pool = repo.pool();
            let mut spool = MetadataIngest::new(pool)?;
            first = spool.store(&tree(0))?;
            all_trees.push(first.unwrap());
            for i in 1..MAX_ROWS {
                all_trees.push(spool.store(&tree(i))?.unwrap());
            }
            assert_eq!(spool.store(&tree(0))?, first);
            extra_id = spool.store(&extra)?;
            all_trees.push(extra_id.unwrap());
            loose_id = Some(pool.put_metadata(&loose)?);
            let layout = spool.install(pool)?.unwrap();
            assert_eq!(layout.summary().records, MAX_ROWS + 1);
            assert_eq!(layout.group_count(), 2);
            assert_eq!(
                crate::bundle::fence_reader_with_layout(repo, Some(&layout))?,
                crate::repository::GROUPED_METADATA_CATALOG_SCHEMA,
            );
            let MetadataGroupLayout::Multiple(groups) = layout else {
                panic!("expected two numbered ranges")
            };
            catalog = groups;
            assert!(crate::repository::Repository::open(dir.path()).is_err());
            let blob = pool.put_blob(&b"shared body"[..], 11)?;
            let packs = &pool.metadata_pack.get().unwrap().packs;
            let left = packs[0].entries.first().unwrap().id;
            let right = packs[1].entries.first().unwrap().id;
            let root = pool.put_metadata(&MetadataObject::Tree(vec![
                crate::format::TreeEntry {
                    name: b"left".to_vec(),
                    mode: crate::format::Mode::Directory,
                    child: left,
                },
                crate::format::TreeEntry {
                    name: b"right".to_vec(),
                    mode: crate::format::Mode::Directory,
                    child: right,
                },
            ]))?;
            let identity = crate::format::Identity {
                name: b"Group fixture".to_vec(),
                email: b"group@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            };
            let commit = pool.put_metadata(&MetadataObject::Commit(crate::format::Commit {
                root,
                parents: Vec::new(),
                author: identity.clone(),
                committer: identity,
                message: b"verify both group ranges".to_vec(),
                git_witness: None,
            }))?;
            let expected = BTreeMap::from([
                (left, Kind::Tree),
                (right, Kind::Tree),
                (root, Kind::Tree),
                (blob, Kind::Blob),
                (commit, Kind::Commit),
            ]);
            assert_eq!(
                repo.publish_exact_initial_inventory(&"main".parse().unwrap(), commit, &expected)?,
                crate::refs::RefUpdate::Applied,
            );
            tip = Some(commit);
            Ok(())
        })
        .unwrap();
        let pool = repo.pool();
        let first = first.unwrap();
        let extra_id = extra_id.unwrap();
        let loose_id = loose_id.unwrap();
        assert!(!pool.objects.join(LEGACY_NAME).exists());
        assert!(pool.objects.join(numbered_name(0)).exists());
        assert!(pool.objects.join(numbered_name(1)).exists());
        let read = |pool: &LoosePool| {
            for (id, expected) in [
                (first, tree(0)),
                (extra_id, extra.clone()),
                (loose_id, loose.clone()),
            ] {
                assert_eq!(
                    pool.get_metadata(id, Kind::Tree)
                        .unwrap()
                        .canonical()
                        .unwrap(),
                    expected.canonical().unwrap(),
                );
            }
            let observed = pool.observe_bound_storage().unwrap();
            assert_eq!(observed.grouped_metadata.unwrap().records, MAX_ROWS + 1);
            assert_eq!(observed.loose.ordinary_files, 4);
            assert_eq!(observed.loose.other_entries, 0);
        };
        read(pool);
        let reopened = crate::repository::Repository::open(dir.path()).unwrap();
        read(reopened.pool());
        assert_eq!(reopened.read_branch(&"main".parse().unwrap()).unwrap(), tip);
        reopened.verify(true).unwrap();
        for part in [vec![catalog[0]], vec![catalog[1], catalog[0]]] {
            let invalid = LoosePool::open_existing(pool.root()).unwrap();
            assert!(invalid.attach_declared_metadata_groups(&part).is_err());
        }
        // A fresh packed filesystem clone must also keep the large layout.
        let wide_root = reopened
            .pool()
            .put_metadata(&MetadataObject::Tree(
                all_trees
                    .iter()
                    .enumerate()
                    .map(|(i, &child)| crate::format::TreeEntry {
                        name: format!("tree-{i:06}").into_bytes(),
                        mode: crate::format::Mode::Directory,
                        child,
                    })
                    .collect(),
            ))
            .unwrap();
        let current = reopened
            .inspect_revision(&crate::selector::Revision::Commit(tip.unwrap()))
            .unwrap();
        let mut wide_commit = current.commit;
        wide_commit.root = wide_root;
        let wide = reopened
            .pool()
            .put_metadata(&MetadataObject::Commit(wide_commit))
            .unwrap();
        let clone_path = tempfile::tempdir().unwrap();
        let cloned = crate::repository::Repository::initialize_bundle_restore(
            clone_path.path(),
            None,
            |target| {
                let receipt =
                    crate::bundle::copy_and_publish_private_packed_clone(&reopened, target, wide)?;
                assert_eq!(receipt.metadata_groups, Some(2));
                assert_eq!(receipt.metadata_pack.unwrap().records, MAX_ROWS + 3);
                assert_eq!(
                    receipt.minimum_repository_schema,
                    crate::repository::GROUPED_METADATA_CATALOG_SCHEMA
                );
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(
            cloned.read_branch(&"main".parse().unwrap()).unwrap(),
            Some(wide)
        );
        crate::repository::Repository::open(clone_path.path())
            .unwrap()
            .verify(true)
            .unwrap();

        let database = crate::repository::database(&dir.path().join(".ravel"), false).unwrap();
        database
            .execute("DELETE FROM packed_metadata_groups WHERE ordinal=0", [])
            .unwrap();
        assert!(crate::repository::Repository::open(dir.path()).is_err());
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
