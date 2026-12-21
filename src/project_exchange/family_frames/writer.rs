//! Reframe canonical records in physical placement order without retaining
//! record bodies in RAM. Index rows still follow original exact identity order.
use super::{
    catalog::{Location, append_extent, append_row},
    extent::{Extent, encode_extent},
    reader::MAGIC,
};
use crate::{format::Kind, object::ObjectId};
use std::io::{self, Read, Seek, SeekFrom, Write};
use uuid::Uuid;

const PAGE_ROWS: usize = 256;
const HEADER_BYTES: u64 = 41;

pub(super) struct Record {
    pub(super) owner: Uuid,
    pub(super) id: ObjectId,
    pub(super) kind: Kind,
    /// Offset of the canonical header in the admitted original native archive.
    pub(super) source_at: u64,
    pub(super) size: u64,
    /// Layout hint only; never enters the resulting index.
    pub(super) family: Vec<u8>,
}

impl Record {
    fn wire_length(&self) -> io::Result<u64> {
        self.size
            .checked_add(HEADER_BYTES)
            .ok_or_else(|| bad("native record length overflow"))
    }
}

pub(super) struct Geometry {
    pub(super) stored_bytes: u64,
    pub(super) frames: usize,
    pub(super) pages: usize,
}

/// The fixed region carries the original canonical header, each owner
/// header, and exact native footer. Records must already be admitted and
/// sorted by owner and object ID. Output is provisional until independently
/// verified by the native reader.
pub(super) fn write_layout(
    raw: &mut (impl Read + Seek),
    into: &mut (impl Write + Seek),
    records: &[Record],
    fixed: &[u8],
    max_frame_target: u64,
) -> io::Result<Geometry> {
    if max_frame_target == 0
        || records.is_empty()
        || records.len() > u32::MAX as usize
        || records
            .windows(2)
            .any(|p| (p[0].owner, p[0].id) >= (p[1].owner, p[1].id))
        || into.stream_position()? != 0
    {
        return Err(bad(
            "family frame placement requires canonical exact records",
        ));
    }
    into.write_all(MAGIC)?;
    let fixed = encode_extent(into, |out| out.write_all(fixed))?;
    let mut order: Vec<_> = (0..records.len()).collect();
    order.sort_unstable_by_key(|&i| {
        let row = &records[i];
        (row.owner, row.kind as u8, row.family.as_slice(), row.id)
    });
    let mut positions = vec![(0u32, 0u64); records.len()];
    let mut frames = Vec::new();
    let mut start = 0;

    while start < order.len() {
        let mut size = 0u64;
        let mut end = start;
        let frame = u32::try_from(frames.len()).map_err(io::Error::other)?;
        for &i in &order[start..] {
            let len = records[i].wire_length()?;
            let next = size
                .checked_add(len)
                .ok_or_else(|| bad("frame target arithmetic overflow"))?;
            if end > start && next > max_frame_target {
                break;
            }
            positions[i] = (frame, size);
            size = next;
            end += 1;
            if size >= max_frame_target {
                break;
            }
        }
        let extent = encode_extent(into, |out| {
            for &i in &order[start..end] {
                let record = &records[i];
                raw.seek(SeekFrom::Start(record.source_at))?;
                let length = record.wire_length()?;
                if io::copy(&mut (&mut *raw).take(length), out)? != length {
                    return Err(bad("native source record was truncated during reframe"));
                }
            }
            Ok(())
        })?;
        if extent.decoded != size {
            return Err(bad(
                "family frame encoder did not preserve its input extent",
            ));
        }
        frames.push(extent);
        start = end;
    }

    let mut pages = Vec::new();
    for (page, positions) in records.chunks(PAGE_ROWS).zip(positions.chunks(PAGE_ROWS)) {
        let extent = encode_extent(into, |out| {
            // Build the small page sequentially, with no buffering of payloads.
            let mut row = Vec::with_capacity(69);
            for (record, &(frame, offset)) in page.iter().zip(positions) {
                row.clear();
                append_row(
                    &mut row,
                    record.owner,
                    record.id,
                    Location {
                        frame,
                        offset,
                        payload: record.size,
                        kind: record.kind,
                    },
                )?;
                out.write_all(&row)?;
            }
            Ok(())
        })?;
        pages.push((page[0].owner, page[0].id, extent));
    }

    let directory = encode_extent(into, |out| {
        let mut temp = Vec::with_capacity(24);
        append_extent(&mut temp, fixed)?;
        out.write_all(&temp)?;
        out.write_all(
            &u32::try_from(frames.len())
                .map_err(io::Error::other)?
                .to_le_bytes(),
        )?;
        out.write_all(
            &u32::try_from(pages.len())
                .map_err(io::Error::other)?
                .to_le_bytes(),
        )?;
        let write_extent =
            |out: &mut dyn Write, scratch: &mut Vec<u8>, extent: Extent| -> io::Result<()> {
                scratch.clear();
                append_extent(scratch, extent)?;
                out.write_all(scratch)
            };
        for &extent in &frames {
            write_extent(out, &mut temp, extent)?;
        }
        for &(owner, id, extent) in &pages {
            out.write_all(owner.as_bytes())?;
            out.write_all(&id.0)?;
            write_extent(out, &mut temp, extent)?;
        }
        Ok(())
    })?;
    append_extent(into, directory)?;
    Ok(Geometry {
        stored_bytes: into.stream_position()?,
        frames: frames.len(),
        pages: pages.len(),
    })
}

fn bad(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
