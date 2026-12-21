//! A compact archive is a single Zstd frame. Two bounded forward passes
//! avoid whole decoded archive staging or re-decoding per selected file.
use super::*;

type Limits = bundle::compact::Limits;
type Input = bundle::compact::Input;

struct Counted {
    reader: Input,
    bytes: u64,
}
impl Counted {
    fn new(file: &File, limits: Limits) -> io::Result<Self> {
        let mut pass = file.try_clone()?;
        pass.rewind()?;
        let reader = Input::open(pass, limits)?;
        if !matches!(reader, Input::Compact(_)) {
            return Err(invalid(
                "Project bundle is no longer its original compact representation",
            ));
        }
        Ok(Self { reader, bytes: 0 })
    }
}

impl Read for Counted {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let n = self.reader.read(out)?;
        self.bytes += n as u64;
        Ok(n)
    }
}

#[derive(Clone, Copy)]
struct Record {
    kind: Kind,
    id: ObjectId,
    len: u64,
}

fn scan(
    input: &mut Counted,
    owners: Vec<Uuid>,
    selected: Uuid,
    object_budget: usize,
    mut chosen: impl FnMut(&mut Counted, Record) -> io::Result<bool>,
) -> io::Result<usize> {
    let mut admitted = 0;
    let mut scanned = 0;
    for owner in owners {
        if Uuid::from_bytes(read(input)?) != owner {
            return Err(invalid(
                "Project bundle repository records are missing or unordered",
            ));
        }
        let count = u32::from_le_bytes(read(input)?) as usize;
        admitted = admit_objects(admitted, count, object_budget)?;
        let mut last = None;
        for _ in 0..count {
            let id = ObjectId(read(input)?);
            let kind = Kind::try_from(read::<1>(input)?[0]).map_err(io::Error::other)?;
            let len = u64::from_le_bytes(read(input)?);
            if last.is_some_and(|before| id <= before) {
                return Err(invalid("bundle object order is not strictly canonical"));
            }
            last = Some(id);
            scanned += 1;
            if owner == selected {
                if chosen(input, Record { id, kind, len })? {
                    return Ok(scanned);
                }
            } else {
                skip(input, len)?;
            }
        }
        if owner == selected {
            return Ok(scanned);
        }
    }
    Err(invalid(
        "Project archive lacks the selected repository section",
    ))
}

fn skip(input: &mut Counted, len: u64) -> io::Result<()> {
    if io::copy(&mut input.take(len), &mut io::sink())? != len {
        return Err(invalid("compact Project archive record is truncated"));
    }
    Ok(())
}

fn charge(total: &mut u64, amount: u64, limit: u64, reason: &'static str) -> io::Result<()> {
    *total = total
        .checked_add(amount)
        .filter(|&n| n <= limit)
        .ok_or_else(|| invalid(reason))?;
    Ok(())
}

struct MetadataPlan {
    bytes: u64,
    rows: BTreeMap<ObjectId, (Kind, Vec<u8>)>,
    limit: u64,
}

impl MetadataPlan {
    fn collect(&mut self, source: &mut Counted, row: Record, commit: ObjectId) -> io::Result<bool> {
        if row.kind == Kind::Tree || (row.kind == Kind::Commit && row.id == commit) {
            if row.len > bundle::MAX_METADATA {
                return Err(invalid(
                    "compact archive record metadata exceeds decoded limit",
                ));
            }
            charge(
                &mut self.bytes,
                row.len,
                self.limit,
                "compact archive planning metadata exceeds its retained byte budget",
            )?;
            let mut bytes = vec![0; usize::try_from(row.len).map_err(io::Error::other)?];
            source.read_exact(&mut bytes)?;
            self.rows.insert(row.id, (row.kind, bytes));
        } else {
            skip(source, row.len)?;
        }
        Ok(false)
    }

    fn get(
        &self,
        id: ObjectId,
        kind: Kind,
        checked: &mut u64,
        body_budget: u64,
    ) -> io::Result<MetadataObject> {
        let (_, body) = self
            .rows
            .get(&id)
            .filter(|(actual, _)| *actual == kind)
            .ok_or_else(|| invalid("compact archive lacks exact selected typed metadata"))?;
        charge(
            checked,
            body.len() as u64,
            body_budget,
            "selected archive bodies exceed the approved byte budget",
        )?;
        decode_exact_metadata(id, kind, body)
    }
}

