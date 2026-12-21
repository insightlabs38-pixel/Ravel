//! Placement strategy over an existing canonical Project archive. Placement
//! hints affect compression only; the finished archive must still pass Ravel's
//! independent native full verifier before exposing or trusting its contents.
use super::writer::Record;
use crate::{
    bundle::{self, MAX_METADATA},
    format::{Kind, MetadataObject, Mode},
    object::ObjectId,
    project_exchange::{ProjectArchiveBudget, admit_objects, invalid, parse_archive_prefix, read},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{self, Read, Seek, SeekFrom},
};
use uuid::Uuid;

const NATIVE_RECORD: u64 = 41;
const NATIVE_FOOTER: u64 = 32;

#[derive(Debug)]
struct PlacementLimit;

impl std::fmt::Display for PlacementLimit {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("Project path-family planning budget exhausted")
    }
}

impl std::error::Error for PlacementLimit {}

pub(super) fn is_placement_exhaustion(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|source| source.is::<PlacementLimit>())
}

pub(super) struct Plan {
    pub(super) records: Vec<Record>,
    pub(super) fixed: Vec<u8>,
    pub(super) payload_bytes: u64,
    pub(super) labelled_objects: usize,
    pub(super) tree_visits: usize,
}

impl Plan {
    pub(super) fn read(
        source: &mut File,
        admission: ProjectArchiveBudget,
        path_work: u64,
    ) -> io::Result<Self> {
        let file_bytes = source.metadata()?.len();
        let object_budget = admission.objects()?;
        if file_bytes > admission.wire_limit(object_budget)? {
            return Err(invalid(
                "source Project archive exceeds planned native wire size",
            ));
        }
        let end = file_bytes
            .checked_sub(NATIVE_FOOTER)
            .ok_or_else(|| invalid("native source has no footer"))?;
        source.rewind()?;
        let (selection, _) = parse_archive_prefix(source, None)?;
        let prefix = source.stream_position()?;
        if prefix > end {
            return Err(invalid("native source prefix exceeds its payload"));
        }
        let fixed_len = usize::try_from(prefix).map_err(io::Error::other)?;
        let mut fixed = vec![0; fixed_len];
        source.rewind()?;
        source.read_exact(&mut fixed)?;
        let groups = selection.roots()?;
        let mut records = Vec::new();
        let byte_budget = admission.payload_bytes.unwrap_or(bundle::MAX_BYTES);
        let mut payload_bytes = 0u64;
        for (owner, _) in groups {
            let header: [u8; 20] = read(source)?;
            let actual =
                Uuid::from_bytes(header[..16].try_into().expect("fixed native owner header"));
            if actual != owner {
                return Err(invalid(
                    "native archive has an unexpected owner or owner order",
                ));
            }
            let count =
                u32::from_le_bytes(header[16..].try_into().expect("fixed native count")) as usize;
            admit_objects(records.len(), count, object_budget)?;
            let first = source.stream_position()?;
            if count == 0 || first > end || count as u64 > (end - first) / NATIVE_RECORD {
                return Err(invalid("native archive owner records exceed its file data"));
            }
            records.try_reserve(count).map_err(io::Error::other)?;
            fixed.extend_from_slice(&header);
            let mut previous = None;
            for _ in 0..count {
                let source_at = source.stream_position()?;
                let id = ObjectId(read(source)?);
                if previous.is_some_and(|p| p >= id) {
                    return Err(invalid(
                        "native archive owner records are not in canonical order",
                    ));
                }
                previous = Some(id);
                let kind = Kind::try_from(read::<1>(source)?[0]).map_err(io::Error::other)?;
                let size = u64::from_le_bytes(read(source)?);
                let next = source_at
                    .checked_add(NATIVE_RECORD)
                    .and_then(|n| n.checked_add(size))
                    .filter(|&n| n <= end)
                    .ok_or_else(|| invalid("native archive record exceeds admitted file data"))?;
                if kind != Kind::Blob && size > MAX_METADATA {
                    return Err(invalid("native archive metadata exceeds its limit"));
                }
                payload_bytes = payload_bytes
                    .checked_add(size)
                    .filter(|&n| n <= byte_budget)
                    .ok_or_else(|| invalid("native Project payload exceeds its byte budget"))?;
                records.push(Record {
                    owner,
                    id,
                    kind,
                    source_at,
                    size,
                    family: Vec::new(),
                });
                source.seek(SeekFrom::Start(next))?;
            }
        }
        if source.stream_position()? != end {
            return Err(invalid("native source has unexpected bytes before footer"));
        }
        fixed.extend_from_slice(&read::<32>(source)?);
        let mut placement = Placement {
            source,
            records: &records,
            work: path_work,
            labelled: BTreeMap::new(),
            expanded: BTreeSet::new(),
        };
        placement.discover()?;
        let visits = placement.expanded.len();
        let labelled = placement.labelled.len();
        let paths = placement.labelled;
        for (index, family) in paths {
            records[index].family = family;
        }
        Ok(Self {
            records,
            fixed,
            payload_bytes,
            labelled_objects: labelled,
            tree_visits: visits,
        })
    }
}

