//! A standard single Zstd frame wrapping an otherwise byte-identical bundle.
//! The native footer and object checks remain the authority.
use super::{MAGIC, MAX_BYTES, MAX_COUNT, invalid};
use std::{
    fs::File,
    io::{self, BufRead, BufReader, Read, Seek, Write},
};

const PACKED: &[u8; MAGIC.len()] = b"RAVEL-BUNDLZ\x01";
#[derive(Clone, Copy)]
pub(crate) struct Limits {
    native: u64,
    encoded: u64,
}
impl Limits {
    pub(crate) const fn with_header(header: usize) -> Self {
        Self::with_native(MAX_BYTES + MAX_COUNT as u64 * 41 + header as u64 + 128)
    }

    pub(crate) const fn with_native(native: u64) -> Self {
        Self {
            native,
            encoded: native + (16 << 20),
        }
    }
}
pub(crate) const REVISION: Limits = Limits::with_header(0);
const WINDOW_LOG: u32 = 23;

pub(crate) fn start(
    file: &mut File,
) -> io::Result<zstd::stream::write::Encoder<'static, &mut File>> {
    file.write_all(PACKED)?;
    let mut output = zstd::stream::write::Encoder::new(file, 3)?;
    output.window_log(WINDOW_LOG)?;
    output.include_checksum(true)?;
    Ok(output)
}

pub(crate) fn check_stored(file: &File, limits: Limits) -> io::Result<()> {
    if file.metadata()?.len() > limits.encoded + PACKED.len() as u64 {
        return Err(invalid("compact bundle exceeds its encoded byte limit"));
    }
    Ok(())
}

pub(crate) enum Input {
    Raw(File),
    Compact(Box<PackedInput>),
}

impl Input {
    pub(crate) fn open(mut file: File, limits: Limits) -> io::Result<Self> {
        let mut marker = [0; MAGIC.len()];
        file.read_exact(&mut marker)?;
        if &marker != PACKED {
            file.rewind()?;
            return Ok(Self::Raw(file));
        }
        check_stored(&file, limits)?;
        let limited = EncodedFile {
            file,
            remaining: limits.encoded,
        };
        let mut decoder = zstd::stream::read::Decoder::new(limited)?.single_frame();
        decoder.window_log_max(WINDOW_LOG)?;
        Ok(Self::Compact(Box::new(PackedInput {
            decoder: Some(decoder),
            remaining: limits.native,
        })))
    }
}

impl Read for Input {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Raw(file) => file.read(out),
            Self::Compact(input) => input.read(out),
        }
    }
}

pub(crate) struct PackedInput {
    decoder: Option<zstd::stream::read::Decoder<'static, BufReader<EncodedFile>>>,
    remaining: u64,
}

impl Read for PackedInput {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() || self.decoder.is_none() {
            return Ok(0);
        }
        let decoder = self.decoder.as_mut().expect("checked decoder");
        let take = self.remaining.min(out.len() as u64) as usize;
        let n = if take == 0 {
            if decoder.read(&mut [0])? != 0 {
                return Err(invalid("compact bundle exceeds its decoded byte limit"));
            }
            0
        } else {
            decoder.read(&mut out[..take])?
        };
        self.remaining -= n as u64;
        if n == 0 {
            // Single-frame mode does not consume a second frame or stray
            // bytes. Check the returned buffered underlying stream as well.
            let mut encoded = self.decoder.take().expect("checked decoder").finish();
            if !encoded.fill_buf()?.is_empty() {
                return Err(invalid("compact bundle contains trailing encoded data"));
            }
        }
        Ok(n)
    }
}

struct EncodedFile {
    file: File,
    remaining: u64,
}

impl Read for EncodedFile {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        let take = self.remaining.min(out.len() as u64) as usize;
        if take == 0 {
            return match self.file.read(&mut [0])? {
                0 => Ok(0),
                _ => Err(invalid("compact bundle exceeds its encoded byte limit")),
            };
        }
        let n = self.file.read(&mut out[..take])?;
        self.remaining -= n as u64;
        Ok(n)
    }
}

#[cfg(test)]
mod limit_tests {
    use super::*;

    #[test]
    fn input_caps_refuse_excess_bytes_instead_of_inventing_eof() {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(b"ab").unwrap();
        file.rewind().unwrap();
        let mut limited = EncodedFile { file, remaining: 1 };
        let mut bytes = Vec::new();
        assert!(limited.read_to_end(&mut bytes).is_err());
        assert_eq!(bytes, b"a");

        let mut file = tempfile::tempfile().unwrap();
        let mut encoder = start(&mut file).unwrap();
        encoder.write_all(b"native body").unwrap();
        encoder.finish().unwrap();
        file.rewind().unwrap();
        let Input::Compact(mut input) = Input::open(file, REVISION).unwrap() else {
            panic!("expected compact input")
        };
        input.remaining = 4;
        let mut bytes = Vec::new();
        assert!(input.read_to_end(&mut bytes).is_err());
        assert_eq!(bytes, b"nati");
    }
}
