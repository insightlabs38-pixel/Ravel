//! Explicit immutable transfer of a verified static Project release archive.
use super::{
    project_bank::PartWriter,
    repository_segments::{SegmentOwner, decode_part_ids},
    *,
};
use crate::release_archive::{
    ReleaseArchiveReceipt, ReleaseWireFile, WIRE_MANIFEST, copy_verified_wire_file, open_wire_file,
    read_wire_manifest, release_wire_layout, verify_static_generation_archive_with_artifact_budget,
};
use cap_std::{ambient_authority, fs::Dir};
use std::{collections::BTreeSet, io::Write};

const MAX_WIRE_DESCRIPTOR: usize = 8 << 20;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireRelease {
    schema: u8,
    manifest: String,
    files: Vec<Parts>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Parts {
    path: String,
    parts: Vec<String>,
}
#[derive(Debug, Serialize)]
pub struct ReleaseTransfer {
    pub archive: ReleaseArchiveReceipt,
    pub distinct_parts: usize,
    pub uploaded_bytes: u64,
    pub descriptor_new: bool,
}
fn wire_budget(files: &BTreeMap<String, ReleaseWireFile>) -> io::Result<()> {
    let mut bytes = 0;
    for file in files.values() {
        budget(&mut bytes, file.bytes)?;
    }
    Ok(())
}

impl S3Remote {
    fn release_archive_key(&self, id: ObjectId) -> io::Result<Key> {
        self.transport.key(&format!("release-archives/v1/{id}"))
    }

    pub fn push_static_release(&self, root: &Path, id: ObjectId) -> io::Result<ReleaseTransfer> {
        self.push_static_release_with_artifact_budget(root, id, None)
    }

    pub fn push_static_release_with_artifact_budget(
        &self,
        root: &Path,
        id: ObjectId,
        artifact_budget: Option<u64>,
    ) -> io::Result<ReleaseTransfer> {
        let archive = Dir::open_ambient_dir(root, ambient_authority())?;
        let manifest = read_wire_manifest(&archive)?;
        let layout = release_wire_layout(&manifest, id, artifact_budget)?;
        wire_budget(&layout)?;
        let receipt = verify_static_generation_archive_with_artifact_budget(
            root,
            Some(id),
            None,
            artifact_budget,
        )?;
        let key = self.release_archive_key(id)?;
        let reconcile = self.transport.get(&key, MAX_WIRE_DESCRIPTOR)?.is_some();
        if !reconcile {
            self.transport.require_conditional_puts()?;
        }
        let mut files = Vec::with_capacity(layout.len());
        let mut confirmed = BTreeSet::new();
        let mut uploaded = 0;
        for (path, size) in &layout {
            let mut parts = Vec::new();
            let mut writer = PartWriter::new(|data: Vec<u8>| {
                let id = blob_id(&data);
                if confirmed.insert(id) {
                    let (_, new) = self
                        .transport
                        .confirm_batch(vec![(self.part_key(id)?, data)], reconcile)?;
                    uploaded += new;
                }
                parts.push(id.to_string());
                Ok(())
            });
            copy_verified_wire_file(open_wire_file(&archive, path)?, &mut writer, size)?;
            writer.finish()?;
            files.push(Parts {
                path: path.clone(),
                parts,
            });
        }
        let raw = encode(&WireRelease {
            schema: 1,
            manifest,
            files,
        })?;
        if raw.len() > MAX_WIRE_DESCRIPTOR {
            return Err(invalid("remote release descriptor exceeds its bound"));
        }
        let (written, _) = self.transport.confirm_batch(vec![(key, raw)], reconcile)?;
        Ok(ReleaseTransfer {
            archive: receipt,
            distinct_parts: confirmed.len(),
            uploaded_bytes: uploaded,
            descriptor_new: written == 1,
        })
    }

    /// Restore and verify an entire capsule before making its directory visible.
    /// A remote capsule never registers a Runtime or grants authority.
    pub fn fetch_static_release(
        &self,
        id: ObjectId,
        into: &Path,
    ) -> io::Result<ReleaseArchiveReceipt> {
        self.fetch_static_release_with_artifact_budget(id, into, None)
    }

    pub fn fetch_static_release_with_artifact_budget(
        &self,
        id: ObjectId,
        into: &Path,
        artifact_budget: Option<u64>,
    ) -> io::Result<ReleaseArchiveReceipt> {
        if !cfg!(any(target_os = "linux", target_os = "macos", windows)) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "release transfer requires native no-replace publication",
            ));
        }
        let remote = self
            .transport
            .get(&self.release_archive_key(id)?, MAX_WIRE_DESCRIPTOR)?
            .ok_or_else(|| missing("remote release archive is unavailable"))?;
        let descriptor: WireRelease = decode(&remote.bytes)?;
        let layout = release_wire_layout(&descriptor.manifest, id, artifact_budget)?;
        wire_budget(&layout)?;
        if descriptor.schema != 1 || descriptor.files.len() != layout.len() {
            return Err(invalid("remote release file membership is invalid"));
        }
        // Validate the full inventory before any part is requested.
        let parts = layout
            .iter()
            .zip(&descriptor.files)
            .map(|((path, spec), entry)| {
                if path != &entry.path
                    || entry.parts.len() as u64 != spec.bytes.div_ceil(PART as u64)
                {
                    return Err(invalid(
                        "remote release part inventory differs from the verified manifest",
                    ));
                }
                decode_part_ids(entry.parts.iter().map(String::as_str))
            })
            .collect::<io::Result<Vec<_>>>()?;
        crate::bundle::restore_new(
            into,
            |private| {
                for ((path, spec), ids) in layout.iter().zip(parts) {
                    let dest = private.join(path);
                    fs::create_dir_all(
                        dest.parent()
                            .ok_or_else(|| invalid("release output parent missing"))?,
                    )?;
                    let mut file = fs::File::create_new(&dest)?;
                    let mut left = spec.bytes;
                    for part in ids {
                        let n = left.min(PART as u64) as usize;
                        let body = self.fetch_checked_part(part, n, SegmentOwner::Release)?;
                        file.write_all(&body)?;
                        left -= n as u64;
                    }
                    if spec.executable {
                        crate::restore::apply_mode(&file, crate::format::Mode::Executable)?;
                    }
                    file.sync_all()?;
                }
                crate::io::publish_new(
                    &private.join(WIRE_MANIFEST),
                    descriptor.manifest.as_bytes(),
                )?;
                let verified = verify_static_generation_archive_with_artifact_budget(
                    private,
                    Some(id),
                    None,
                    artifact_budget,
                )?;
                #[cfg(unix)]
                sync_output_dirs(private)?;
                Ok(verified)
            },
            || {},
        )
    }
}

#[cfg(unix)]
fn sync_output_dirs(at: &Path) -> io::Result<()> {
    for row in fs::read_dir(at)? {
        let row = row?;
        if row.file_type()?.is_dir() {
            sync_output_dirs(&row.path())?;
        }
    }
    fs::File::open(at)?.sync_all()
}
