//! Versioned immutable release bodies addressed independently of paths/modes.
use super::*;
#[cfg(test)]
use crate::artifacts::ArtifactEntry;

pub(super) fn inventory(artifacts: &[Artifact]) -> io::Result<BTreeMap<ObjectId, u64>> {
    let mut bodies = BTreeMap::new();
    for entry in artifacts.iter().flat_map(|artifact| &artifact.entries) {
        let id: ObjectId = entry.blob.parse().map_err(io::Error::other)?;
        if bodies
            .insert(id, entry.bytes)
            .is_some_and(|prior| prior != entry.bytes)
        {
            return invalid("release body has conflicting size declarations");
        }
    }
    Ok(bodies)
}

pub(super) fn install(store: &RunStore, stage: &Path, artifacts: &[Artifact]) -> io::Result<()> {
    let expected = inventory(artifacts)?;
    let pool = store.output_artifact_pool()?;
    let bank = stage.join(BODY_BANK);
    fs::create_dir(&bank)?;
    for (id, size) in expected {
        let path = bank.join(id.to_string());
        let mut file = fs::File::create_new(&path)?;
        pool.copy_blob_sized(id, size, &mut file)?;
        file.sync_all()?;
    }
    crate::io::sync_directory(&bank)
}

pub(super) fn verify(cap: &Dir, artifacts: &[Artifact]) -> io::Result<()> {
    let bank = crate::restore::open_parent(cap.try_clone()?, BODY_BANK)?;
    let mut expected = inventory(artifacts)?;
    for row in bank.entries()? {
        let row = row?;
        let name = row.file_name();
        let Ok(id) = name.to_str().unwrap_or_default().parse::<ObjectId>() else {
            return invalid("unexpected release body file");
        };
        if name.to_str() != Some(id.to_string().as_str()) || !row.file_type()?.is_file() {
            return invalid("unexpected release body file");
        }
        let Some(size) = expected.remove(&id) else {
            return invalid("unexpected release body identity");
        };
        copy(&bank, id, size, io::sink())?;
    }
    if !expected.is_empty() {
        return invalid("release body file is missing");
    }
    Ok(())
}

pub(super) fn copy(bank: &Dir, id: ObjectId, bytes: u64, target: impl io::Write) -> io::Result<()> {
    let file = ordinary_file(bank, &id.to_string())?;
    copy_verified_body(file, id, bytes, target)
}

pub(super) fn copy_verified_body(
    file: fs::File,
    id: ObjectId,
    bytes: u64,
    mut target: impl io::Write,
) -> io::Result<()> {
    if file.metadata()?.len() != bytes {
        return invalid("release body length differs");
    }
    let mut digest = blob_hasher(bytes);
    let mut buffer = [0; 64 << 10];
    let mut bounded = file.take(bytes.saturating_add(1));
    let mut offset = 0;
    loop {
        let got = bounded.read(&mut buffer)?;
        if got == 0 {
            break;
        }
        offset += got as u64;
        if offset > bytes {
            return invalid("release body exceeds its size witness");
        }
        digest.update(&buffer[..got]);
        target.write_all(&buffer[..got])?;
    }
    if offset != bytes || digest.finalize().as_bytes() != &id.0 {
        return invalid("release body differs from its expected identity");
    }
    Ok(())
}

#[derive(Debug, Serialize)]
pub struct OutputProof {
    pub archive: String,
    pub artifact: String,
    pub files: usize,
    pub logical_bytes: u64,
    pub source_verified: bool,
}

pub(super) struct Projection {
    pub(super) files: Artifact,
    pub(super) proof: OutputProof,
}

