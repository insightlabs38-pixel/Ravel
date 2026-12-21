//! Byte-exact increments between v2 Project backups, including live export.
//! Expansion reconstructs a bundle, not a publication of its Project refs.
use super::{
    ArchiveBindings, ArchiveOutput, MAX_HEADER, ProjectArchiveBudget, REF_MAGIC, Selection,
    admit_objects, invalid, read, write_selection,
};
use crate::{
    bundle::{self, HashReader, HashWriter, MAX_BYTES, MAX_METADATA},
    format::Kind,
    object::ObjectId,
    repository::Repository,
};
use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
#[cfg(unix)]
use cap_std::fs::OpenOptionsExt;
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::Path,
};
use uuid::Uuid;

const MAGIC: &[u8] = b"RAVEL-PROJECT-DELTA\x01";
const RECORD_HEADER: usize = 41;

#[derive(Clone, Copy, Debug, Default)]
pub struct DeltaBudgets {
    pub base: Option<u64>,
    pub target: Option<u64>,
    pub base_objects: Option<usize>,
    pub target_objects: Option<usize>,
}

impl DeltaBudgets {
    fn base_archive(self) -> ProjectArchiveBudget {
        ProjectArchiveBudget {
            payload_bytes: self.base,
            objects: self.base_objects,
        }
    }
    pub(super) fn target_archive(self) -> ProjectArchiveBudget {
        ProjectArchiveBudget {
            payload_bytes: self.target,
            objects: self.target_objects,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct DeltaReceipt {
    pub project: Uuid,
    pub base_digest: String,
    pub target_digest: String,
    pub reused_segments: usize,
    pub reused_bytes: u64,
    pub target_bytes: u64,
}

#[derive(Clone, Copy)]
struct Record {
    offset: u64,
    len: u64,
    bytes: blake3::Hash,
}

struct Archive {
    project: Uuid,
    digest: blake3::Hash,
    body_len: u64,
    records: Vec<((Uuid, ObjectId), Record)>,
}

fn parent(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

fn require_new(path: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "Project archive destination already exists",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn open(path: &Path) -> io::Result<File> {
    let dir = Dir::open_ambient_dir(parent(path), ambient_authority())?;
    let name = path
        .file_name()
        .ok_or_else(|| invalid("missing Project archive filename"))?;
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
    let file = dir.open_with(name, &options)?.into_std();
    if !file.metadata()?.is_file() {
        return Err(invalid("Project archive is not a regular file"));
    }
    Ok(file)
}

fn open_archive(path: &Path, scratch: &Path, admission: ProjectArchiveBudget) -> io::Result<File> {
    let native = super::family_frames::open_native(open(path)?, scratch, admission)?;
    match bundle::compact::Input::open(native, admission.compact_limits(admission.objects()?)?)? {
        bundle::compact::Input::Raw(file) => Ok(file),
        // Thin references retain exact raw record offsets. Decode once using
        // bounded, anonymous seekable scratch. The ordinary scanner below
        // still checks the entire canonical stream and footer.
        mut input @ bundle::compact::Input::Compact(_) => {
            let mut file = tempfile::tempfile_in(scratch)?;
            io::copy(&mut input, &mut file)?;
            file.rewind()?;
            Ok(file)
        }
    }
}

fn copy(size: u64, input: &mut impl Read, output: &mut impl Write) -> io::Result<()> {
    if io::copy(&mut input.take(size), output)? != size {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "truncated Project archive record",
        ));
    }
    Ok(())
}

fn verified_footer<R: Read>(mut input: HashReader<R>) -> io::Result<blake3::Hash> {
    checked_footer(&mut input)
}

fn checked_footer<R: Read>(input: &mut HashReader<R>) -> io::Result<blake3::Hash> {
    let expected = input.hash.finalize();
    if read::<32>(&mut input.source)? != *expected.as_bytes()
        || input.source.read(&mut [0; 1])? != 0
    {
        return Err(invalid(
            "Project archive checksum mismatch or trailing bytes",
        ));
    }
    Ok(expected)
}

fn scan(file: &mut File, catalog: bool, admission: ProjectArchiveBudget) -> io::Result<Archive> {
    let object_limit = admission.objects()?;
    admission.wire_limit(object_limit)?;
    file.rewind()?;
    let mut input = HashReader::new(BufReader::new(file));
    let mut magic = [0; REF_MAGIC.len()];
    input.read_exact(&mut magic)?;
    if magic != REF_MAGIC {
        return Err(invalid("Project increments require named-ref v2 archives"));
    }
    let len = u32::from_le_bytes(read(&mut input)?) as usize;
    if len == 0 || len > MAX_HEADER {
        return Err(invalid("invalid Project archive header length"));
    }
    let mut bytes = vec![0; len];
    input.read_exact(&mut bytes)?;
    let selection = Selection::parse(
        serde_json::from_slice(&bytes).map_err(io::Error::other)?,
        true,
    )?;
    crate::io::require_canonical_json(
        &selection.header()?,
        &bytes,
        "noncanonical Project archive header",
    )?;
    drop(bytes);
    let project = selection.project;
    let repositories = selection.roots()?.into_keys().collect::<Vec<_>>();
    drop(selection);
    let mut position = (magic.len() + 4 + len) as u64;
    let mut count = 0;
    let mut payload = 0u64;
    let mut records = Vec::new();
    for repo in repositories {
        let actual_repo = Uuid::from_bytes(read(&mut input)?);
        let members = u32::from_le_bytes(read(&mut input)?) as usize;
        if actual_repo != repo || members == 0 {
            return Err(invalid("missing or unordered Project archive repository"));
        }
        count = admit_objects(count, members, object_limit)?;
        if catalog {
            records.try_reserve(members).map_err(io::Error::other)?;
        }
        position += 20;
        let mut prior = None;
        for _ in 0..members {
            let fixed = read::<RECORD_HEADER>(&mut input)?;
            let id = ObjectId(fixed[..32].try_into().unwrap());
            let kind = Kind::try_from(fixed[32]).map_err(io::Error::other)?;
            let len = u64::from_le_bytes(fixed[33..].try_into().unwrap());
            if prior.is_some_and(|old| old >= id) || (kind != Kind::Blob && len > MAX_METADATA) {
                return Err(invalid("invalid or unordered Project archive records"));
            }
            prior = Some(id);
            payload = payload
                .checked_add(len)
                .filter(|n| *n <= admission.payload_bytes.unwrap_or(MAX_BYTES))
                .ok_or_else(|| invalid("Project archive exceeds its decoded byte budget"))?;
            if catalog {
                let mut record = HashWriter::new(io::sink());
                record.write_all(&fixed)?;
                copy(len, &mut input, &mut record)?;
                records.push((
                    (repo, id),
                    Record {
                        offset: position,
                        len: len + RECORD_HEADER as u64,
                        bytes: record.hash.finalize(),
                    },
                ));
            } else {
                copy(len, &mut input, &mut io::sink())?;
            }
            position += len + RECORD_HEADER as u64;
        }
    }
    let digest = verified_footer(input)?;
    Ok(Archive {
        project,
        digest,
        body_len: position,
        records,
    })
}

fn persist(mut staging: tempfile::NamedTempFile, into: &Path) -> io::Result<()> {
    staging.as_file_mut().sync_all()?;
    staging.persist_noclobber(into).map_err(|e| e.error)?;
    #[cfg(unix)]
    File::open(parent(into))?.sync_all()?;
    Ok(())
}

fn literal(len: u64, input: &mut impl Read, output: &mut impl Write) -> io::Result<()> {
    if len != 0 {
        output.write_all(&[1])?;
        output.write_all(&len.to_le_bytes())?;
        copy(len, input, output)?;
    }
    Ok(())
}

pub fn create(base: &Path, target: &Path, into: &Path) -> io::Result<DeltaReceipt> {
    create_with_budgets(base, target, into, DeltaBudgets::default())
}

pub fn create_with_budgets(
    base: &Path,
    target: &Path,
    into: &Path,
    admission: DeltaBudgets,
) -> io::Result<DeltaReceipt> {
    require_new(into)?;
    let base = scan(
        &mut open_archive(base, parent(into), admission.base_archive())?,
        true,
        admission.base_archive(),
    )?;
    let mut file = open_archive(target, parent(into), admission.target_archive())?;
    let target = scan(&mut file, true, admission.target_archive())?;
    if base.project != target.project {
        return Err(invalid(
            "Project increment requires the same logical Project",
        ));
    }
    file.rewind()?;
    let mut staging = tempfile::NamedTempFile::new_in(parent(into))?;
    let mut out = HashWriter::new(BufWriter::new(staging.as_file_mut()));
    out.write_all(MAGIC)?;
    out.write_all(base.digest.as_bytes())?;
    out.write_all(target.digest.as_bytes())?;
    let mut input = HashReader::new(BufReader::new(file));
    let mut end = 0;
    let mut reused_segments = 0;
    let mut reused_bytes = 0;
    let mut originals = base.records.iter().peekable();
    let mut matching = |key: &(Uuid, ObjectId), record: &Record| {
        while originals.peek().is_some_and(|(other, _)| other < key) {
            originals.next();
        }
        let (other_key, other) = originals.peek()?;
        (other_key == key && other.len == record.len && other.bytes == record.bytes)
            .then_some(*other)
    };
    let mut entries = target.records.iter().peekable();
    while let Some((key, record)) = entries.next() {
        let Some(reused) = matching(key, record) else {
            // A later literal span covers this record without a new segment.
            continue;
        };
        literal(record.offset - end, &mut input, &mut out)?;
        let mut len = record.len;
        while let Some((key, next)) = entries.peek() {
            if next.offset != record.offset + len
                || matching(key, next).is_none_or(|other| other.offset != reused.offset + len)
            {
                break;
            }
            len += next.len;
            entries.next();
        }
        out.write_all(&[2])?;
        out.write_all(&reused.offset.to_le_bytes())?;
        out.write_all(&len.to_le_bytes())?;
        copy(len, &mut input, &mut io::sink())?;
        reused_segments += 1;
        reused_bytes += len;
        end = record.offset + len;
    }
    literal(target.body_len - end, &mut input, &mut out)?;
    if verified_footer(input)? != target.digest {
        return Err(invalid(
            "target Project archive changed during increment creation",
        ));
    }
    out.write_all(&[0])?;
    let digest = out.hash.finalize();
    out.flush()?;
    drop(out);
    staging.as_file_mut().write_all(digest.as_bytes())?;
    persist(staging, into)?;
    Ok(receipt(&base, &target, reused_segments, reused_bytes))
}

/// Encode the same v1 delta as the file-based creator can expand, but never
/// stage a full target. Reused records still verify in the live source.
pub(super) fn create_live(
    input: &Selection,
    bindings: &ArchiveBindings,
    base: &Path,
    into: &Path,
    admission: DeltaBudgets,
) -> io::Result<DeltaReceipt> {
    create_live_with(input, bindings, base, into, admission, || {})
}

fn create_live_with(
    input: &Selection,
    bindings: &ArchiveBindings,
    base: &Path,
    into: &Path,
    admission: DeltaBudgets,
    before_publish: impl FnOnce(),
) -> io::Result<DeltaReceipt> {
    require_new(into)?;
    let base = scan(
        &mut open_archive(base, parent(into), admission.base_archive())?,
        true,
        admission.base_archive(),
    )?;
    if base.project != input.project {
        return Err(invalid(
            "Project increment requires the same logical Project",
        ));
    }
    let mut staging = tempfile::NamedTempFile::new_in(parent(into))?;
    let mut writer = BufWriter::new(staging.as_file_mut());
    writer.write_all(MAGIC)?;
    writer.write_all(base.digest.as_bytes())?;
    // The exact target digest is known after the canonical archive walk.
    writer.write_all(&[0; 32])?;
    let target_admission = admission.target_archive();
    let target_limit = target_admission.objects()?;
    let mut delta = LiveDelta {
        output: &mut writer,
        base: &base.records,
        current: 0,
        pending_span: None,
        target: blake3::Hasher::new(),
        reused_segments: 0,
        reused_bytes: 0,
        target_body: 0,
        target_wire_limit: target_admission.wire_limit(target_limit)?,
        target_payload_budget: admission.target,
    };
    write_selection(input, bindings, &mut delta, target_limit)?;
    delta.flush_span()?;
    let target = delta.target.finalize();
    let receipt = DeltaReceipt {
        project: base.project,
        base_digest: base.digest.to_string(),
        target_digest: target.to_string(),
        reused_segments: delta.reused_segments,
        reused_bytes: delta.reused_bytes,
        target_bytes: delta.target_body + 32,
    };
    writer.write_all(&[0])?;
    writer.flush()?;
    drop(writer);
    let file = staging.as_file_mut();
    file.seek(SeekFrom::Start((MAGIC.len() + 32) as u64))?;
    file.write_all(target.as_bytes())?;
    file.rewind()?;
    // Re-read only the compact delta to hash the finalized header and frames.
    let mut checksum = HashWriter::new(io::sink());
    io::copy(&mut BufReader::new(&mut *file), &mut checksum)?;
    file.write_all(checksum.hash.finalize().as_bytes())?;
    before_publish();
    persist(staging, into)?;
    Ok(receipt)
}

struct LiveDelta<'a, W: Write> {
    output: &'a mut W,
    base: &'a [((Uuid, ObjectId), Record)],
    current: usize,
    pending_span: Option<(u64, u64)>,
    target: blake3::Hasher,
    reused_segments: usize,
    reused_bytes: u64,
    target_body: u64,
    target_wire_limit: u64,
    target_payload_budget: Option<u64>,
}

impl<W: Write> LiveDelta<'_, W> {
    fn flush_span(&mut self) -> io::Result<()> {
        if let Some((offset, len)) = self.pending_span.take() {
            self.output.write_all(&[2])?;
            self.output.write_all(&offset.to_le_bytes())?;
            self.output.write_all(&len.to_le_bytes())?;
            self.reused_segments += 1;
            self.reused_bytes += len;
        }
        Ok(())
    }

    fn match_record(&mut self, key: (Uuid, ObjectId)) -> Option<Record> {
        while self
            .base
            .get(self.current)
            .is_some_and(|(before, _)| before < &key)
        {
            self.current += 1;
        }
        let (candidate, record) = self.base.get(self.current)?;
        (*candidate == key).then_some(*record)
    }

    fn bytes(&mut self, len: u64) -> io::Result<()> {
        self.target_body = self
            .target_body
            .checked_add(len)
            .filter(|&n| n <= self.target_wire_limit)
            .ok_or_else(|| invalid("Project increment target exceeds its byte budget"))?;
        Ok(())
    }
}

struct RecordOutput<'a, W: Write> {
    literal: Option<&'a mut W>,
    target: &'a mut blake3::Hasher,
    borrowed: Option<blake3::Hasher>,
}