struct Placement<'a> {
    source: &'a mut File,
    records: &'a [Record],
    /// Work consumption is monotonically charged regardless of deduplication.
    /// This bounds both scanning bytes and retained aliases on highly varied
    /// Trees. It is independent from output and native archive byte admission.
    work: u64,
    labelled: BTreeMap<usize, Vec<u8>>,
    expanded: BTreeSet<(usize, Vec<u8>)>,
}

impl Placement<'_> {
    fn charge(&mut self, bytes: u64) -> io::Result<()> {
        self.work = self
            .work
            .checked_sub(bytes)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, PlacementLimit))?;
        Ok(())
    }

    fn discover(&mut self) -> io::Result<()> {
        let mut roots = BTreeSet::new();
        for i in 0..self.records.len() {
            if self.records[i].kind != Kind::Commit {
                continue;
            }
            let MetadataObject::Commit(commit) = self.load(i)? else {
                return Err(invalid("native Project commit decoded as other metadata"));
            };
            let root = self.find(self.records[i].owner, commit.root, Kind::Tree)?;
            if !roots.contains(&root) {
                self.charge(64)?;
                roots.insert(root);
            }
        }
        let mut todo: Vec<_> = roots.into_iter().map(|i| (i, Vec::new())).collect();
        while let Some((index, parent)) = todo.pop() {
            if self.expanded.contains(&(index, parent.clone())) {
                continue;
            }
            self.charge(96 + parent.len() as u64 * 2)?;
            self.add_label(index, &parent);
            let owner = self.records[index].owner;
            let MetadataObject::Tree(tree) = self.load(index)? else {
                return Err(invalid("native Project tree decoded as other metadata"));
            };
            for entry in tree {
                let kind = if entry.mode == Mode::Directory {
                    Kind::Tree
                } else {
                    Kind::Blob
                };
                let child = self.find(owner, entry.child, kind)?;
                let length = parent
                    .len()
                    .checked_add(entry.name.len())
                    .and_then(|n| n.checked_add(1))
                    .ok_or_else(|| invalid("path family length overflow"))?;
                self.charge(64 + length as u64)?;
                let mut path = Vec::with_capacity(length);
                path.extend_from_slice(&parent);
                path.push(b'/');
                path.extend_from_slice(&entry.name);
                if kind == Kind::Tree {
                    todo.push((child, path));
                } else {
                    self.add_label(child, &path);
                }
            }
            self.expanded.insert((index, parent));
        }
        Ok(())
    }

    fn find(&self, owner: Uuid, id: ObjectId, kind: Kind) -> io::Result<usize> {
        self.records
            .binary_search_by_key(&(owner, id), |r| (r.owner, r.id))
            .ok()
            .filter(|&at| self.records[at].kind == kind)
            .ok_or_else(|| invalid("native Project path references an absent typed record"))
    }

    fn add_label(&mut self, index: usize, name: &[u8]) {
        if self
            .labelled
            .get(&index)
            .is_none_or(|prior| name < prior.as_slice())
        {
            self.labelled.insert(index, name.to_owned());
        }
    }

    fn load(&mut self, index: usize) -> io::Result<MetadataObject> {
        let record = &self.records[index];
        let (size, offset, kind, id) = (record.size, record.source_at, record.kind, record.id);
        self.charge(
            size.checked_mul(3)
                .ok_or_else(|| invalid("metadata work size overflow"))?,
        )?;
        self.source.seek(SeekFrom::Start(offset + NATIVE_RECORD))?;
        let len = usize::try_from(size).map_err(io::Error::other)?;
        let mut body = vec![0; len];
        self.source.read_exact(&mut body)?;
        let value = MetadataObject::decode(kind, &body).map_err(io::Error::other)?;
        if value.id().map_err(io::Error::other)? != id {
            return Err(invalid(
                "parsed Project metadata does not match its canonical identity",
            ));
        }
        Ok(value)
    }
}
