//! Seeked frame reader for an explicitly marked archive. Callers must decide
//! which typed objects are required and apply native identity verification.
use super::{
    catalog::{Catalog, Location},
    extent::{Extent, ReadBudget, SectionSource, decode_extent},
};
use crate::{format::Kind, object::ObjectId};
use std::{
    fs::File,
    io::{self, Cursor, Read, Seek, SeekFrom},
    ops::Range,
    path::{Path, PathBuf},
};
use uuid::Uuid;

pub(super) const MAGIC: &[u8] = b"RAVEL-PROJECT-FAMILY\x01";
const TRAILER: usize = 24;
const MEMORY_FRAME: u64 = 4 << 20;

pub(super) struct Reader<S = File> {
    source: S,
    pub(super) catalog: Catalog,
    region: Range<u64>,
    limits: ReadBudget,
    read_encoded: u64,
    decode_start: u64,
    cached_frame: Option<(u32, Frame)>,
    scratch: PathBuf,
}

enum Frame {
    Memory(Vec<u8>),
    Scratch(File),
}

pub(super) struct Admission {
    pub(super) objects: usize,
    pub(super) encoded: u64,
    pub(super) decoded: u64,
    /// Catalog decode and every retained control allocation have an
    /// independent cap, regardless of an operator's payload budget.
    pub(super) directory: u64,
}

impl<S: SectionSource> Reader<S> {
    pub(super) fn open(file: S, scratch: &Path, admission: Admission) -> io::Result<Self> {
        Self::open_with_prefix(file, scratch, admission, false)
    }

    pub(super) fn open_with_prefix(
        mut file: S,
        scratch: &Path,
        admission: Admission,
        prefix_checked: bool,
    ) -> io::Result<Self> {
        let len = file.length()?;
        if len < (MAGIC.len() + TRAILER) as u64 {
            return Err(bad("family archive has no complete trailer"));
        }
        if !prefix_checked {
            let mut marker = [0; MAGIC.len()];
            read_range(&mut file, 0..MAGIC.len() as u64, &mut marker)?;
            if marker != MAGIC {
                return Err(bad("unsupported Project family archive"));
            }
        }
        let trailer = len
            .checked_sub(TRAILER as u64)
            .filter(|&n| n > MAGIC.len() as u64)
            .ok_or_else(|| bad("family archive has no complete trailer"))?;
        let mut footer = [0; TRAILER];
        read_range(&mut file, trailer..len, &mut footer)?;
        let mut footer = Cursor::new(footer);
        let directory = Extent {
            offset: read_u64(&mut footer)?,
            encoded: read_u64(&mut footer)?,
            decoded: read_u64(&mut footer)?,
        };
        let min = MAGIC.len() as u64;
        directory.check(min, trailer)?;
        if directory.offset + directory.encoded != trailer {
            return Err(bad("family archive directory does not end at trailer"));
        }
        let region = min..directory.offset;
        let control_bytes = (MAGIC.len() + TRAILER) as u64;
        let mut limits = ReadBudget {
            encoded_left: admission
                .encoded
                .checked_sub(control_bytes)
                .ok_or_else(|| bad("family archive header exceeds encoded byte budget"))?,
            decoded_left: admission.decoded,
        };
        if directory.decoded > admission.directory
            || directory.decoded > limits.decoded_left
            || directory.encoded > limits.encoded_left
        {
            return Err(bad("family archive directory exceeds metadata admission"));
        }
        let mut decoded = reserved(directory.decoded)?;
        decode_extent(
            &mut file,
            &mut decoded,
            directory,
            min..trailer,
            &mut limits,
        )?;
        let catalog = Catalog::read(&decoded, region.clone(), admission.objects)?;
        Ok(Self {
            source: file,
            catalog,
            region,
            limits,
            read_encoded: admission.encoded,
            decode_start: admission.decoded,
            cached_frame: None,
            scratch: scratch.to_owned(),
        })
    }

    pub(super) fn read_fixed(&mut self, limit: u64) -> io::Result<Vec<u8>> {
        let fixed = self.catalog.fixed;
        if fixed.decoded > limit || fixed.decoded > self.limits.decoded_left {
            return Err(bad("family archive fixed metadata exceeds admission"));
        }
        let mut body = reserved(fixed.decoded)?;
        decode_extent(
            &mut self.source,
            &mut body,
            fixed,
            self.region.clone(),
            &mut self.limits,
        )?;
        Ok(body)
    }

