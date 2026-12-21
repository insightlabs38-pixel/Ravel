//! Standard, independently compressed archive extents. This layer bounds
//! physical I/O and decoded bytes, but grants no authority over object IDs.
use std::{
    fs::File,
    io::{self, BufRead, BufReader, Cursor, Read, Seek, SeekFrom, Take, Write},
    ops::Range,
};

/// Supply precisely one bounded stored section, without reading unrelated
/// bodies. Implementations must validate their own transport boundaries.
pub(crate) trait SectionSource {
    type Body<'a>: Read
    where
        Self: 'a;

    fn length(&self) -> io::Result<u64>;
    fn section(&mut self, range: Range<u64>) -> io::Result<Self::Body<'_>>;
}

#[cfg(feature = "s3")]
impl<S: SectionSource> SectionSource for &mut S {
    type Body<'a>
        = S::Body<'a>
    where
        Self: 'a;
    fn length(&self) -> io::Result<u64> {
        (**self).length()
    }
    fn section(&mut self, range: Range<u64>) -> io::Result<Self::Body<'_>> {
        (**self).section(range)
    }
}

impl SectionSource for File {
    type Body<'a> = Take<&'a mut Self>;

    fn length(&self) -> io::Result<u64> {
        Ok(self.metadata()?.len())
    }

    fn section(&mut self, range: Range<u64>) -> io::Result<Self::Body<'_>> {
        self.seek(SeekFrom::Start(range.start))?;
        Ok(self.take(range.end - range.start))
    }
}

impl<T: AsRef<[u8]>> SectionSource for Cursor<T> {
    type Body<'a>
        = Take<&'a mut Self>
    where
        T: 'a;

    fn length(&self) -> io::Result<u64> {
        Ok(self.get_ref().as_ref().len() as u64)
    }

    fn section(&mut self, range: Range<u64>) -> io::Result<Self::Body<'_>> {
        self.seek(SeekFrom::Start(range.start))?;
        Ok(self.take(range.end - range.start))
    }
}

const WINDOW_LOG: u32 = 23;
const ENCODING_SLACK: u64 = 256 << 10;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Extent {
    pub(super) offset: u64,
    pub(super) encoded: u64,
    pub(super) decoded: u64,
}

impl Extent {
    /// Disk positions are absolute; control and data areas are disjoint.
    pub(super) fn check(self, start: u64, end: u64) -> io::Result<()> {
        let end_at = self
            .offset
            .checked_add(self.encoded)
            .ok_or_else(|| bad("family frame extent overflows archive position"))?;
        let reasonable_encoded = self
            .decoded
            .checked_add(self.decoded / 256)
            .and_then(|n| n.checked_add(ENCODING_SLACK))
            .ok_or_else(|| bad("family frame extent overflows its encoded bound"))?;
        if self.offset < start
            || end_at > end
            || self.encoded == 0
            || self.decoded == 0
            || self.encoded > reasonable_encoded
        {
            return Err(bad("family frame extent exceeds its physical bounds"));
        }
        Ok(())
    }
}

pub(super) struct ReadBudget {
    pub(super) encoded_left: u64,
    pub(super) decoded_left: u64,
}

impl ReadBudget {
    fn charge(&mut self, extent: Extent) -> io::Result<()> {
        let encoded_left = self
            .encoded_left
            .checked_sub(extent.encoded)
            .ok_or_else(|| bad("family frame exceeds remaining encoded byte budget"))?;
        let decoded_left = self
            .decoded_left
            .checked_sub(extent.decoded)
            .ok_or_else(|| bad("family frame exceeds remaining decoded byte budget"))?;
        self.encoded_left = encoded_left;
        self.decoded_left = decoded_left;
        Ok(())
    }
}

/// Read precisely one bounded standard Zstd frame. The output is private
/// provisional data until this function and the caller's typed checks succeed.
pub(super) fn decode_extent(
    archive: &mut impl SectionSource,
    output: &mut impl Write,
    extent: Extent,
    region: std::ops::Range<u64>,
    budget: &mut ReadBudget,
) -> io::Result<()> {
    extent.check(region.start, region.end)?;
    budget.charge(extent)?;
    let mut body = archive.section(extent.offset..extent.offset + extent.encoded)?;
    let stored = (&mut body).take(extent.encoded);
    let mut decoder =
        zstd::stream::read::Decoder::with_buffer(BufReader::new(stored))?.single_frame();
    decoder.window_log_max(WINDOW_LOG)?;
    let copied = io::copy(&mut (&mut decoder).take(extent.decoded), output)?;
    if copied != extent.decoded || decoder.read(&mut [0u8; 1])? != 0 {
        return Err(bad("family frame decoded length does not match its extent"));
    }
    let mut stored = decoder.finish();
    if !stored.fill_buf()?.is_empty()
        || stored.get_ref().limit() != 0
        || stored.get_mut().get_mut().read(&mut [0])? != 0
    {
        return Err(bad(
            "family frame did not consume exactly one encoded extent",
        ));
    }
    Ok(())
}

