//! Optional operator-pinned range witnesses for existing repository parts.
//! No provider-supplied digest can establish the witness's authority.
use super::{project_bank::PartWriter, repository_segments::decode_part_ids, *};
use object_store::{GetOptions, GetRange};
use std::io::{Read, Write};

const WINDOW: u64 = 64 << 10;
const MAGIC: &[u8; 8] = b"RVSRNG01";
const HEADER: usize = 80;
const HASH: usize = 32;
const MAX_WITNESS: usize = HEADER + (MAX_TOTAL / WINDOW) as usize * HASH;

#[derive(Debug, Serialize)]
pub struct RepositoryRangeWitness {
    pub blob: String,
    pub layout: String,
    pub witness: String,
    pub blob_bytes: u64,
    pub witness_bytes: usize,
    pub window_bytes: u64,
}

pub struct RepositoryWitnessRead<'a> {
    pub blob: ObjectId,
    pub expect_layout: ObjectId,
    pub witness: &'a Path,
    pub expect_witness: ObjectId,
    pub offset: u64,
    pub length: u64,
    pub into: &'a Path,
    pub download_budget: Option<u64>,
}

fn window_count(bytes: u64) -> usize {
    bytes.div_ceil(WINDOW) as usize
}

fn witness_id(witness: &[u8]) -> ObjectId {
    let mut h = blake3::Hasher::new_derive_key("ravel s3 exact repository range witness v1");
    h.update(witness);
    ObjectId(*h.finalize().as_bytes())
}

impl S3Remote {
    /// Inspect the existing remote layout against complete, verified local bytes.
    /// Pin both receipt IDs independently of the subsequent provider.
    pub fn write_repository_range_witness(
        &self,
        source: &Repository,
        blob: ObjectId,
        into: &Path,
    ) -> io::Result<RepositoryRangeWitness> {
        let (descriptor, layout) = self.read_repository_layout(blob)?;
        let parts = decode_part_ids(descriptor.parts.iter().map(String::as_str))?;
        let mut next = parts.iter();
        let expected = HEADER + window_count(descriptor.bytes) * HASH;
        let mut witness = Vec::with_capacity(expected);
        witness.extend_from_slice(MAGIC);
        witness.extend_from_slice(&blob.0);
        witness.extend_from_slice(&layout.0);
        witness.extend_from_slice(&descriptor.bytes.to_le_bytes());
        let mut split = PartWriter::new(|data: Vec<u8>| {
            if next.next() != Some(&blob_id(&data)) {
                return Err(invalid("witness source and verified S3 layout disagree"));
            }
            for window in data.chunks(WINDOW as usize) {
                witness.extend_from_slice(&blob_id(window).0);
            }
            Ok(())
        });
        source
            .pool()
            .copy_blob_sized(blob, descriptor.bytes, &mut split)?;
        split.finish()?;
        if next.next().is_some() || witness.len() != expected {
            return Err(invalid("incomplete range witness"));
        }
        let id = witness_id(&witness);
        crate::io::publish_new(into, &witness)?;
        Ok(RepositoryRangeWitness {
            blob: blob.to_string(),
            layout: layout.to_string(),
            witness: id.to_string(),
            blob_bytes: descriptor.bytes,
            witness_bytes: expected,
            window_bytes: WINDOW,
        })
    }

