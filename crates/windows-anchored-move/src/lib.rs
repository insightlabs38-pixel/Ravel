//! The NT handle-relative no-replace primitive. No ambient paths are accepted.
#![cfg(windows)]

mod link;
pub use link::read_relative_symbolic_link;

use std::{
    ffi::c_void,
    fs::File,
    io,
    mem::{offset_of, size_of},
    os::windows::{
        fs::MetadataExt,
        io::{AsRawHandle, FromRawHandle, RawHandle},
    },
    ptr::{from_mut, null_mut},
};

const DELETE: u32 = 0x0001_0000;
const SYNCHRONIZE: u32 = 0x0010_0000;
const FILE_READ_ATTRIBUTES: u32 = 0x80;
const FILE_SHARE_ALL: u32 = 0x7;
const FILE_SYNCHRONOUS_IO_NONALERT: u32 = 0x20;
const FILE_OPEN_FOR_BACKUP_INTENT: u32 = 0x4000;
const FILE_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
const FILE_RENAME_INFORMATION: u32 = 10;

#[repr(C)]
struct UnicodeString {
    length: u16,
    maximum_length: u16,
    buffer: *const u16,
}

#[repr(C)]
struct ObjectAttributes {
    length: u32,
    root_directory: RawHandle,
    object_name: *const UnicodeString,
    attributes: u32,
    security_descriptor: *mut c_void,
    security_quality_of_service: *mut c_void,
}

#[repr(C)]
#[derive(Default)]
struct IoStatus {
    status_or_pointer: usize,
    information: usize,
}

#[repr(C)]
struct RenameHeader {
    replace_if_exists: u8,
    root_directory: RawHandle,
    file_name_length: u32,
    file_name: [u16; 1],
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtOpenFile(
        handle: *mut RawHandle,
        access: u32,
        attributes: *const ObjectAttributes,
        status: *mut IoStatus,
        sharing: u32,
        options: u32,
    ) -> i32;
    fn NtSetInformationFile(
        handle: RawHandle,
        status: *mut IoStatus,
        data: *mut c_void,
        length: u32,
        class: u32,
    ) -> i32;
    fn RtlNtStatusToDosError(status: i32) -> u32;
}

fn check_status(status: i32) -> io::Result<()> {
    if status == 0 {
        return Ok(());
    }
    // SAFETY: the operating system maps a numeric NTSTATUS; no memory is shared.
    let dos = unsafe { RtlNtStatusToDosError(status) };
    Err(io::Error::from_raw_os_error(dos as i32))
}

fn leaf(name: &str) -> io::Result<Vec<u16>> {
    if name.is_empty()
        || matches!(name, "." | "..")
        || name.contains(['/', '\\', ':', '\0', '<', '>', '"', '|', '?', '*'])
        || name.ends_with([' ', '.'])
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Windows move needs a single relative leaf",
        ));
    }
    if name.len() > usize::from(u16::MAX) / 2 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Windows move leaf needs too many UTF-16 bytes",
        ));
    }
    Ok(name.encode_utf16().collect())
}

fn ordinary_directory(parent: &File) -> io::Result<()> {
    let meta = parent.metadata()?;
    if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Windows move parent is not an ordinary directory",
        ));
    }
    Ok(())
}

fn open_anchored_leaf(parent: &File, name: &str, access: u32) -> io::Result<File> {
    ordinary_directory(parent)?;
    let units = leaf(name)?;
    let bytes = (units.len() * 2) as u16;
    let text = UnicodeString {
        length: bytes,
        maximum_length: bytes,
        buffer: units.as_ptr(),
    };
    let properties = ObjectAttributes {
        length: size_of::<ObjectAttributes>() as u32,
        root_directory: parent.as_raw_handle(),
        object_name: &text,
        attributes: 0,
        security_descriptor: null_mut(),
        security_quality_of_service: null_mut(),
    };
    let mut handle = null_mut();
    let mut io_status = IoStatus::default();
    // SAFETY: the parent and UTF-16 storage outlive this synchronous call,
    // and the ABI structures and output handle have initialized backing.
    let status = unsafe {
        NtOpenFile(
            &mut handle,
            access | SYNCHRONIZE,
            &properties,
            &mut io_status,
            FILE_SHARE_ALL,
            FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_FOR_BACKUP_INTENT | FILE_OPEN_REPARSE_POINT,
        )
    };
    check_status(status)?;
    // SAFETY: a successful open transferred ownership of a fresh handle.
    Ok(unsafe { File::from_raw_handle(handle) })
}

/// An opened regular file or directory without reparse semantics. The source
/// handle is never reopened by path for the eventual move.
pub struct MoveSource(File);

impl MoveSource {
    pub fn open(parent: &File, name: &str) -> io::Result<Self> {
        let file = open_anchored_leaf(parent, name, DELETE | FILE_READ_ATTRIBUTES)?;
        let meta = file.metadata()?;
        if !(meta.is_file() || meta.is_dir())
            || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Windows move source is not an ordinary file or directory",
            ));
        }
        Ok(Self(file))
    }

    pub fn file(&self) -> &File {
        &self.0
    }

    /// Move the opened entry without replacing any directory entry, including
    /// an existing case alias on a case-insensitive filesystem.
    pub fn move_no_replace(self, target_parent: &File, target_name: &str) -> io::Result<()> {
        ordinary_directory(target_parent)?;
        let units = leaf(target_name)?;
        let start = offset_of!(RenameHeader, file_name);
        let length = size_of::<RenameHeader>() + units.len() * 2;
        // Use native pointer alignment; a Vec<u8> would not guarantee it.
        let mut buffer = vec![0usize; length.div_ceil(size_of::<usize>())];
        let data = buffer.as_mut_ptr();
        let header = data.cast::<RenameHeader>();
        let mut io_status = IoStatus::default();
        // SAFETY: fields use the Windows ABI and do not overlap. The variable
        // name fits the allocation, and source/target handles and buffer stay
        // valid for the operation. NtOpenFile set synchronous nonalert mode.
        let status = unsafe {
            (*header).replace_if_exists = 0;
            (*header).root_directory = target_parent.as_raw_handle();
            (*header).file_name_length = (units.len() * 2) as u32;
            units
                .as_ptr()
                .copy_to_nonoverlapping(data.cast::<u8>().add(start).cast::<u16>(), units.len());
            NtSetInformationFile(
                self.0.as_raw_handle(),
                from_mut(&mut io_status),
                data.cast(),
                length as u32,
                FILE_RENAME_INFORMATION,
            )
        };
        check_status(status)
    }
}