/// Emit one frame from a writer callback, returning physical accounting.
/// No proportional allocation is needed when the callback streams a record.
pub(super) fn encode_extent<W: Write + Seek>(
    into: &mut W,
    write: impl FnOnce(&mut dyn Write) -> io::Result<()>,
) -> io::Result<Extent> {
    let start = into.stream_position()?;
    let mut encoder = zstd::stream::write::Encoder::new(into, 3)?;
    encoder.window_log(WINDOW_LOG)?;
    encoder.include_checksum(true)?;
    let mut writer = CountedWrite {
        sink: &mut encoder,
        decoded: 0,
    };
    write(&mut writer)?;
    let decoded = writer.decoded;
    let sink = encoder.finish()?;
    let end = sink.stream_position()?;
    let extent = Extent {
        offset: start,
        encoded: end
            .checked_sub(start)
            .ok_or_else(|| bad("family frame output position went backward"))?,
        decoded,
    };
    extent.check(start, end)?;
    Ok(extent)
}

struct CountedWrite<'a, W> {
    sink: &'a mut W,
    decoded: u64,
}

impl<W: Write> Write for CountedWrite<'_, W> {
    fn write(&mut self, body: &[u8]) -> io::Result<usize> {
        let len = self.sink.write(body)?;
        self.decoded = self
            .decoded
            .checked_add(len as u64)
            .ok_or_else(|| bad("family frame output length overflow"))?;
        Ok(len)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.sink.flush()
    }
}

fn bad(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn exact(extent: Extent) -> ReadBudget {
        ReadBudget {
            encoded_left: extent.encoded,
            decoded_left: extent.decoded,
        }
    }

    #[test]
    fn independently_decodes_two_frames_with_exact_budgets() {
        let mut archive = Cursor::new(Vec::new());
        archive.write_all(b"prefix").unwrap();
        let left = encode_extent(&mut archive, |out| out.write_all(b"old")).unwrap();
        let right = encode_extent(&mut archive, |out| out.write_all(b"new")).unwrap();
        let data = left.offset..archive.position();
        let mut out = Vec::new();
        let mut balance = exact(right);
        decode_extent(&mut archive, &mut out, right, data.clone(), &mut balance).unwrap();
        assert_eq!(out, b"new");
        assert_eq!(balance.encoded_left, 0);
        assert_eq!(balance.decoded_left, 0);
        assert!(decode_extent(&mut archive, &mut out, left, data, &mut balance).is_err());
        assert_eq!(out, b"new");
    }

    #[test]
    fn streams_large_frame_through_fixed_destination_chunks() {
        let mut archive = tempfile::tempfile().unwrap();
        let body = [42u8; 8192];
        let repeated = 64 << 20;
        let extent = encode_extent(&mut archive, |out| {
            for _ in 0..repeated / body.len() {
                out.write_all(&body)?;
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(extent.decoded, repeated as u64);
        let mut balance = exact(extent);
        let mut file = tempfile::tempfile().unwrap();
        decode_extent(
            &mut archive,
            &mut file,
            extent,
            0..extent.encoded,
            &mut balance,
        )
        .unwrap();
        assert_eq!(file.metadata().unwrap().len(), extent.decoded);
        file.rewind().unwrap();
        let mut observed = [0; 8192];
        for _ in 0..repeated / body.len() {
            file.read_exact(&mut observed).unwrap();
            assert_eq!(observed, body);
        }
        assert_eq!(balance.decoded_left, 0);
    }

    #[test]
    fn refuses_wrong_extent_size_and_exhaustion_without_publishing() {
        let mut archive = Cursor::new(Vec::new());
        let extent = encode_extent(&mut archive, |out| out.write_all(b"expected bytes")).unwrap();
        let second = encode_extent(&mut archive, |out| out.write_all(b"second frame")).unwrap();
        let bounds = 0..archive.position();
        for bad in [
            Extent {
                decoded: extent.decoded - 1,
                ..extent
            },
            Extent {
                encoded: extent.encoded - 1,
                ..extent
            },
            Extent {
                encoded: extent.encoded + second.encoded,
                ..extent
            },
            Extent {
                offset: u64::MAX,
                ..extent
            },
        ] {
            assert!(
                decode_extent(
                    &mut archive,
                    &mut io::sink(),
                    bad,
                    bounds.clone(),
                    &mut exact(bad),
                )
                .is_err()
            );
        }
        let mut budget = exact(extent);
        budget.decoded_left -= 1;
        archive.set_position(second.offset);
        assert!(
            decode_extent(&mut archive, &mut io::sink(), extent, bounds, &mut budget,).is_err()
        );
        // Admission happens before either seeking or giving bytes to the sink.
        assert_eq!(archive.position(), second.offset);
        assert_eq!(budget.encoded_left, extent.encoded);
    }
}