pub(super) fn select_outputs(
    manifest: &Archive,
    archive: String,
    artifact: ObjectId,
    selections: &[crate::path::RepoPath],
    budget: Option<u64>,
) -> io::Result<Projection> {
    let id = artifact.to_string();
    let artifact = manifest
        .artifacts
        .iter()
        .find(|value| value.id == id)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "release archive does not contain that artifact",
            )
        })?;
    let wanted: BTreeSet<_> = selections.iter().map(|path| path.as_str()).collect();
    if wanted.len() != selections.len() {
        return invalid("duplicate release output selection");
    }
    let entries: Vec<_> = artifact
        .entries
        .iter()
        .filter(|entry| wanted.is_empty() || wanted.contains(entry.path.as_str()))
        .cloned()
        .collect();
    if entries.is_empty() || (!wanted.is_empty() && entries.len() != wanted.len()) {
        return invalid("a selected release output is missing");
    }
    let logical = entries.iter().try_fold(0u64, |total, entry| {
        total
            .checked_add(entry.bytes)
            .ok_or_else(|| io::Error::other("release projection size overflow"))
    })?;
    if logical > budget.unwrap_or(crate::preview::MAX_SITE) {
        return invalid("selected release output exceeds the caller's byte budget");
    }
    let files = Artifact {
        id: crate::artifacts::identity(&entries)?.to_string(),
        entries,
    };
    crate::artifacts::require_output_modes(&files)?;
    Ok(Projection {
        proof: OutputProof {
            archive,
            artifact: artifact.id.clone(),
            files: files.entries.len(),
            logical_bytes: logical,
            source_verified: false,
        },
        files,
    })
}

pub fn export_outputs(
    archive: &Path,
    expected: ObjectId,
    artifact: ObjectId,
    selections: &[crate::path::RepoPath],
    into: &Path,
    budget: Option<u64>,
) -> io::Result<OutputProof> {
    platform()?;
    let root = fs::canonicalize(archive)?;
    let parent = into
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    if fs::canonicalize(parent)?.starts_with(&root) {
        return invalid("output projection must be separate from the release archive");
    }
    let cap = Dir::open_ambient_dir(&root, ambient_authority())?;
    // The complete manifest is admitted as metadata. Only the independently
    // scoped output bodies below authorize I/O, under the receiver's budget.
    let (manifest, receipt) = read_archive_manifest(&cap, Some(expected), Some(u64::MAX))?;
    if !manifest.body_bank {
        return invalid("output projection requires a release content-bank archive");
    }
    let projection = select_outputs(&manifest, receipt.id, artifact, selections, budget)?;
    let bank = crate::restore::open_parent(cap, BODY_BANK)?;
    crate::bundle::restore_new(
        into,
        |temp| {
            for entry in &projection.files.entries {
                let name: crate::path::RepoPath = entry.path.parse().map_err(io::Error::other)?;
                let path = temp.join(name.as_str());
                let parent = path
                    .parent()
                    .ok_or_else(|| io::Error::other("output parent missing"))?;
                fs::create_dir_all(parent)?;
                let mut file = fs::File::create_new(&path)?;
                copy(
                    &bank,
                    entry.blob.parse().map_err(io::Error::other)?,
                    entry.bytes,
                    &mut file,
                )?;
                #[cfg(unix)]
                if entry.mode == 2 {
                    crate::restore::apply_mode(&file, crate::format::Mode::Executable)?;
                }
                file.sync_all()?;
                crate::io::sync_directory(parent)?;
            }
            Ok(projection.proof)
        },
        || {},
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object::blob_id;

    #[test]
    fn inventory_shares_identical_bodies_across_distinct_artifacts_but_refuses_conflicting_lengths()
    {
        let same = blob_id(b"shared bytes");
        let other = blob_id(b"different bytes");
        let entry = |path: &str, bytes, id: ObjectId| ArtifactEntry {
            path: path.into(),
            bytes,
            mode: 1,
            blob: id.to_string(),
        };
        let artifact = |entries: Vec<ArtifactEntry>| Artifact {
            id: crate::artifacts::identity(&entries).unwrap().to_string(),
            entries,
        };
        let a = artifact(vec![entry("a", 12, same)]);
        let b = artifact(vec![entry("b", 12, same), entry("c", 15, other)]);
        assert_ne!(a.id, b.id);
        assert_eq!(
            inventory(&[a.clone(), b]).unwrap(),
            BTreeMap::from([(same, 12), (other, 15)])
        );
        let wrong = artifact(vec![entry("misdeclared", 13, same)]);
        assert!(inventory(&[a, wrong]).is_err());
    }
}
