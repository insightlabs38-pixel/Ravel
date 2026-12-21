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

/// Verify a pinned offsite archive through exact ranges without a private
/// copy of the encoded input. Raw and compact archives stream directly;
/// only family-framed archives need a bounded canonical reassembly spool.
#[cfg(feature = "s3")]
pub(crate) fn check_remote_archive(
    mut source: impl super::extent::SectionSource,
    scratch: &Path,
    expected: (uuid::Uuid, crate::object::ObjectId),
    archive: ProjectArchiveBudget,
    metadata_budget: Option<u64>,
) -> io::Result<(crate::project_exchange::ProjectArchiveStreamCheck, u64)> {
    use super::reader::MAGIC;
    use crate::bundle::compact::Input;
    use std::io::Read;

    let mut prefix = [0; MAGIC.len()];
    let length = source.length()?;
    let prefix_end = prefix.len() as u64;
    if length <= prefix_end {
        return Err(crate::project_exchange::invalid(
            "offsite archive prefix is incomplete",
        ));
    }
    source.section(0..prefix_end)?.read_exact(&mut prefix)?;
    if prefix != MAGIC {
        let body = std::io::Cursor::new(prefix).chain(source.section(prefix_end..length)?);
        let input = Input::from_stream(body, archive.compact_limits(archive.objects()?)?)?;
        let checked = crate::project_exchange::check_project_canonical_stream(
            input,
            archive,
            metadata_budget,
            Some(expected),
        )?;
        return Ok((checked, 0));
    }

    let budget = FamilyFrameBudget {
        archive,
        reassembly_metadata: Some(
            metadata_budget.unwrap_or(crate::bundle::stream_verify::DEFAULT_METADATA_BUDGET),
        ),
        ..Default::default()
    };
    let (admission, native_bytes, rows) = budget.limits()?;
    let mut reader = Reader::open_with_prefix(source, scratch, admission, true)?;
    let mut staged = tempfile::tempfile_in(scratch)?;
    let result = super::rebuild::rebuild_pinned(
        &mut reader,
        &mut staged,
        rows,
        native_bytes,
        Some(expected),
    )?;
    drop(reader);
    staged.rewind()?;
    let proof = crate::project_exchange::check_project_canonical_stream(
        std::io::BufReader::new(staged),
        archive,
        metadata_budget,
        Some(expected),
    )?;
    Ok((proof, result.native_bytes))
}
