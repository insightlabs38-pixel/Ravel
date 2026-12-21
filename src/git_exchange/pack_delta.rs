//! Apply ordinary Git pack delta instructions to a checked seekable base.
//! This module implements the public container format, not Git's delta
//! encoder. The caller binds both immutable Git object IDs and the exact
//! compressed entry extent.
use std::io::{self, Read, Seek, SeekFrom, Write};

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn byte(reader: &mut impl Read) -> io::Result<u8> {
    let mut one = [0];
    reader.read_exact(&mut one)?;
    Ok(one[0])
}

/// The two sizes at the start of a Git delta instruction stream.
pub(super) fn sizes(reader: &mut impl Read) -> io::Result<(u64, u64)> {
    fn size(reader: &mut impl Read) -> io::Result<u64> {
        let mut result = 0u64;
        for shift in (0..64).step_by(7) {
            let b = byte(reader)?;
            let bits = u64::from(b & 127);
            if shift == 63 && bits > 1 {
                return Err(invalid("Git delta size exceeds 64 bits"));
            }
            result |= bits << shift;
            if b & 128 == 0 {
                return Ok(result);
            }
        }
        Err(invalid("incomplete or overflowing Git delta size"))
    }
    Ok((size(reader)?, size(reader)?))
}

/// Consume the already-headerless instructions exactly once, writing
/// a bounded result. A zero command, out-of-range copy or trailing
/// instruction can never count as a successful reconstruction.
pub(super) fn apply(
    base: &mut (impl Read + Seek),
    base_bytes: u64,
    delta: &mut impl Read,
    result_bytes: u64,
    result: &mut impl Write,
) -> io::Result<()> {
    fn copy_bounded(
        reader: &mut impl Read,
        output: &mut impl Write,
        mut bytes: u64,
        buffer: &mut [u8],
    ) -> io::Result<()> {
        while bytes > 0 {
            let take = bytes.min(buffer.len() as u64) as usize;
            reader.read_exact(&mut buffer[..take])?;
            output.write_all(&buffer[..take])?;
            bytes -= take as u64;
        }
        Ok(())
    }

    let mut left = result_bytes;
    let mut buffer = [0; 32 << 10];
    while left > 0 {
        let command = byte(delta)?;
        if command == 0 {
            return Err(invalid("Git delta contains an invalid zero instruction"));
        }
        if command & 128 == 0 {
            let length = u64::from(command);
            left = left
                .checked_sub(length)
                .ok_or_else(|| invalid("Git delta literal exceeds its declared result"))?;
            copy_bounded(delta, result, length, &mut buffer)?;
            continue;
        }
        let mut offset = 0u64;
        for i in 0..4 {
            if command & (1 << i) != 0 {
                offset |= u64::from(byte(delta)?) << (i * 8);
            }
        }
        let mut length = 0u64;
        for i in 0..3 {
            if command & (1 << (4 + i)) != 0 {
                length |= u64::from(byte(delta)?) << (i * 8);
            }
        }
        if length == 0 {
            length = 1 << 16;
        }
        if offset
            .checked_add(length)
            .is_none_or(|end| end > base_bytes)
        {
            return Err(invalid("Git delta copy exceeds its selected base"));
        }
        left = left
            .checked_sub(length)
            .ok_or_else(|| invalid("Git delta copy exceeds its declared result"))?;
        if base.seek(SeekFrom::Start(offset))? != offset {
            return Err(invalid("Git delta failed to seek the exact base position"));
        }
        copy_bounded(base, result, length, &mut buffer)?;
    }
    if delta.read(&mut [0])? != 0 {
        return Err(invalid(
            "Git delta includes trailing instructions beyond its result",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn copy_and_literal_instructions_are_checked_at_exact_boundaries() {
        let mut raw = &[6, 7, 0x91, 1, 3, 3, b'x', b'y', b'z', 0x91, 5, 1][..];
        assert_eq!(sizes(&mut raw).unwrap(), (6, 7));
        let mut output = Vec::new();
        apply(&mut Cursor::new(b"abcdef"), 6, &mut raw, 7, &mut output).unwrap();
        assert_eq!(output, b"bcdxyzf");
        for instructions in [&[0][..], &[0x91, 5, 3], &[7, 1, 2], &[1, b'x', 1, b'y']] {
            let mut input = instructions;
            assert!(
                apply(
                    &mut Cursor::new(b"abcdef"),
                    6,
                    &mut input,
                    1,
                    &mut Vec::new()
                )
                .is_err()
            );
        }
        assert!(sizes(&mut &[0xff; 12][..]).is_err());
    }

    #[test]
    fn zero_encoded_copy_size_is_a_65536_byte_checked_transfer() {
        let source = vec![23; 1 << 16];
        let mut output = Vec::new();
        apply(
            &mut Cursor::new(&source),
            source.len() as u64,
            &mut &[0x80][..],
            source.len() as u64,
            &mut output,
        )
        .unwrap();
        assert_eq!(output, source);
        assert!(
            apply(
                &mut Cursor::new(&source),
                source.len() as u64 - 1,
                &mut &[0x80][..],
                source.len() as u64,
                &mut Vec::new()
            )
            .is_err()
        );
    }
}
