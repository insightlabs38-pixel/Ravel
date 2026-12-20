//! Bounded physical observations, not reachability or reclamation evidence.
use super::{LoosePool, invalid, pack_catalog};
use cap_fs_ext::DirExt as _;
use cap_std::{ambient_authority, fs::Dir};
use serde::Serialize;
use std::io;

const MAX_ENTRIES: usize = 1_000_000;

#[derive(Debug, Serialize)]
pub struct BoundStorageObservation {
    pub scope: &'static str,
    pub advisory: bool,
    pub loose: LooseStorageObservation,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blob_packs: Option<pack_catalog::PackedInventory>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grouped_metadata: Option<GroupedMetadataObservation>,
}

#[derive(Debug, Serialize)]
pub struct LooseStorageObservation {
    pub ordinary_files: usize,
    pub file_bytes: u64,
    pub allocated_bytes: Option<u64>,
    pub other_entries: usize,
}

#[derive(Debug, Serialize)]
pub struct GroupedMetadataObservation {
    pub records: usize,
    pub file_bytes: u64,
    pub allocated_bytes: Option<u64>,
}

impl LoosePool {
    /// Observe the bound pool, which may belong to several repositories.
    /// No file is adopted or classified as expendable.
    pub fn observe_bound_storage(&self) -> io::Result<BoundStorageObservation> {
        let pool = Dir::open_ambient_dir(self.root(), ambient_authority())?;
        let objects = pool.open_dir_nofollow("objects")?;
        let grouped_metadata = self
            .metadata_pack
            .get()
            .map(|pack| pack.observe())
            .transpose()?;
        let loose = observe_loose(&objects, self.metadata_pack.get())?;
        let blob_packs = match pool.symlink_metadata("packs") {
            Ok(meta) if meta.is_dir() => {
                let packs = pool.open_dir_nofollow("packs")?;
                let (counts, _) = pack_catalog::inventory(
                    &packs,
                    &self.root().join("packs"),
                    false,
                    &Default::default(),
                )?;
                Some(counts)
            }
            Ok(_) => return invalid("bound Blob pack location is not an ordinary directory"),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        Ok(BoundStorageObservation {
            scope: "bound_object_pool",
            advisory: true,
            loose,
            blob_packs,
            grouped_metadata,
        })
    }
}

fn observe_loose(
    objects: &Dir,
    groups: Option<&super::metadata_pack::MetadataPacks>,
) -> io::Result<LooseStorageObservation> {
    let mut report = LooseStorageObservation {
        ordinary_files: 0,
        file_bytes: 0,
        allocated_bytes: cfg!(unix).then_some(0),
        other_entries: 0,
    };
    let mut examined = 0usize;
    let mut charge = || {
        examined += 1;
        if examined > MAX_ENTRIES {
            return invalid("bound storage observation exceeds its entry budget");
        }
        Ok(())
    };
    for shard in objects.entries()? {
        let shard = shard?;
        charge()?;
        let name = shard.file_name();
        if groups.is_some_and(|catalog| catalog.declared_name(&name)) {
            // The already-declared exact pack is measured from its anchored handle.
            continue;
        }
        if !name.to_str().is_some_and(|s| lower_hex(s, 2)) || !shard.file_type()?.is_dir() {
            report.other_entries += 1;
            continue;
        }
        let dir = match objects.open_dir_nofollow(&name) {
            Ok(dir) => dir,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                report.other_entries += 1;
                continue;
            }
            Err(e) => return Err(e),
        };
        for object in dir.entries()? {
            let object = object?;
            charge()?;
            let name = object.file_name();
            if !name.to_str().is_some_and(|s| lower_hex(s, 62)) {
                report.other_entries += 1;
                continue;
            }
            let meta = match dir.symlink_metadata(name) {
                Ok(meta) if meta.is_file() => meta,
                Ok(_) => {
                    report.other_entries += 1;
                    continue;
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    report.other_entries += 1;
                    continue;
                }
                Err(e) => return Err(e),
            };
            report.ordinary_files += 1;
            report.file_bytes = report
                .file_bytes
                .checked_add(meta.len())
                .ok_or_else(|| io::Error::other("loose-file byte count overflow"))?;
            #[cfg(unix)]
            {
                use cap_std::fs::MetadataExt;
                report.allocated_bytes = report
                    .allocated_bytes
                    .and_then(|sum| sum.checked_add(meta.blocks().checked_mul(512)?));
            }
        }
    }
    Ok(report)
}

fn lower_hex(name: &str, width: usize) -> bool {
    name.len() == width
        && name
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