impl<W: Write> Write for RecordOutput<'_, W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if let Some(out) = self.literal.as_deref_mut() {
            out.write_all(bytes)?;
        }
        if let Some(hash) = self.borrowed.as_mut() {
            hash.update(bytes);
        }
        self.target.update(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        match self.literal.as_deref_mut() {
            Some(out) => out.flush(),
            None => Ok(()),
        }
    }
}

impl<W: Write> ArchiveOutput for LiveDelta<'_, W> {
    fn literal(&mut self, pieces: &[&[u8]]) -> io::Result<()> {
        self.flush_span()?;
        let len = pieces.iter().map(|bytes| bytes.len() as u64).sum::<u64>();
        self.bytes(len)?;
        self.output.write_all(&[1])?;
        self.output.write_all(&len.to_le_bytes())?;
        for bytes in pieces {
            self.output.write_all(bytes)?;
            self.target.update(bytes);
        }
        Ok(())
    }

    fn records(
        &mut self,
        repository: Uuid,
        repo: &Repository,
        members: &BTreeMap<ObjectId, Kind>,
        bytes: &mut u64,
    ) -> io::Result<()> {
        for (&id, &kind) in members {
            let reused = self.match_record((repository, id));
            if reused.is_none() {
                self.flush_span()?;
            }
            let mut output = RecordOutput {
                literal: reused.is_none().then_some(&mut *self.output),
                target: &mut self.target,
                borrowed: reused.map(|_| blake3::Hasher::new()),
            };
            let mut len = 0;
            bundle::write_record_with_budget(
                repo,
                id,
                kind,
                &mut output,
                bytes,
                self.target_payload_budget,
                |payload, writer| {
                    len = payload + RECORD_HEADER as u64;
                    if let Some(base) = reused {
                        if len != base.len {
                            return Err(invalid(
                                "base backup record disagrees with the live object",
                            ));
                        }
                    } else if let Some(out) = writer.literal.as_deref_mut() {
                        out.write_all(&[1])?;
                        out.write_all(&len.to_le_bytes())?;
                    }
                    Ok(())
                },
            )?;
            if let Some(record) = reused {
                if output
                    .borrowed
                    .is_none_or(|hash| hash.finalize() != record.bytes)
                {
                    return Err(invalid("base backup record disagrees with the live object"));
                }
                match self.pending_span {
                    Some((offset, old)) if offset + old == record.offset => {
                        self.pending_span = Some((offset, old + len));
                    }
                    _ => {
                        self.flush_span()?;
                        self.pending_span = Some((record.offset, len));
                    }
                }
            }
            self.bytes(len)?;
        }
        Ok(())
    }
}

