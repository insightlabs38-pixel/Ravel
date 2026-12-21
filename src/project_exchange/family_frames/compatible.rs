//! Let the existing full native authorities consume the framed wrapper.
//! Reassembly is private and bounded; it never publishes ordinary archive
//! bytes, a repository, or a ref by itself.
use super::{
    commands::{DEFAULT_DIRECTORY, FamilyFrameBudget},
    reader::Reader,
    rebuild::rebuild,
    selection::is_family,
};
use crate::project_exchange::{MAX_HEADER, MAX_REPOSITORIES, ProjectArchiveBudget};
use std::{
    fs::File,
    io::{self, Seek},
    path::Path,
};

pub(in crate::project_exchange) fn open_native(
    mut file: File,
    scratch: &Path,
    archive: ProjectArchiveBudget,
) -> io::Result<File> {
    if !is_family(&mut file)? {
        return Ok(file);
    }
    let budget = FamilyFrameBudget {
        archive,
        ..Default::default()
    };
    let (admission, native_bytes, rows) = budget.limits()?;
    let mut reader = Reader::open(file, scratch, admission)?;
    let mut staged = tempfile::tempfile_in(scratch)?;
    rebuild(&mut reader, &mut staged, rows, native_bytes)?;
    staged.rewind()?;
    Ok(staged)
}

pub(in crate::project_exchange) fn inspect_prefix(file: File) -> io::Result<Vec<u8>> {
    let fixed = (MAX_HEADER + MAX_REPOSITORIES * 20 + 64) as u64;
    let (admission, _, _) = FamilyFrameBudget {
        directory_bytes: Some(DEFAULT_DIRECTORY),
        ..Default::default()
    }
    .limits()?;
    // Reading the encoded prefix does not create scratch or decode data
    // frames. The directory and prefix both retain their ordinary bounds.
    Reader::open(file, Path::new("."), admission)?.read_fixed(fixed)
}
