//! Explicit offline conversion. Existing archive commands retain their
//! existing storage and verification contracts.
use super::{
    plan::Plan,
    reader::{Admission, Reader},
    rebuild::{Receipt, rebuild},
    writer::write_layout,
};
use crate::project_exchange::{
    ProjectArchiveBudget, ProjectArchiveStreamCheck, check_project_archive_streamed, invalid,
};
use serde::Serialize;
#[cfg(unix)]
use std::fs::File;
use std::{
    io::{self, Seek, Write},
    path::Path,
};

pub(super) const DEFAULT_PLACEMENT_WORK_BYTES: u64 = 1 << 30;
pub(super) const DEFAULT_DIRECTORY: u64 = 16 << 20;
const DEFAULT_FRAME_TARGET: u64 = 4 << 20;
pub(super) const ROW_META: u64 = 160;

#[derive(Clone, Copy, Default)]
pub struct FamilyFrameBudget {
    pub archive: ProjectArchiveBudget,
    pub placement_work: Option<u64>,
    pub directory_bytes: Option<u64>,
    pub reassembly_metadata: Option<u64>,
}

impl FamilyFrameBudget {
    pub(super) fn limits(self) -> io::Result<(Admission, u64, usize)> {
        let objects = self.archive.objects()?;
        let native = self.archive.wire_limit(objects)?;
        let directory = self.directory_bytes.unwrap_or(DEFAULT_DIRECTORY);
        let decoded = native
            .checked_add((objects as u64) * 69)
            .and_then(|n| n.checked_add(directory))
            .ok_or_else(|| invalid("family archive decoded admission overflows"))?;
        let encoded = decoded
            .checked_add(decoded / 256)
            .and_then(|n| n.checked_add(16 << 20))
            .ok_or_else(|| invalid("family archive encoded admission overflows"))?;
        let rows = self
            .reassembly_metadata
            .map(|n| {
                usize::try_from(n / ROW_META)
                    .unwrap_or(usize::MAX)
                    .min(objects)
            })
            .unwrap_or(objects);
        Ok((
            Admission {
                objects,
                encoded,
                decoded,
                directory,
            },
            native,
            rows,
        ))
    }
}

#[derive(Debug, Serialize)]
pub struct ReframedProject {
    pub native: ProjectArchiveStreamCheck,
    pub native_bytes: u64,
    pub decoded_work: u64,
    pub encoded_read: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compressed: Option<ReframedGeometry>,
}

#[derive(Debug, Serialize)]
pub struct ReframedGeometry {
    pub stored_bytes: u64,
    pub frames: usize,
    pub catalog_pages: usize,
    pub labelled_objects: usize,
    pub tree_visits: usize,
}

pub fn frame_bundle(
    input: &Path,
    into: &Path,
    budget: FamilyFrameBudget,
) -> io::Result<ReframedProject> {
    let parent = parent(into);
    let (admission, native, rows) = budget.limits()?;
    let mut source = crate::io::open_regular_nofollow(input)?;
    let plan = Plan::read(
        &mut source,
        budget.archive,
        budget
            .placement_work
            .unwrap_or(DEFAULT_PLACEMENT_WORK_BYTES),
    )?;
    if plan.records.len() > rows {
        return Err(invalid(
            "family archive exceeds reassembly metadata allowance",
        ));
    }
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    let geometry = write_layout(
        &mut source,
        staged.as_file_mut(),
        &plan.records,
        &plan.fixed,
        DEFAULT_FRAME_TARGET,
    )?;
    let framed = ReframedGeometry {
        stored_bytes: geometry.stored_bytes,
        frames: geometry.frames,
        catalog_pages: geometry.pages,
        labelled_objects: plan.labelled_objects,
        tree_visits: plan.tree_visits,
    };
    let mut check = tempfile::NamedTempFile::new_in(parent)?;
    let mut reopened = staged.reopen()?;
    reopened.rewind()?;
    let mut reader = Reader::open(reopened, parent, admission)?;
    let receipt = rebuild(&mut reader, check.as_file_mut(), rows, native)?;
    check.as_file_mut().flush()?;
    let proof =
        check_project_archive_streamed(check.path(), budget.archive, budget.reassembly_metadata)?;
    if proof.archive.object_bytes != plan.payload_bytes || receipt.records != proof.archive.objects
    {
        return Err(invalid(
            "family archive reassembly disagrees with its planned inventory",
        ));
    }
    drop(reader);
    drop(check);
    publish(staged, into)?;
    Ok(result(proof, receipt, Some(framed)))
}

pub fn unframe_bundle(
    input: &Path,
    into: &Path,
    budget: FamilyFrameBudget,
) -> io::Result<ReframedProject> {
    let parent = parent(into);
    let (admission, native, rows) = budget.limits()?;
    let mut reader = Reader::open(crate::io::open_regular_nofollow(input)?, parent, admission)?;
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    let receipt = rebuild(&mut reader, staged.as_file_mut(), rows, native)?;
    staged.as_file_mut().flush()?;
    let proof =
        check_project_archive_streamed(staged.path(), budget.archive, budget.reassembly_metadata)?;
    if proof.archive.objects != receipt.records {
        return Err(invalid(
            "family archive inventory does not match verified native stream",
        ));
    }
    publish(staged, into)?;
    Ok(result(proof, receipt, None))
}

fn result(
    proof: ProjectArchiveStreamCheck,
    receipt: Receipt,
    compressed: Option<ReframedGeometry>,
) -> ReframedProject {
    ReframedProject {
        native: proof,
        native_bytes: receipt.native_bytes,
        decoded_work: receipt.decoded_work,
        encoded_read: receipt.encoded_read,
        compressed,
    }
}

pub(in crate::project_exchange) fn parent(out: &Path) -> &Path {
    out.parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

pub(super) fn publish(staged: tempfile::NamedTempFile, into: &Path) -> io::Result<()> {
    staged.as_file().sync_all()?;
    staged.persist_noclobber(into).map_err(|err| err.error)?;
    #[cfg(unix)]
    File::open(parent(into))?.sync_all()?;
    Ok(())
}