/// Produces a canonical full archive without staging its byte stream. The
/// archive footer is exposed only after the delta and exact target verify.
pub(super) struct Reconstructed {
    source: BufReader<File>,
    base: Archive,
    delta: HashReader<BufReader<File>>,
    target: blake3::Hash,
    hash: blake3::Hasher,
    segments: u64,
    segment_limit: u64,
    size: u64,
    target_wire_limit: u64,
    reused_segments: usize,
    reused_bytes: u64,
    pending: (bool, u64),
    footer_at: Option<usize>,
}

impl Reconstructed {
    pub(super) fn open(
        base: &Path,
        delta: &Path,
        scratch: &Path,
        admission: DeltaBudgets,
    ) -> io::Result<Self> {
        let target_admission = admission.target_archive();
        let target_limit = target_admission.objects()?;
        let target_wire_limit = target_admission.wire_limit(target_limit)?;
        let mut file = open_archive(base, scratch, admission.base_archive())?;
        let base = scan(&mut file, false, admission.base_archive())?;
        let mut delta = HashReader::new(BufReader::new(open(delta)?));
        let mut magic = [0; MAGIC.len()];
        delta.read_exact(&mut magic)?;
        if magic != MAGIC {
            return Err(invalid("not a supported Project increment"));
        }
        if read::<32>(&mut delta)? != *base.digest.as_bytes() {
            return Err(invalid("Project increment requires the exact base backup"));
        }
        let target = blake3::Hash::from(read::<32>(&mut delta)?);
        Ok(Self {
            source: BufReader::new(file),
            base,
            delta,
            target,
            hash: blake3::Hasher::new(),
            segments: 0,
            segment_limit: 2 * target_limit as u64 + 1,
            size: 0,
            target_wire_limit,
            reused_segments: 0,
            reused_bytes: 0,
            pending: (false, 0),
            footer_at: None,
        })
    }

