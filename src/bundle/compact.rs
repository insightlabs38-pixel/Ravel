//! A standard single Zstd frame wrapping an otherwise byte-identical bundle.
//! The native footer and object checks remain the authority.
use super::{MAGIC, MAX_BYTES, MAX_COUNT, invalid};
use std::{
    fs::File,
    io::{self, BufRead, BufReader, Chain, Cursor, Read, Seek, Write},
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

    pub(crate) fn with_header_budget(header: usize, budget: u64) -> io::Result<Self> {
        let native = budget
            .checked_add(MAX_COUNT as u64 * 41 + header as u64 + 128)
            .ok_or_else(|| invalid("compact bundle decoded byte budget overflow"))?;
        Self::with_wire_budget(native)
    }

    pub(crate) fn with_wire_budget(native: u64) -> io::Result<Self> {
        // Preserve bounded Zstd expansion headroom as the operator's plan grows.
        let encoded = native
            .checked_add(native / 256 + (16 << 20))
            .filter(|&encoded| encoded <= u64::MAX - PACKED.len() as u64)
            .ok_or_else(|| invalid("compact bundle encoded byte budget overflow"))?;
        Ok(Self { native, encoded })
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

type Prefixed<R> = Chain<Cursor<[u8; MAGIC.len()]>, R>;

pub(crate) enum Input<R = File> {
    Raw(R),
    Compact(Box<PackedInput<R>>),
}

impl Input<File> {
    pub(crate) fn open(mut file: File, limits: Limits) -> io::Result<Self> {
        let mut marker = [0; MAGIC.len()];
        file.read_exact(&mut marker)?;
        if &marker != PACKED {
            file.rewind()?;
            return Ok(Self::Raw(file));
        }
        check_stored(&file, limits)?;
        Self::compressed(file, limits)
    }

    pub(crate) fn from_stream<R: Read>(
        mut input: R,
        limits: Limits,
    ) -> io::Result<Input<Prefixed<R>>> {
        let mut marker = [0; MAGIC.len()];
        input.read_exact(&mut marker)?;
        let mut prefix = Cursor::new(marker);
        if &marker != PACKED {
            return Ok(Input::Raw(prefix.chain(input)));
        }
        prefix.set_position(MAGIC.len() as u64);
        Input::compressed(prefix.chain(input), limits)
    }
}

impl<R: Read> Input<R> {
    fn compressed(input: R, limits: Limits) -> io::Result<Self> {
        let limited = EncodedFile {
            file: input,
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

impl<R: Read> Read for Input<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Raw(file) => file.read(out),
            Self::Compact(input) => input.read(out),
        }
    }
}

pub(crate) struct PackedInput<R> {
    decoder: Option<zstd::stream::read::Decoder<'static, BufReader<EncodedFile<R>>>>,
    remaining: u64,
}

impl<R: Read> Read for PackedInput<R> {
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

struct EncodedFile<R> {
    file: R,
    remaining: u64,
}

impl<R: Read> Read for EncodedFile<R> {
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
    fn streaming_input_preserves_raw_prefix_and_rejects_extra_compact_data() {
        let body = [MAGIC, b"exact body"].concat();
        let mut result = Vec::new();
        Input::from_stream(body.as_slice(), REVISION)
            .unwrap()
            .read_to_end(&mut result)
            .unwrap();
        assert_eq!(result, body);

        let mut file = tempfile::tempfile().unwrap();
        let mut encoder = start(&mut file).unwrap();
        encoder.write_all(&body).unwrap();
        encoder.finish().unwrap();
        file.rewind().unwrap();
        let mut encoded = Vec::new();
        file.read_to_end(&mut encoded).unwrap();
        result.clear();
        Input::from_stream(encoded.as_slice(), REVISION)
            .unwrap()
            .read_to_end(&mut result)
            .unwrap();
        assert_eq!(result, body);
        encoded.push(0);
        assert!(
            Input::from_stream(encoded.as_slice(), REVISION)
                .unwrap()
                .read_to_end(&mut Vec::new())
                .is_err()
        );
    }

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
