use super::{invalid, read};
use crate::object::{ObjectId, blob_id};
use std::io::{self, Read, Write};

pub(super) const COMPACT_MIN: u64 = 256;
pub(super) const COMPACT_MAX: u64 = 32 << 20;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PackEncoding {
    /// Original layout optimized for fast direct reads.
    Raw,
    /// Explicit cold interchange. Native loose storage is unchanged.
    Compact,
}

impl PackEncoding {
    pub(super) fn magic(self) -> &'static [u8; 8] {
        match self {
            Self::Raw => b"RVPK\0\x01\0\0",
            Self::Compact => b"RVPK\0\x02\0\0",
        }
    }

    pub(super) fn header_bytes(self) -> u64 {
        match self {
            Self::Raw => 40,
            Self::Compact => 49,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Frame {
    pub(super) id: ObjectId,
    pub(super) decoded: u64,
    pub(super) stored: u64,
    pub(super) compressed: bool,
}

impl Frame {
    pub(super) fn raw(id: ObjectId, len: u64) -> Self {
        Self {
            id,
            decoded: len,
            stored: len,
            compressed: false,
        }
    }

    pub(super) fn read(input: &mut impl Read, version: PackEncoding) -> io::Result<Self> {
        let id = ObjectId(read(input)?);
        let decoded = u64::from_le_bytes(read(input)?);
        if version == PackEncoding::Raw {
            return Ok(Self::raw(id, decoded));
        }
        let stored = u64::from_le_bytes(read(input)?);
        match read::<1>(input)?[0] {
            0 if stored == decoded => Ok(Self::raw(id, decoded)),
            1 if (COMPACT_MIN..=COMPACT_MAX).contains(&decoded)
                && stored > 0
                && stored < decoded =>
            {
                Ok(Self {
                    id,
                    decoded,
                    stored,
                    compressed: true,
                })
            }
            _ => invalid("invalid compact Blob pack frame length or codec"),
        }
    }

    pub(super) fn write(&self, out: &mut impl Write, version: PackEncoding) -> io::Result<()> {
        out.write_all(&self.id.0)?;
        out.write_all(&self.decoded.to_le_bytes())?;
        if version == PackEncoding::Compact {
            out.write_all(&self.stored.to_le_bytes())?;
            out.write_all(&[u8::from(self.compressed)])?;
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Decoder {
    source: Vec<u8>,
    target: Vec<u8>,
    decoder: Option<zstd::bulk::Decompressor<'static>>,
}

impl Decoder {
    pub(super) fn bytes<'a>(
        &'a mut self,
        input: &mut impl Read,
        frame: Frame,
    ) -> io::Result<&'a [u8]> {
        let stored = frame.stored as usize;
        let decoded = frame.decoded as usize;
        if self.source.len() < stored {
            self.source
                .try_reserve_exact(stored - self.source.len())
                .map_err(io::Error::other)?;
            self.source.resize(stored, 0);
        }
        let encoded = &mut self.source[..stored];
        input.read_exact(encoded)?;
        if !matches!(zstd::zstd_safe::find_frame_compressed_size(encoded), Ok(size) if size == stored)
            || !matches!(zstd::zstd_safe::get_frame_content_size(encoded), Ok(Some(n)) if n == frame.decoded)
        {
            return invalid("compact Blob requires one exact declared Zstd frame");
        }
        if self.decoder.is_none() {
            let mut decoder = zstd::bulk::Decompressor::new()?;
            decoder.window_log_max(25)?;
            self.decoder = Some(decoder);
        }
        if self.target.len() < decoded {
            self.target
                .try_reserve_exact(decoded - self.target.len())
                .map_err(io::Error::other)?;
            self.target.resize(decoded, 0);
        }
        let bytes = &mut self.target[..decoded];
        let decoder = self
            .decoder
            .as_mut()
            .ok_or_else(|| io::Error::other("no compact Blob decoder"))?;
        if decoder.decompress_to_buffer(encoded, bytes)? != decoded || blob_id(bytes) != frame.id {
            return invalid("Blob pack payload does not match its logical identity");
        }
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn framed(body: &[u8], compressed: &[u8]) -> Frame {
        Frame {
            id: blob_id(body),
            decoded: body.len() as u64,
            stored: compressed.len() as u64,
            compressed: true,
        }
    }

    #[test]
    fn verifies_one_bounded_frame_with_the_exact_decoded_size_and_identity() {
        let bytes = vec![71u8; 4096];
        let encoded = zstd::bulk::compress(&bytes, 1).unwrap();
        let good = framed(&bytes, &encoded);
        let mut decoder = Decoder::default();
        assert_eq!(decoder.bytes(&mut encoded.as_slice(), good).unwrap(), bytes);

        let mut followed = encoded.clone();
        followed.extend_from_slice(&encoded);
        assert!(
            decoder
                .bytes(&mut followed.as_slice(), framed(&bytes, &followed))
                .is_err()
        );
        let incorrect_size = Frame {
            decoded: good.decoded + 1,
            ..good
        };
        assert!(
            decoder
                .bytes(&mut encoded.as_slice(), incorrect_size)
                .is_err()
        );
        let incorrect_id = Frame {
            id: blob_id(b"different"),
            ..good
        };
        assert!(
            decoder
                .bytes(&mut encoded.as_slice(), incorrect_id)
                .is_err()
        );

        let mut invalid = Vec::new();
        Frame {
            decoded: COMPACT_MAX + 1,
            ..good
        }
        .write(&mut invalid, PackEncoding::Compact)
        .unwrap();
        assert!(Frame::read(&mut invalid.as_slice(), PackEncoding::Compact).is_err());
        assert!(
            decoder
                .bytes(&mut &encoded[..encoded.len() - 1], good)
                .is_err()
        );
        assert_eq!(decoder.bytes(&mut encoded.as_slice(), good).unwrap(), bytes);
    }
}