    pub(super) fn project(&self) -> Uuid {
        self.base.project
    }

    fn next(&mut self) -> io::Result<()> {
        let tag = read::<1>(&mut self.delta)?[0];
        if tag == 0 {
            checked_footer(&mut self.delta)?;
            if self.hash.finalize() != self.target {
                return Err(invalid(
                    "reconstructed Project backup differs from its exact target",
                ));
            }
            self.footer_at = Some(0);
            return Ok(());
        }
        self.segments += 1;
        if self.segments > self.segment_limit {
            return Err(invalid("too many Project increment segments"));
        }
        let offset = match tag {
            1 => None,
            2 => Some(u64::from_le_bytes(read(&mut self.delta)?)),
            _ => return Err(invalid("invalid Project increment segment")),
        };
        let len = u64::from_le_bytes(read(&mut self.delta)?);
        self.size = self
            .size
            .checked_add(len)
            .filter(|n| len != 0 && *n <= self.target_wire_limit)
            .ok_or_else(|| invalid("Project increment target exceeds its byte budget"))?;
        if let Some(offset) = offset {
            if offset
                .checked_add(len)
                .is_none_or(|end| end > self.base.body_len)
            {
                return Err(invalid("Project increment copies outside the base body"));
            }
            self.source.seek(SeekFrom::Start(offset))?;
            self.reused_segments += 1;
            self.reused_bytes += len;
        }
        self.pending = (offset.is_some(), len);
        Ok(())
    }
}

