//! Recompose the original canonical byte stream from independently indexed
//! frames. The caller must still use the native verifier to approve it.
use super::{catalog::Location, extent::SectionSource, reader::Reader};
use crate::{
    object::ObjectId,
    project_exchange::{MAX_HEADER, MAX_REPOSITORIES, invalid, parse_archive_prefix, read},
};
use std::io::{self, Cursor, Seek, SeekFrom, Write};
use uuid::Uuid;

const RECORD: u64 = 41;
const FOOTER: u64 = 32;
const MAX_FIXED: u64 = (MAX_HEADER + MAX_REPOSITORIES * 20 + 64) as u64;

pub(super) struct Receipt {
    pub(super) native_bytes: u64,
    pub(super) records: usize,
    pub(super) encoded_read: u64,
    pub(super) decoded_work: u64,
}

struct Target {
    record: ObjectId,
    location: Location,
    output_offset: u64,
}

pub(super) fn rebuild(
    framed: &mut Reader<impl SectionSource>,
    into: &mut (impl Seek + Write),
    max_rows: usize,
    native_limit: u64,
) -> io::Result<Receipt> {
    rebuild_pinned(framed, into, max_rows, native_limit, None)
}

pub(super) fn rebuild_pinned(
    framed: &mut Reader<impl SectionSource>,
    into: &mut (impl Seek + Write),
    max_rows: usize,
    native_limit: u64,
    expected: Option<(Uuid, ObjectId)>,
) -> io::Result<Receipt> {
    let fixed = framed.read_fixed(MAX_FIXED)?;
    let mut header = Cursor::new(&fixed);
    let (selection, _) = parse_archive_prefix(&mut header, None)?;
    if let Some((project, snapshot)) = expected {
        if selection.project != project || selection.head()?.id != snapshot {
            return Err(invalid(
                "offsite archive does not match the exact Project and Snapshot",
            ));
        }
    }
    let prefix_end = header.position();
    let native_groups = selection.roots()?;
    let mut inventory = framed.inventory(max_rows)?.into_iter();
    let mut targets = Vec::new();
    targets
        .try_reserve_exact(inventory.len())
        .map_err(io::Error::other)?;
    let mut position = prefix_end;
    into.rewind()?;
    into.write_all(&fixed[..prefix_end as usize])?;
    for (owner, _) in native_groups {
        let owner_header: [u8; 20] = read(&mut header)?;
        if owner_header[..16] != *owner.as_bytes() {
            return Err(invalid(
                "family archive owner headers do not match native prefix",
            ));
        }
        let count = u32::from_le_bytes(owner_header[16..].try_into().expect("fixed owner count"));
        if count == 0 || count as usize > inventory.len() {
            return Err(invalid("family archive lacks complete owner inventory"));
        }
        into.seek(SeekFrom::Start(position))?;
        into.write_all(&owner_header)?;
        position = advance(position, 20, native_limit)?;
        for _ in 0..count {
            let (catalog_owner, id, location) = inventory.next().expect("checked owner count");
            validate_owner(catalog_owner, owner)?;
            targets.push(Target {
                record: id,
                location,
                output_offset: position,
            });
            position = advance(position, RECORD, native_limit)?;
            position = advance(position, location.payload, native_limit)?;
        }
    }
    if inventory.next().is_some() || header.position() + FOOTER != fixed.len() as u64 {
        return Err(invalid(
            "family archive has extra owner records or fixed data",
        ));
    }
    let native_bytes = advance(position, FOOTER, native_limit)?;
    into.seek(SeekFrom::Start(position))?;
    into.write_all(&fixed[header.position() as usize..])?;
    targets.sort_unstable_by_key(|r| (r.location.frame, r.location.offset));
    let mut row = 0;
    for frame in 0..framed.catalog.frames.len() {
        let start = row;
        let mut frame_at = 0;
        let decoded = framed.catalog.frames[frame].decoded;
        while row < targets.len() && targets[row].location.frame as usize == frame {
            let location = targets[row].location;
            if location.offset != frame_at {
                return Err(invalid(
                    "family archive frame records overlap or leave gaps",
                ));
            }
            frame_at = advance(frame_at, RECORD, decoded)?;
            frame_at = advance(frame_at, location.payload, decoded)?;
            row += 1;
        }
        if row == start || frame_at != decoded {
            return Err(invalid(
                "family archive contains an incomplete or unindexed data frame",
            ));
        }
        let mut split = ReassemblySink {
            into,
            rows: &targets[start..row],
            row: 0,
            within: 0,
            header: [0; RECORD as usize],
        };
        framed.stream_frame(frame, &mut split)?;
        if split.row != split.rows.len() || split.within != 0 {
            return Err(invalid(
                "family archive reconstruction did not finish every row",
            ));
        }
    }
    if row != targets.len() {
        return Err(invalid(
            "family archive inventory refers outside its physical frames",
        ));
    }
    let (encoded_read, decoded_work) = framed.work();
    Ok(Receipt {
        native_bytes,
        records: targets.len(),
        encoded_read,
        decoded_work,
    })
}

/// Split a physical frame directly into exact native record output extents.
/// Only the fixed-size row header is buffered here, even for a multi-GiB Blob.
struct ReassemblySink<'a, W> {
    into: &'a mut W,
    rows: &'a [Target],
    row: usize,
    within: u64,
    header: [u8; RECORD as usize],
}

impl<W: Write + Seek> Write for ReassemblySink<'_, W> {
    fn write(&mut self, source: &[u8]) -> io::Result<usize> {
        let mut body = source;
        while !body.is_empty() {
            let row = self
                .rows
                .get(self.row)
                .ok_or_else(|| invalid("family archive contains unindexed decoded bytes"))?;
            if self.within < RECORD {
                let length = (RECORD - self.within).min(body.len() as u64) as usize;
                let start = self.within as usize;
                self.header[start..start + length].copy_from_slice(&body[..length]);
                body = &body[length..];
                self.within += length as u64;
                if self.within != RECORD {
                    continue;
                }
                if self.header[..32] != row.record.0
                    || self.header[32] != row.location.kind as u8
                    || self.header[33..] != row.location.payload.to_le_bytes()
                {
                    return Err(invalid(
                        "family archive data frame header differs from its native index row",
                    ));
                }
                self.into.seek(SeekFrom::Start(row.output_offset))?;
                self.into.write_all(&self.header)?;
            }
            let end = RECORD + row.location.payload;
            let write = (end - self.within).min(body.len() as u64) as usize;
            self.into.write_all(&body[..write])?;
            body = &body[write..];
            self.within += write as u64;
            if self.within == end {
                self.row += 1;
                self.within = 0;
            }
        }
        Ok(source.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.into.flush()
    }
}

fn validate_owner(catalog_owner: Uuid, expected: Uuid) -> io::Result<()> {
    if catalog_owner != expected {
        return Err(invalid(
            "family archive catalog rows belong to an unexpected owner",
        ));
    }
    Ok(())
}

fn advance(at: u64, more: u64, limit: u64) -> io::Result<u64> {
    at.checked_add(more)
        .filter(|&end| end <= limit)
        .ok_or_else(|| invalid("family archive reconstruction exceeds the admitted bytes"))
}