pub(super) fn recover(
    file: File,
    into: &Path,
    request: ArchivePathSelection<'_>,
    object_budget: usize,
    limits: Limits,
) -> io::Result<ProjectArchivePathExport> {
    let mut first = Counted::new(&file, limits)?;
    let (target, owners) = path_scope(&mut first, &request)?;
    let mut metadata = MetadataPlan {
        bytes: 0,
        rows: BTreeMap::new(),
        limit: request
            .metadata_budget
            .unwrap_or(bundle::stream_verify::DEFAULT_METADATA_BUDGET),
    };
    let scanned = scan(
        &mut first,
        owners,
        target.repository,
        object_budget,
        |source, row| metadata.collect(source, row, target.commit),
    )?;
    let first_bytes = first.bytes;
    drop(first);
    let body_budget = request.byte_budget.unwrap_or(bundle::MAX_BYTES);
    let mut verified = 0;
    let MetadataObject::Commit(commit) =
        metadata.get(target.commit, Kind::Commit, &mut verified, body_budget)?
    else {
        return Err(invalid(
            "compact Project recovery needs an exact native Commit",
        ));
    };
    if commit.root != target.tree {
        return Err(invalid(
            "compact Project Commit disagrees with its Snapshot pin",
        ));
    }
    let plan =
        crate::materialize::private_path_plan(target.commit, target.tree, request.paths, |id| {
            metadata.get(id, Kind::Tree, &mut verified, body_budget)
        })?;
    drop(metadata);

    let mut pending = BTreeMap::<_, u64>::new();
    for id in plan.blobs() {
        *pending.entry(id).or_default() += 1;
    }
    let mut second = Counted::new(&file, limits)?;
    let (second_target, owners) = path_scope(&mut second, &request)?;
    if target.owner_identity() != second_target.owner_identity() {
        return Err(invalid(
            "compact Project selected repository changed between passes",
        ));
    }
    let mut spool = tempfile::tempfile()?;
    let mut selected = BTreeMap::new();
    let mut body_charged = verified;
    let second_scanned = scan(
        &mut second,
        owners,
        target.repository,
        object_budget,
        |source, row| {
            if let Some(copies) = pending.remove(&row.id) {
                if row.kind != Kind::Blob {
                    return Err(invalid(
                        "compact archive selected file is not a native Blob",
                    ));
                }
                let count = row
                    .len
                    .checked_mul(copies)
                    .ok_or_else(|| invalid("compact archive selected file byte count overflow"))?;
                charge(
                    &mut body_charged,
                    count,
                    body_budget,
                    "selected archive bodies exceed the approved byte budget",
                )?;
                let offset = spool.stream_position()?;
                copy_exact_blob(source, &mut spool, row.id, row.len)?;
                selected.insert(row.id, (offset, row.len));
                verified += row.len;
            } else {
                skip(source, row.len)?;
            }
            Ok(pending.is_empty())
        },
    )?;
    if !pending.is_empty() {
        return Err(invalid(
            "compact Project archive lacks a selected native Blob",
        ));
    }
    let decoded = first_bytes
        .checked_add(second.bytes)
        .ok_or_else(|| invalid("compact Project archive total decoded byte count overflow"))?;
    let scanned_records = scanned
        .checked_add(second_scanned)
        .ok_or_else(|| invalid("compact Project archive total scanned count overflow"))?;
    let materialized = bundle::restore_new(
        into,
        |private| {
            plan.materialize(private, |id, output| {
                let &(offset, len) = selected
                    .get(&id)
                    .ok_or_else(|| invalid("verified compact path spool lacks selected Blob"))?;
                spool.seek(SeekFrom::Start(offset))?;
                if io::copy(&mut (&mut spool).take(len), output)? != len {
                    return Err(invalid("verified compact path spool was truncated"));
                }
                Ok(())
            })
        },
        || {},
    )?;
    Ok(ProjectArchivePathExport {
        selection: target.path_receipt(materialized),
        scanned_records,
        skipped_earlier_repository_bytes: 0,
        verified_payload_bytes: verified,
        decoded_compact_bytes: Some(decoded),
        full_archive_verified: false,
    })
}