impl Read for Reconstructed {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        if self.footer_at.is_none() && self.pending.1 == 0 {
            self.next()?;
        }
        if let Some(start) = self.footer_at {
            let footer = self.target.as_bytes();
            let n = out.len().min(footer.len() - start);
            out[..n].copy_from_slice(&footer[start..start + n]);
            self.footer_at = Some(start + n);
            return Ok(n);
        }
        let want = out
            .len()
            .min(self.pending.1.try_into().unwrap_or(usize::MAX));
        let n = if self.pending.0 {
            self.source.read(&mut out[..want])?
        } else {
            self.delta.read(&mut out[..want])?
        };
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "truncated Project archive record",
            ));
        }
        self.pending.1 -= n as u64;
        self.hash.update(&out[..n]);
        Ok(n)
    }
}

pub fn expand(base: &Path, delta: &Path, into: &Path) -> io::Result<DeltaReceipt> {
    expand_with_budgets(base, delta, into, DeltaBudgets::default())
}

pub fn expand_with_budgets(
    base: &Path,
    delta: &Path,
    into: &Path,
    admission: DeltaBudgets,
) -> io::Result<DeltaReceipt> {
    require_new(into)?;
    let mut reconstructed = Reconstructed::open(base, delta, parent(into), admission)?;
    let mut staging = tempfile::NamedTempFile::new_in(parent(into))?;
    let mut out = BufWriter::new(staging.as_file_mut());
    io::copy(&mut reconstructed, &mut out)?;
    out.flush()?;
    drop(out);
    let checked = scan(staging.as_file_mut(), false, admission.target_archive())?;
    if checked.project != reconstructed.project()
        || checked.body_len != reconstructed.size
        || checked.digest != reconstructed.target
    {
        return Err(invalid(
            "reconstructed Project backup does not match its declared identity",
        ));
    }
    persist(staging, into)?;
    Ok(receipt(
        &reconstructed.base,
        &checked,
        reconstructed.reused_segments,
        reconstructed.reused_bytes,
    ))
}

