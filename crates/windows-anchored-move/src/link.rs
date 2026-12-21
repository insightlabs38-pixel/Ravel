//! Inspect an explicitly named relative NTFS symbolic link without opening its target.
use super::{FILE_ATTRIBUTE_REPARSE_POINT, FILE_READ_ATTRIBUTES, open_anchored_leaf};
use std::{
    ffi::c_void,
    fs::File,
    io,
    os::windows::{
        fs::MetadataExt,
        io::{AsRawHandle, RawHandle},
    },
    ptr::null_mut,
};

const FSCTL_GET_REPARSE_POINT: u32 = 0x0009_00a8;
const IO_REPARSE_TAG_SYMLINK: u32 = 0xa000_000c;
const SYMLINK_FLAG_RELATIVE: u32 = 1;
const MAX_REPARSE_BUFFER: usize = 16 * 1024;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn DeviceIoControl(
        handle: RawHandle,
        control: u32,
        input: *mut c_void,
        input_length: u32,
        output: *mut c_void,
        output_length: u32,
        returned: *mut u32,
        overlapped: *mut c_void,
    ) -> i32;
}

/// Return the still-open, no-follow leaf handle plus the exact relative UTF-8
/// target with native Windows separators mapped to the portable slash form.
/// Mount points, absolute targets, and other reparse tags are not recognized.
pub fn read_relative_symbolic_link(parent: &File, name: &str) -> io::Result<(File, String)> {
    let file = open_anchored_leaf(parent, name, FILE_READ_ATTRIBUTES)?;
    let info = file.metadata()?;
    if !info.file_type().is_symlink() || info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
    {
        return Err(unsupported("Windows leaf is not a symbolic link"));
    }
    let mut buffer = [0u8; MAX_REPARSE_BUFFER];
    let mut returned = 0u32;
    // SAFETY: the synchronous handle is open to the reparse record, not its
    // target. There is no input or overlapped operation. The output pointers
    // and bounds describe live initialized arrays and one DWORD.
    let ok = unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            FSCTL_GET_REPARSE_POINT,
            null_mut(),
            0,
            buffer.as_mut_ptr().cast(),
            buffer.len() as u32,
            &mut returned,
            null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let bytes = buffer.get(..returned as usize).ok_or_else(invalid)?;
    Ok((file, decode_relative_symlink(bytes)?))
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid Windows symbolic link record",
    )
}

fn unsupported(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, message)
}

fn decode_relative_symlink(bytes: &[u8]) -> io::Result<String> {
    let word = |offset| -> io::Result<u16> {
        bytes
            .get(offset..offset + 2)
            .and_then(|slice| <[u8; 2]>::try_from(slice).ok())
            .map(u16::from_le_bytes)
            .ok_or_else(invalid)
    };
    let long = |offset| -> io::Result<u32> {
        bytes
            .get(offset..offset + 4)
            .and_then(|slice| <[u8; 4]>::try_from(slice).ok())
            .map(u32::from_le_bytes)
            .ok_or_else(invalid)
    };
    if long(0)? != IO_REPARSE_TAG_SYMLINK {
        return Err(unsupported(
            "Windows junctions and other reparse targets are not portable links",
        ));
    }
    if 8 + usize::from(word(4)?) != bytes.len() {
        return Err(invalid());
    }
    if long(16)? != SYMLINK_FLAG_RELATIVE {
        return Err(unsupported("Windows symbolic link target is not relative"));
    }
    let payload = bytes.get(20..).ok_or_else(invalid)?;
    let decode = |offset: u16, len: u16| -> io::Result<String> {
        if offset % 2 != 0 || len % 2 != 0 || len == 0 || len > 8192 {
            return Err(invalid());
        }
        let start = usize::from(offset);
        let end = start + usize::from(len);
        let units = payload
            .get(start..end)
            .ok_or_else(invalid)?
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect::<Vec<_>>();
        let text = String::from_utf16(&units)
            .map_err(|_| invalid())?
            .replace('\\', "/");
        if text.starts_with('/') || text.contains([':', '\0']) || text.len() > 4096 {
            return Err(unsupported(
                "Windows link target is not portable relative text",
            ));
        }
        Ok(text)
    };
    let effective = decode(word(8)?, word(10)?)?;
    let print_at = word(12)?;
    let print_len = word(14)?;
    if print_len == 0 {
        if print_at % 2 != 0 || usize::from(print_at) > payload.len() {
            return Err(invalid());
        }
    } else if effective != decode(print_at, print_len)? {
        return Err(invalid());
    }
    Ok(effective)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_records_require_consistent_kind_lengths_and_text() {
        let text: Vec<_> = "..\\target.txt"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        let len = text.len() as u16;
        let mut record = Vec::new();
        record.extend(IO_REPARSE_TAG_SYMLINK.to_le_bytes());
        record.extend((12 + 2 * len).to_le_bytes());
        record.extend(0u16.to_le_bytes());
        record.extend(0u16.to_le_bytes());
        record.extend(len.to_le_bytes());
        record.extend(len.to_le_bytes());
        record.extend(len.to_le_bytes());
        record.extend(SYMLINK_FLAG_RELATIVE.to_le_bytes());
        record.extend(&text);
        record.extend(&text);
        assert_eq!(decode_relative_symlink(&record).unwrap(), "../target.txt");
        for size in 0..record.len() {
            assert!(decode_relative_symlink(&record[..size]).is_err());
        }
        let mut absolute = record.clone();
        absolute[16] = 0;
        assert_eq!(
            decode_relative_symlink(&absolute).unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );
        let mut invalid_offset = record.clone();
        invalid_offset[12] = 1;
        assert!(decode_relative_symlink(&invalid_offset).is_err());
        let mut no_print = record.clone();
        no_print[14] = 0;
        no_print[15] = 0;
        assert_eq!(decode_relative_symlink(&no_print).unwrap(), "../target.txt");
        let mut conflict = record.clone();
        conflict[20 + len as usize] = b'a';
        assert!(decode_relative_symlink(&conflict).is_err());
    }
}
