//! Bounded ordered catalog. It maps exact owner/object identities to transport
//! extents and is never sufficient evidence for a pin or object body.
use super::extent::{Extent, ReadBudget, SectionSource, decode_extent};
use crate::{format::Kind, object::ObjectId};
use std::{
    io::{self, Cursor, Read, Write},
    ops::Range,
};
use uuid::Uuid;

const PAGE_ROWS: usize = 256;
const EXTENT_BYTES: usize = 24;
const KEY_BYTES: usize = 48;
const ROW_BYTES: usize = KEY_BYTES + 4 + 8 + 8 + 1;
const PAGE_BYTES: usize = PAGE_ROWS * ROW_BYTES;
const PAGE_REF_BYTES: usize = KEY_BYTES + EXTENT_BYTES;
const DIRECTORY_PREFIX: usize = EXTENT_BYTES + 8;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct Key([u8; KEY_BYTES]);

impl Key {
    fn split(self) -> (Uuid, ObjectId) {
        (
            Uuid::from_bytes(self.0[..16].try_into().expect("fixed owner ID")),
            ObjectId(self.0[16..].try_into().expect("fixed object ID")),
        )
    }

    fn new(owner: Uuid, id: ObjectId) -> Self {
        let mut key = [0; KEY_BYTES];
        key[..16].copy_from_slice(owner.as_bytes());
        key[16..].copy_from_slice(&id.0);
        Self(key)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Location {
    pub(super) frame: u32,
    /// Beginning of the canonical native object header inside the frame.
    pub(super) offset: u64,
    pub(super) payload: u64,
    pub(super) kind: Kind,
}

#[derive(Clone, Copy)]
struct PageRef {
    floor: Key,
    extent: Extent,
}

pub(super) struct Catalog {
    pub(super) fixed: Extent,
    pub(super) frames: Vec<Extent>,
    pages: Vec<PageRef>,
    region: Range<u64>,
    cached_page: Option<(usize, Vec<(Key, Location)>)>,
}

impl Catalog {
    /// Read an exact-length directory already decoded under its separate
    /// caller-configured budget. No count can claim more rows than are present.
    pub(super) fn read(
        directory: &[u8],
        region: Range<u64>,
        object_budget: usize,
    ) -> io::Result<Self> {
        let mut source = Cursor::new(directory);
        let fixed = read_extent(&mut source)?;
        let frames = read_u32(&mut source)? as usize;
        let pages = read_u32(&mut source)? as usize;
        let len = frames
            .checked_mul(EXTENT_BYTES)
            .and_then(|n| n.checked_add(DIRECTORY_PREFIX))
            .and_then(|n| n.checked_add(pages.checked_mul(PAGE_REF_BYTES)?))
            .ok_or_else(|| bad("family archive directory length overflow"))?;
        if len != directory.len()
            || frames == 0
            || pages == 0
            || frames > object_budget
            || pages > object_budget.div_ceil(PAGE_ROWS)
        {
            return Err(bad(
                "family archive directory counts exceed admitted bounds",
            ));
        }
        let mut next = region.start;
        let expect = |extent: Extent, next: &mut u64| -> io::Result<()> {
            extent.check(region.start, region.end)?;
            if *next != extent.offset {
                return Err(bad("family archive extents are not contiguous"));
            }
            *next = extent.offset + extent.encoded;
            Ok(())
        };
        expect(fixed, &mut next)?;
        let mut frame_rows = reserve(frames)?;
        for _ in 0..frames {
            let extent = read_extent(&mut source)?;
            expect(extent, &mut next)?;
            frame_rows.push(extent);
        }
        let mut page_rows: Vec<PageRef> = reserve(pages)?;
        for i in 0..pages {
            let floor = Key(read_array(&mut source)?);
            let extent = read_extent(&mut source)?;
            expect(extent, &mut next)?;
            if extent.decoded == 0
                || extent.decoded > PAGE_BYTES as u64
                || extent.decoded % ROW_BYTES as u64 != 0
                || (i + 1 < pages && extent.decoded != PAGE_BYTES as u64)
                || page_rows
                    .last()
                    .is_some_and(|previous| previous.floor >= floor)
            {
                return Err(bad(
                    "family archive catalog page bounds or order do not match",
                ));
            }
            let objects_through_page = i
                .checked_mul(PAGE_ROWS)
                .and_then(|n| n.checked_add((extent.decoded / ROW_BYTES as u64) as usize));
            if objects_through_page.is_none_or(|n| n > object_budget) {
                return Err(bad("family archive exceeds admitted object budget"));
            }
            page_rows.push(PageRef { floor, extent });
        }
        if next != region.end {
            return Err(bad("family archive extents do not fill their region"));
        }
        Ok(Self {
            fixed,
            frames: frame_rows,
            pages: page_rows,
            region,
            cached_page: None,
        })
    }

    pub(super) fn inventory(
        &mut self,
        file: &mut impl SectionSource,
        budget: &mut ReadBudget,
        max_rows: usize,
    ) -> io::Result<Vec<(Uuid, ObjectId, Location)>> {
        let row_count = self.pages.iter().try_fold(0usize, |count, page| {
            count
                .checked_add((page.extent.decoded / ROW_BYTES as u64) as usize)
                .filter(|&next| next <= max_rows)
                .ok_or_else(|| bad("family catalog exceeds whole recovery metadata budget"))
        })?;
        let mut result = reserve(row_count)?;
        for number in 0..self.pages.len() {
            let rows = self.open_page(file, budget, number)?;
            result.extend(rows.iter().map(|(key, location)| {
                let (owner, id) = key.split();
                (owner, id, *location)
            }));
        }
        Ok(result)
    }

    fn open_page(
        &mut self,
        file: &mut impl SectionSource,
        budget: &mut ReadBudget,
        number: usize,
    ) -> io::Result<&[(Key, Location)]> {
        if self.cached_page.as_ref().map(|(i, _)| *i) != Some(number) {
            let page = self.pages[number];
            let next = self.pages.get(number + 1).map(|p| p.floor);
            let mut decoded = reserve(page.extent.decoded as usize)?;
            decode_extent(file, &mut decoded, page.extent, self.region.clone(), budget)?;
            let rows = decode_rows(&decoded, page.floor, next, &self.frames)?;
            self.cached_page = Some((number, rows));
        }
        Ok(&self.cached_page.as_ref().expect("page was decoded").1)
    }

    pub(super) fn locate(
        &mut self,
        file: &mut impl SectionSource,
        budget: &mut ReadBudget,
        owner: Uuid,
        id: ObjectId,
    ) -> io::Result<Location> {
        let key = Key::new(owner, id);
        let page_number = self
            .pages
            .partition_point(|row| row.floor <= key)
            .checked_sub(1)
            .ok_or_else(|| bad("family archive has no catalog page for object"))?;
        let page = self.open_page(file, budget, page_number)?;
        let at = page
            .binary_search_by_key(&key, |(candidate, _)| *candidate)
            .map_err(|_| bad("family archive does not contain exact selected object"))?;
        Ok(page[at].1)
    }
}

fn decode_rows(
    plain: &[u8],
    floor: Key,
    next: Option<Key>,
    frames: &[Extent],
) -> io::Result<Vec<(Key, Location)>> {
    let mut input = Cursor::new(plain);
    let mut rows: Vec<(Key, Location)> = reserve(plain.len() / ROW_BYTES)?;
    while input.position() < plain.len() as u64 {
        let key = Key(read_array(&mut input)?);
        let frame = read_u32(&mut input)?;
        let offset = read_u64(&mut input)?;
        let payload = read_u64(&mut input)?;
        let kind = Kind::try_from(read_array::<1>(&mut input)?[0]).map_err(io::Error::other)?;
        if rows.is_empty() && key != floor
            || next.is_some_and(|upper| key >= upper)
            || rows.last().is_some_and(|(previous, _)| *previous >= key)
        {
            return Err(bad("family archive catalog does not match its key range"));
        }
        let decoded = frames
            .get(frame as usize)
            .map(|f| f.decoded)
            .ok_or_else(|| bad("family archive catalog refers to an absent data frame"))?;
        let end = offset.checked_add(41).and_then(|n| n.checked_add(payload));
        if end.is_none_or(|end| end > decoded) {
            return Err(bad("family archive catalog row exceeds its data frame"));
        }
        rows.push((
            key,
            Location {
                frame,
                offset,
                payload,
                kind,
            },
        ));
    }
    Ok(rows)
}

pub(super) fn append_row(
    out: &mut impl Write,
    owner: Uuid,
    id: ObjectId,
    location: Location,
) -> io::Result<()> {
    out.write_all(&Key::new(owner, id).0)?;
    out.write_all(&location.frame.to_le_bytes())?;
    out.write_all(&location.offset.to_le_bytes())?;
    out.write_all(&location.payload.to_le_bytes())?;
    out.write_all(&[location.kind as u8])
}

pub(super) fn append_extent(into: &mut impl Write, extent: Extent) -> io::Result<()> {
    into.write_all(&extent.offset.to_le_bytes())?;
    into.write_all(&extent.encoded.to_le_bytes())?;
    into.write_all(&extent.decoded.to_le_bytes())
}

fn read_extent(from: &mut impl Read) -> io::Result<Extent> {
    Ok(Extent {
        offset: read_u64(from)?,
        encoded: read_u64(from)?,
        decoded: read_u64(from)?,
    })
}

fn read_array<const N: usize>(from: &mut impl Read) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    from.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn read_u32(from: &mut impl Read) -> io::Result<u32> {
    Ok(u32::from_le_bytes(read_array(from)?))
}

fn read_u64(from: &mut impl Read) -> io::Result<u64> {
    Ok(u64::from_le_bytes(read_array(from)?))
}

fn reserve<T>(length: usize) -> io::Result<Vec<T>> {
    let mut list = Vec::new();
    list.try_reserve_exact(length).map_err(io::Error::other)?;
    Ok(list)
}

fn bad(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project_exchange::family_frames::extent::encode_extent;

    fn object(number: u16) -> ObjectId {
        let mut bytes = [0; 32];
        bytes[..2].copy_from_slice(&number.to_be_bytes());
        ObjectId(bytes)
    }

    struct Fixture {
        wire: Cursor<Vec<u8>>,
        directory: Vec<u8>,
        bounds: Range<u64>,
        owner: Uuid,
        second: Extent,
    }

    fn fixture() -> Fixture {
        let owner = Uuid::from_bytes([1; 16]);
        let mut wire = Cursor::new(Vec::new());
        wire.write_all(b"prefix").unwrap();
        let fixed = encode_extent(&mut wire, |out| out.write_all(b"header")).unwrap();
        let first_frame =
            encode_extent(&mut wire, |out| out.write_all(&[0; PAGE_ROWS * 41])).unwrap();
        let second_frame = encode_extent(&mut wire, |out| out.write_all(&[0; 3 * 41])).unwrap();
        let make_page = |at: &mut Cursor<Vec<u8>>, first, count: u16, frame| {
            let mut contents = Vec::new();
            for within in 0..count {
                append_row(
                    &mut contents,
                    owner,
                    object(first + within * 2),
                    Location {
                        frame,
                        offset: u64::from(within) * 41,
                        payload: 0,
                        kind: Kind::Blob,
                    },
                )
                .unwrap();
            }
            encode_extent(at, |out| out.write_all(&contents)).unwrap()
        };
        let first = make_page(&mut wire, 100, PAGE_ROWS as u16, 0);
        let second = make_page(&mut wire, 700, 3, 1);
        let mut directory = Vec::new();
        append_extent(&mut directory, fixed).unwrap();
        directory.extend_from_slice(&[2u32.to_le_bytes(), 2u32.to_le_bytes()].concat());
        append_extent(&mut directory, first_frame).unwrap();
        append_extent(&mut directory, second_frame).unwrap();
        for (number, extent) in [(100, first), (700, second)] {
            directory.extend_from_slice(&Key::new(owner, object(number)).0);
            append_extent(&mut directory, extent).unwrap();
        }
        let bounds = fixed.offset..wire.position();
        Fixture {
            wire,
            directory,
            bounds,
            owner,
            second,
        }
    }

    #[test]
    fn selection_of_later_owner_key_needs_only_its_page() {
        let Fixture {
            mut wire,
            directory,
            bounds,
            owner,
            second,
        } = fixture();
        let mut catalog = Catalog::read(&directory, bounds, PAGE_ROWS + 3).unwrap();
        let mut budget = ReadBudget {
            encoded_left: second.encoded,
            decoded_left: second.decoded,
        };
        let at = catalog
            .locate(&mut wire, &mut budget, owner, object(704))
            .unwrap();
        assert_eq!(at.frame, 1);
        assert_eq!(at.offset, 82);
        assert_eq!(at.kind, Kind::Blob);
        assert_eq!(budget.encoded_left, 0);
        assert!(
            catalog
                .locate(&mut wire, &mut budget, owner, object(703))
                .is_err()
        );
        assert!(
            catalog
                .locate(&mut wire, &mut budget, owner, object(700))
                .is_ok()
        );
        assert!(
            catalog
                .locate(&mut wire, &mut budget, owner, object(100))
                .is_err()
        );
    }

    #[test]
    fn checks_exact_directory_and_both_object_and_extent_admission() {
        let Fixture {
            directory, bounds, ..
        } = fixture();
        assert!(Catalog::read(&directory, bounds.clone(), PAGE_ROWS + 2).is_err());
        assert!(Catalog::read(&directory[..directory.len() - 1], bounds.clone(), 1000).is_err());
        assert!(Catalog::read(&directory, bounds.start..bounds.end + 1, 1000).is_err());
        assert!(Catalog::read(&directory, bounds.clone(), 1000).is_ok());
        let mut too_short = directory;
        too_short[DIRECTORY_PREFIX] ^= 1;
        assert!(Catalog::read(&too_short, bounds, 1000).is_err());
    }
}