    pub(super) fn inventory(
        &mut self,
        max_rows: usize,
    ) -> io::Result<Vec<(Uuid, ObjectId, Location)>> {
        self.catalog
            .inventory(&mut self.source, &mut self.limits, max_rows)
    }

    pub(super) fn locate(&mut self, owner: Uuid, id: ObjectId) -> io::Result<Location> {
        self.catalog
            .locate(&mut self.source, &mut self.limits, owner, id)
    }

    pub(super) fn read_record<T>(
        &mut self,
        location: Location,
        id: ObjectId,
        use_body: impl FnOnce(&mut dyn Read, u64) -> io::Result<T>,
    ) -> io::Result<T> {
        if self.cached_frame.as_ref().map(|(i, _)| *i) != Some(location.frame) {
            let extent = *self
                .catalog
                .frames
                .get(location.frame as usize)
                .ok_or_else(|| bad("family frame is absent"))?;
            if extent.decoded > self.limits.decoded_left
                || extent.encoded > self.limits.encoded_left
            {
                return Err(bad("family frame exceeds remaining read admission"));
            }
            // Drop the former frame before allocating or spooling the next.
            self.cached_frame.take();
            let area = self.region.clone();
            let body = if extent.decoded <= MEMORY_FRAME {
                let mut data = reserved(extent.decoded)?;
                decode_extent(&mut self.source, &mut data, extent, area, &mut self.limits)?;
                Frame::Memory(data)
            } else {
                let mut disk = tempfile::tempfile_in(&self.scratch)?;
                decode_extent(&mut self.source, &mut disk, extent, area, &mut self.limits)?;
                Frame::Scratch(disk)
            };
            self.cached_frame = Some((location.frame, body));
        }
        let (_, body) = self.cached_frame.as_mut().expect("frame was decoded");
        match body {
            Frame::Memory(bytes) => {
                let mut read = Cursor::new(bytes);
                read.set_position(location.offset);
                read_typed(&mut read, location, id, use_body)
            }
            Frame::Scratch(file) => {
                file.seek(SeekFrom::Start(location.offset))?;
                read_typed(file, location, id, use_body)
            }
        }
    }

    pub(super) fn stream_frame(
        &mut self,
        index: usize,
        into: &mut impl std::io::Write,
    ) -> io::Result<()> {
        let extent = *self
            .catalog
            .frames
            .get(index)
            .ok_or_else(|| bad("family data frame is absent"))?;
        decode_extent(
            &mut self.source,
            into,
            extent,
            self.region.clone(),
            &mut self.limits,
        )
    }

    pub(super) fn work(&self) -> (u64, u64) {
        (
            self.read_encoded - self.limits.encoded_left,
            self.decode_start - self.limits.decoded_left,
        )
    }
}

fn read_typed<T>(
    input: &mut impl Read,
    location: Location,
    id: ObjectId,
    use_body: impl FnOnce(&mut dyn Read, u64) -> io::Result<T>,
) -> io::Result<T> {
    let mut row = [0; 41];
    input.read_exact(&mut row)?;
    let kind = Kind::try_from(row[32]).map_err(io::Error::other)?;
    let payload = u64::from_le_bytes(row[33..].try_into().expect("fixed-length native header"));
    if row[..32] != id.0 || kind != location.kind || payload != location.payload {
        return Err(bad(
            "selected archive record header disagrees with its typed index row",
        ));
    }
    let mut record = input.take(payload);
    let result = use_body(&mut record, payload)?;
    if record.limit() != 0 {
        return Err(bad("selected archive record body was not consumed"));
    }
    Ok(result)
}

fn read_range(
    source: &mut impl SectionSource,
    range: Range<u64>,
    out: &mut [u8],
) -> io::Result<()> {
    let mut body = source.section(range)?;
    body.read_exact(out)?;
    if body.read(&mut [0])? != 0 {
        return Err(bad("family archive control range is longer than expected"));
    }
    Ok(())
}

fn read_u64(from: &mut impl Read) -> io::Result<u64> {
    let mut data = [0u8; 8];
    from.read_exact(&mut data)?;
    Ok(u64::from_le_bytes(data))
}

fn reserved(bytes: u64) -> io::Result<Vec<u8>> {
    let mut result = Vec::new();
    result
        .try_reserve_exact(usize::try_from(bytes).map_err(io::Error::other)?)
        .map_err(io::Error::other)?;
    Ok(result)
}

fn bad(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