    /// Select exact checked windows without reading unrelated bytes or
    /// falling back to a full transfer when a provider refuses Range.
    pub fn export_repository_witness_range(
        &self,
        read: RepositoryWitnessRead<'_>,
    ) -> io::Result<RepositoryBlobRange> {
        let RepositoryWitnessRead {
            blob,
            expect_layout,
            witness,
            expect_witness,
            offset,
            length,
            into,
            download_budget,
        } = read;
        match fs::symlink_metadata(into) {
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "range destination is occupied",
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let mut raw = Vec::new();
        crate::io::open_regular_nofollow(witness)?
            .take(MAX_WITNESS as u64 + 1)
            .read_to_end(&mut raw)?;
        if raw.len() < HEADER
            || raw.len() > MAX_WITNESS
            || !raw.starts_with(MAGIC)
            || raw[8..40] != blob.0
            || raw[40..72] != expect_layout.0
            || witness_id(&raw) != expect_witness
        {
            return Err(invalid(
                "range witness does not match the independently pinned IDs",
            ));
        }
        let bytes = u64::from_le_bytes(
            raw[72..HEADER]
                .try_into()
                .map_err(|_| invalid("missing witness length"))?,
        );
        if bytes > MAX_TOTAL || raw.len() != HEADER + window_count(bytes) * HASH {
            return Err(invalid("invalid witness length or window inventory"));
        }
        let end = offset
            .checked_add(length)
            .filter(|&end| length > 0 && end <= bytes)
            .ok_or_else(|| invalid("requested range is outside the exact Blob"))?;
        let start_checked = (offset / WINDOW) * WINDOW;
        let end_checked = (end.div_ceil(WINDOW) * WINDOW).min(bytes);
        let transfer = end_checked - start_checked;
        if transfer > download_budget.unwrap_or(MAX_OBJECT as u64) {
            return Err(invalid(
                "checked windows exceed the range download byte budget",
            ));
        }
        let (descriptor, layout) = self.read_repository_layout(blob)?;
        if layout != expect_layout || descriptor.bytes != bytes {
            return Err(invalid(
                "remote Blob differs from its pinned witness layout",
            ));
        }
        let parts = decode_part_ids(descriptor.parts.iter().map(String::as_str))?;
        let parent = into
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut staged = tempfile::NamedTempFile::new_in(parent)?;
        let mut fetched_parts = 0;
        let mut written = 0u64;
        let mut cursor = start_checked;
        while cursor < end_checked {
            let part = PART as u64;
            let file_offset = (cursor / part) * part;
            let part_bytes = (bytes - file_offset).min(part);
            let next = (file_offset + part_bytes).min(end_checked);
            let id = parts[(cursor / part) as usize];
            let checked = self.transport.get_bounded_range(
                &self.part_key(id)?,
                cursor - file_offset..next - file_offset,
                part_bytes,
            )?;
            fetched_parts += 1;
            for window in checked.chunks(WINDOW as usize) {
                let index = (cursor / WINDOW) as usize;
                let expected = HEADER + index * HASH;
                if raw[expected..expected + HASH] != blob_id(window).0 {
                    return Err(invalid(
                        "S3 range body differs from the pinned window digest",
                    ));
                }
                let next_window = cursor + window.len() as u64;
                let subset = &window[(cursor.max(offset) - cursor) as usize
                    ..(next_window.min(end) - cursor) as usize];
                staged.write_all(subset)?;
                written += subset.len() as u64;
                cursor = next_window;
            }
        }
        if written != length {
            return Err(invalid("verified witness range has the wrong length"));
        }
        staged.as_file().sync_all()?;
        staged
            .persist_noclobber(into)
            .map_err(|failure| failure.error)?;
        crate::io::sync_directory(parent)?;
        Ok(RepositoryBlobRange {
            blob: blob.to_string(),
            layout: layout.to_string(),
            offset,
            length,
            fetched_body_bytes: transfer,
            fetched_parts,
        })
    }
}

impl Transport {
    fn get_bounded_range(
        &self,
        key: &Key,
        range: std::ops::Range<u64>,
        object_bytes: u64,
    ) -> io::Result<Vec<u8>> {
        self.runtime.block_on(async {
            let response = self
                .store
                .get_opts(
                    key,
                    GetOptions {
                        range: Some(GetRange::Bounded(range.clone())),
                        ..Default::default()
                    },
                )
                .await
                .map_err(provider)?;
            if response.range != range || response.meta.size != object_bytes {
                return Err(invalid(
                    "provider did not return the exact requested part range",
                ));
            }
            let bytes = (range.end - range.start) as usize;
            let mut output = Vec::with_capacity(bytes);
            let mut stream = response.into_stream();
            while let Some(chunk) = stream.next().await {
                let chunk = chunk.map_err(provider)?;
                if chunk.len() > bytes - output.len() {
                    return Err(invalid("S3 range exceeds its declared exact length"));
                }
                output.extend_from_slice(&chunk);
            }
            if output.len() != bytes {
                return Err(invalid("S3 range is shorter than declared"));
            }
            Ok(output)
        })
    }
}
