//! Independent range reads are anchored to a layout digest obtained through
//! complete Blob verification, not simply to an object name supplied by S3.
use super::{
    project_bank::PartWriter,
    repository_segments::{SegmentOwner, SegmentReader, decode_part_ids},
    *,
};
use std::io::Write;

#[derive(Debug, Serialize)]
pub struct RepositoryBlobLayout {
    pub blob: String,
    pub layout: String,
    pub blob_bytes: u64,
    pub part_bytes: u64,
    pub parts: usize,
    pub verification: &'static str,
}

#[derive(Debug, Serialize)]
pub struct RepositoryBlobRange {
    pub blob: String,
    pub layout: String,
    pub offset: u64,
    pub length: u64,
    pub fetched_body_bytes: u64,
    pub fetched_parts: usize,
}

impl S3Remote {
    /// Bind the declared immutable part layout to the exact complete native
    /// Blob by verifying every part and then the reassembled Blob identity.
    pub fn verify_repository_blob_layout(
        &self,
        blob: ObjectId,
        download_budget: Option<u64>,
    ) -> io::Result<RepositoryBlobLayout> {
        let (descriptor, layout) = self.read_repository_layout(blob)?;
        if descriptor.bytes > download_budget.unwrap_or(MAX_SEGMENTED_BLOB) {
            return Err(invalid(
                "whole Blob exceeds the layout verification byte budget",
            ));
        }
        let parts = decode_part_ids(descriptor.parts.iter().map(String::as_str))?;
        let count = parts.len();
        let mut bytes =
            SegmentReader::new(self, parts, descriptor.bytes, SegmentOwner::Repository)?;
        let mut hash = crate::object::blob_hasher(descriptor.bytes);
        if io::copy(&mut bytes, &mut hash)? != descriptor.bytes
            || hash.finalize().as_bytes() != &blob.0
        {
            return Err(invalid(
                "complete segmented Blob differs from its native identity",
            ));
        }
        Ok(RepositoryBlobLayout {
            blob: blob.to_string(),
            layout: layout.to_string(),
            blob_bytes: descriptor.bytes,
            part_bytes: PART as u64,
            parts: count,
            verification: "complete_remote_blob",
        })
    }

    /// Prove the same layout from a verified exact local Blob, without reading
    /// any remote parts. This does not promise their current availability.
    pub fn verify_repository_layout_from_local(
        &self,
        repo: &Repository,
        blob: ObjectId,
    ) -> io::Result<RepositoryBlobLayout> {
        let (descriptor, layout) = self.read_repository_layout(blob)?;
        let parts = decode_part_ids(descriptor.parts.iter().map(String::as_str))?;
        let mut expected = parts.iter();
        let mut split = PartWriter::new(|data: Vec<u8>| {
            let part = blob_id(&data);
            if expected.next() != Some(&part) {
                return Err(invalid(
                    "remote segmented layout differs from the verified local Blob",
                ));
            }
            Ok(())
        });
        repo.pool()
            .copy_blob_sized(blob, descriptor.bytes, &mut split)?;
        split.finish()?;
        if expected.next().is_some() {
            return Err(invalid("remote segmented layout declares extra parts"));
        }
        Ok(RepositoryBlobLayout {
            blob: blob.to_string(),
            layout: layout.to_string(),
            blob_bytes: descriptor.bytes,
            part_bytes: PART as u64,
            parts: parts.len(),
            verification: "complete_local_blob",
        })
    }

    /// Export only the range under the caller's independently verified layout
    /// digest. The result does not claim to reverify the full Blob or a ref.
    pub fn export_repository_blob_range(
        &self,
        blob: ObjectId,
        expected_layout: ObjectId,
        offset: u64,
        length: u64,
        into: &Path,
        download_budget: Option<u64>,
    ) -> io::Result<RepositoryBlobRange> {
        match fs::symlink_metadata(into) {
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "range destination is occupied",
                ));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let (descriptor, layout) = self.read_repository_layout(blob)?;
        if layout != expected_layout {
            return Err(invalid(
                "remote segmented layout differs from the independently verified ID",
            ));
        }
        let end = offset
            .checked_add(length)
            .filter(|&end| length > 0 && end <= descriptor.bytes)
            .ok_or_else(|| invalid("requested range is outside the exact Blob"))?;
        let part = PART as u64;
        let first = offset / part;
        let last = (end - 1) / part;
        let covered_end = ((last + 1) * part).min(descriptor.bytes);
        let transfer = covered_end - first * part;
        if transfer > download_budget.unwrap_or(MAX_OBJECT as u64) {
            return Err(invalid(
                "complete touched parts exceed the range download byte budget",
            ));
        }
        let parts = decode_part_ids(descriptor.parts.iter().map(String::as_str))?;
        let selected = parts
            .get(first as usize..=last as usize)
            .ok_or_else(|| invalid("requested range does not match the verified part inventory"))?;
        let parent = into
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut staged = tempfile::NamedTempFile::new_in(parent)?;
        let mut written = 0u64;
        for (i, &id) in selected.iter().enumerate() {
            let start = (first + i as u64) * part;
            let limit = (start + part).min(descriptor.bytes);
            let verified =
                self.fetch_checked_part(id, (limit - start) as usize, SegmentOwner::Repository)?;
            let subset =
                &verified[(start.max(offset) - start) as usize..(limit.min(end) - start) as usize];
            staged.write_all(subset)?;
            written += subset.len() as u64;
        }
        if written != length {
            return Err(invalid("verified Blob range has the wrong length"));
        }
        staged.as_file().sync_all()?;
        staged
            .persist_noclobber(into)
            .map_err(|error| error.error)?;
        crate::io::sync_directory(parent)?;
        Ok(RepositoryBlobRange {
            blob: blob.to_string(),
            layout: layout.to_string(),
            offset,
            length,
            fetched_body_bytes: transfer,
            fetched_parts: selected.len(),
        })
    }
}