fn receipt(
    base: &Archive,
    target: &Archive,
    reused_segments: usize,
    reused_bytes: u64,
) -> DeltaReceipt {
    DeltaReceipt {
        project: base.project,
        base_digest: base.digest.to_string(),
        target_digest: target.digest.to_string(),
        reused_segments,
        reused_bytes,
        target_bytes: target.body_len + 32,
    }
}

#[cfg(test)]
mod tests {
    use super::{super::Project, *};
    use std::{fs, process::Command};

    #[test]
    fn live_increment_cut_child() {
        let Some(root) = std::env::var_os("RAVEL_DELTA_CUT_ROOT") else {
            return;
        };
        let root = Path::new(&root);
        let project = Project::open(&root.join("project")).unwrap();
        project
            .with_archive_refs(&"main".parse().unwrap(), &[], |input, bindings| {
                create_live_with(
                    input,
                    bindings,
                    &root.join("base"),
                    &root.join("increment"),
                    DeltaBudgets::default(),
                    || std::process::exit(72),
                )
            })
            .unwrap();
        panic!("increment writer did not reach the publication cut");
    }

    #[test]
    fn live_increment_cut_publishes_no_target_and_retries_exactly() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        let path = root.join("project");
        fs::create_dir(&path).unwrap();
        let project = Project::initialize(&path, "live-delta-cut").unwrap();
        let main = "main".parse().unwrap();
        let operation = project
            .prepare_snapshot(&main, None, &BTreeMap::new())
            .unwrap()
            .operation;
        let snapshot = project.resume_snapshot(operation).unwrap();
        let base = root.join("base");
        project.write_ref_bundle(&main, &base).unwrap();
        project
            .fork_snapshot(
                &"old".parse().unwrap(),
                &super::super::SnapshotSelector::Id(snapshot.id),
            )
            .unwrap();
        let cut = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "project_exchange::delta::tests::live_increment_cut_child",
            ])
            .env("RAVEL_DELTA_CUT_ROOT", root)
            .status()
            .unwrap();
        assert_eq!(cut.code(), Some(72));
        let increment = root.join("increment");
        assert!(!increment.exists());
        let receipt = project.write_ref_delta(&main, &base, &increment).unwrap();
        let original = fs::read(&increment).unwrap();
        assert!(project.write_ref_delta(&main, &base, &increment).is_err());
        assert_eq!(fs::read(&increment).unwrap(), original);
        let full = root.join("full");
        project.write_ref_bundle(&main, &full).unwrap();
        let expanded = root.join("expanded");
        assert_eq!(
            expand(&base, &increment, &expanded).unwrap().target_digest,
            receipt.target_digest,
        );
        assert_eq!(fs::read(full).unwrap(), fs::read(expanded).unwrap());
    }
}
