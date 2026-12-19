//! Byte-exact increments between two immutable v2 Project backup files.
//! Expansion reconstructs a bundle, not a publication of its Project refs.
use super::{
    MAX_HEADER, MAX_OBJECTS, MAX_REPOSITORIES, REF_MAGIC, Selection, budget, invalid, read,
};
use crate::{
    bundle::{HashReader, HashWriter, MAX_BYTES, MAX_METADATA},
    format::Kind,
    object::ObjectId,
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
    fs::File,
    io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::Path,
};
use uuid::Uuid;

const MAGIC: &[u8] = b"RAVEL-PROJECT-DELTA\x01";
const RECORD_HEADER: usize = 41;
const MAX_WIRE: u64 =
    MAX_BYTES + (MAX_HEADER + MAX_OBJECTS * RECORD_HEADER + MAX_REPOSITORIES * 20 + 64) as u64;
const MAX_SEGMENTS: usize = 2 * MAX_OBJECTS + 1;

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

fn scan(file: &mut File, catalog: bool) -> io::Result<Archive> {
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
    if serde_json::to_vec(&selection.header()?).map_err(io::Error::other)? != bytes {
        return Err(invalid("noncanonical Project archive header"));
    }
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
        count = budget(count, members)?;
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
                .filter(|n| *n <= MAX_BYTES)
                .ok_or_else(|| invalid("Project archive exceeds its payload budget"))?;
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
    require_new(into)?;
    let base = scan(&mut open(base)?, true)?;
    let mut file = open(target)?;
    let target = scan(&mut file, true)?;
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

pub fn expand(base: &Path, delta: &Path, into: &Path) -> io::Result<DeltaReceipt> {
    require_new(into)?;
    let mut base_file = open(base)?;
    let base = scan(&mut base_file, false)?;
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
    let mut staging = tempfile::NamedTempFile::new_in(parent(into))?;
    let mut out = HashWriter::new(BufWriter::new(staging.as_file_mut()));
    let mut segments = 0;
    let mut size = 0u64;
    let mut reused_segments = 0;
    let mut reused_bytes = 0;
    loop {
        let tag = read::<1>(&mut delta)?[0];
        if tag == 0 {
            break;
        }
        segments += 1;
        if segments > MAX_SEGMENTS {
            return Err(invalid("too many Project increment segments"));
        }
        let offset = match tag {
            1 => None,
            2 => Some(u64::from_le_bytes(read(&mut delta)?)),
            _ => return Err(invalid("invalid Project increment segment")),
        };
        let len = u64::from_le_bytes(read(&mut delta)?);
        size = size
            .checked_add(len)
            .filter(|n| len != 0 && *n <= MAX_WIRE)
            .ok_or_else(|| invalid("Project increment target exceeds its byte budget"))?;
        if let Some(offset) = offset {
            if offset
                .checked_add(len)
                .is_none_or(|end| end > base.body_len)
            {
                return Err(invalid("Project increment copies outside the base body"));
            }
            base_file.seek(SeekFrom::Start(offset))?;
            copy(len, &mut base_file, &mut out)?;
            reused_segments += 1;
            reused_bytes += len;
        } else {
            copy(len, &mut delta, &mut out)?;
        }
    }
    verified_footer(delta)?;
    if out.hash.finalize() != target {
        return Err(invalid(
            "reconstructed Project backup differs from its exact target",
        ));
    }
    out.flush()?;
    drop(out);
    staging.as_file_mut().write_all(target.as_bytes())?;
    let checked = scan(staging.as_file_mut(), false)?;
    if checked.project != base.project || checked.body_len != size || checked.digest != target {
        return Err(invalid(
            "reconstructed Project backup does not match its declared identity",
        ));
    }
    persist(staging, into)?;
    Ok(receipt(&base, &checked, reused_segments, reused_bytes))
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
