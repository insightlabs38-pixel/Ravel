//! Exact optional transport reuse for two explicitly selected offline reviews.
use super::{MAX_BYTES, META_LIMIT, invalid, read_frame};
use crate::{
    bundle::{HashReader, HashWriter, finish_archive},
    io::open_regular_nofollow,
};
use serde::Serialize;
use std::{
    fs::File,
    io::{self, BufReader, Read, Seek, SeekFrom, Write},
    path::Path,
};
use uuid::Uuid;

const MAGIC: &[u8] = b"RAVEL-DRAFT-DELTA\x01";
const MAX_FRAME: usize = META_LIMIT + super::MAGIC.len() + 4;
const MAX_ARCHIVE: u64 = MAX_BYTES + MAX_FRAME as u64 + 32;

#[derive(Debug, Serialize)]
pub struct ReviewDeltaReceipt {
    pub project: Uuid,
    pub snapshot: String,
    pub selection: String,
    pub borrowed_bytes: u64,
    pub literal_bytes: u64,
    pub target_bytes: u64,
    pub delta_bytes: u64,
}

#[derive(Clone, Copy)]
struct Section {
    offset: u64,
    bytes: u64,
    digest: blake3::Hash,
}

struct Layout {
    project: Uuid,
    snapshot: String,
    selection: String,
    length: u64,
    frame: Vec<u8>,
    checksum: blake3::Hash,
    sections: Vec<Section>,
}

fn bound(path: &Path, cap: u64) -> io::Result<(File, u64)> {
    let f = open_regular_nofollow(path)?;
    let len = f.metadata()?.len();
    if len > cap {
        return Err(invalid("offline review transport exceeds its file bound"));
    }
    Ok((f, len))
}

fn parse(f: &mut File, length: u64) -> io::Result<Layout> {
    f.rewind()?;
    let mut input = HashReader::new(BufReader::new(f));
    let (header, _, frame) = read_frame(&mut input, length)?;
    let mut offset = frame.len() as u64;
    let mut sections = Vec::with_capacity(header.members.len() + 1);
    for bytes in sizes(&header) {
        let mut hash = HashWriter::new(io::sink());
        stream(bytes, &mut input, &mut hash)?;
        sections.push(Section {
            offset,
            bytes,
            digest: hash.hash.finalize(),
        });
        offset += bytes;
    }
    let checksum = input.hash.finalize();
    finish_archive(input)?;
    Ok(Layout {
        project: header.project,
        snapshot: header.base,
        selection: header.selection,
        length,
        frame,
        checksum,
        sections,
    })
}

fn sizes(header: &super::Header) -> impl Iterator<Item = u64> + '_ {
    std::iter::once(header.base_bytes).chain(header.members.iter().map(|row| row.bytes))
}

fn stream(bytes: u64, from: &mut impl Read, into: &mut impl Write) -> io::Result<()> {
    if io::copy(&mut from.take(bytes), into)? != bytes {
        return Err(invalid("truncated offline review transport section"));
    }
    Ok(())
}

fn suffix(staging: tempfile::NamedTempFile, output: &Path) -> io::Result<()> {
    staging.as_file().sync_all()?;
    staging.persist_noclobber(output).map_err(|e| e.error)?;
    #[cfg(unix)]
    File::open(parent(output))?.sync_all()?;
    Ok(())
}

fn parent(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

fn take<const N: usize>(input: &mut impl Read) -> io::Result<[u8; N]> {
    let mut buf = [0; N];
    input.read_exact(&mut buf)?;
    Ok(buf)
}

/// Turn an exact standalone target into a smaller transport where possible.
/// Expanding still requires the independently supplied exact base.
pub fn create(base: &Path, target: &Path, output: &Path) -> io::Result<ReviewDeltaReceipt> {
    let (mut base, len) = bound(base, MAX_ARCHIVE)?;
    let stock = parse(&mut base, len)?;
    let (mut target, len) = bound(target, MAX_ARCHIVE)?;
    let next = parse(&mut target, len)?;
    if stock.project != next.project || stock.snapshot != next.snapshot {
        return Err(invalid(
            "offline review delta requires the same exact Project Snapshot",
        ));
    }
    let mut staging = tempfile::NamedTempFile::new_in(parent(output))?;
    let mut borrowed = 0;
    let mut literal = 0;
    let checksum = {
        let mut out = HashWriter::new(staging.as_file_mut());
        out.write_all(MAGIC)?;
        out.write_all(stock.checksum.as_bytes())?;
        out.write_all(next.checksum.as_bytes())?;
        out.write_all(&next.length.to_le_bytes())?;
        out.write_all(&next.frame)?;
        for part in &next.sections {
            if let Some(index) = stock
                .sections
                .iter()
                .position(|s| s.bytes == part.bytes && s.digest == part.digest)
            {
                out.write_all(&[1])?;
                out.write_all(&[u8::try_from(index).map_err(io::Error::other)?])?;
                borrowed += part.bytes;
            } else {
                out.write_all(&[0])?;
                target.seek(SeekFrom::Start(part.offset))?;
                let mut check = HashWriter::new(&mut out);
                stream(part.bytes, &mut target, &mut check)?;
                if check.hash.finalize() != part.digest {
                    return Err(invalid("offline review target changed during delta export"));
                }
                literal += part.bytes;
            }
        }
        out.hash.finalize()
    };
    staging.write_all(checksum.as_bytes())?;
    let delta_bytes = staging.as_file().metadata()?.len();
    if delta_bytes >= next.length {
        return Err(invalid(
            "offline review delta does not save bytes; use the standalone capsule",
        ));
    }
    suffix(staging, output)?;
    Ok(ReviewDeltaReceipt {
        project: next.project,
        snapshot: next.snapshot,
        selection: next.selection,
        borrowed_bytes: borrowed,
        literal_bytes: literal,
        target_bytes: next.length,
        delta_bytes,
    })
}

/// Reconstruct a byte-identical standalone capsule without opening any
/// repository. The usual offline review independently checks its native roots.
pub fn expand(base: &Path, delta: &Path, output: &Path) -> io::Result<ReviewDeltaReceipt> {
    let (mut base, len) = bound(base, MAX_ARCHIVE)?;
    let stock = parse(&mut base, len)?;
    let (delta, delta_bytes) = bound(delta, MAX_ARCHIVE)?;
    let mut input = HashReader::new(BufReader::new(delta));
    if take::<{ MAGIC.len() }>(&mut input)? != MAGIC
        || take::<32>(&mut input)? != *stock.checksum.as_bytes()
    {
        return Err(invalid("offline review delta format or exact base differs"));
    }
    let target_checksum = take::<32>(&mut input)?;
    let target_bytes = u64::from_le_bytes(take(&mut input)?);
    if target_bytes > MAX_ARCHIVE || delta_bytes >= target_bytes {
        return Err(invalid(
            "offline review delta target size is outside its bound",
        ));
    }
    let (header, _, frame) = read_frame(&mut input, target_bytes)?;
    if header.project != stock.project || header.base != stock.snapshot {
        return Err(invalid(
            "offline review delta target names a different Project Snapshot",
        ));
    }
    let mut staging = tempfile::NamedTempFile::new_in(parent(output))?;
    let mut borrowed = 0;
    let mut literal = 0;
    let checksum = {
        let mut out = HashWriter::new(staging.as_file_mut());
        out.write_all(&frame)?;
        for bytes in sizes(&header) {
            match take::<1>(&mut input)? {
                [0] => {
                    stream(bytes, &mut input, &mut out)?;
                    literal += bytes;
                }
                [1] => {
                    let [index] = take::<1>(&mut input)?;
                    let part = stock
                        .sections
                        .get(usize::from(index))
                        .filter(|s| s.bytes == bytes)
                        .ok_or_else(|| {
                            invalid("offline review delta borrowed a different section extent")
                        })?;
                    base.seek(SeekFrom::Start(part.offset))?;
                    stream(bytes, &mut base, &mut out)?;
                    borrowed += bytes;
                }
                _ => return Err(invalid("unknown offline review delta section")),
            }
        }
        out.hash.finalize()
    };
    finish_archive(input)?;
    if checksum.as_bytes() != &target_checksum {
        return Err(invalid("reconstructed offline review checksum differs"));
    }
    staging.write_all(&target_checksum)?;
    suffix(staging, output)?;
    Ok(ReviewDeltaReceipt {
        project: header.project,
        snapshot: header.base,
        selection: header.selection,
        borrowed_bytes: borrowed,
        literal_bytes: literal,
        target_bytes,
        delta_bytes,
    })
}
