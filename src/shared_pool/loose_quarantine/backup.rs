//! Release a quarantine's local physical copies only against an independent
//! verified Blob pack. Neither a checked backup nor any live identity is deleted.
use super::{
    EXTERNAL_BACKUP, RELEASED, RESTORED, RESTORING, SharedPool, cut, invalid, location, prove_blob,
    quarantine_generation, read_file, sync, write_marker,
};
use crate::{
    blob_pack::{BlobPack, StreamingPack},
    io::{open_regular_nofollow, read_bounded, sync_directory},
    object::ObjectId,
    pool::loose_blob_body_length,
};
use cap_fs_ext::DirExt;
use serde::Serialize;
use std::{
    fs, io,
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;
use uuid::Uuid;

#[derive(Debug, Serialize)]
pub struct LooseQuarantineBackup {
    pub pool: Uuid,
    pub plan: String,
    pub pack: String,
    pub bytes: u64,
    pub blobs: usize,
}

#[derive(Debug, Serialize)]
pub struct LooseQuarantineRelease {
    pub pool: Uuid,
    pub plan: String,
    pub root_set: String,
    pub backup: String,
    pub backup_bytes: u64,
    pub archived_names: usize,
    pub removed_names: usize,
    pub released: bool,
}

pub(in crate::shared_pool) fn independent_path(
    pool: &SharedPool,
    path: &Path,
) -> io::Result<PathBuf> {
    let name = path
        .file_name()
        .ok_or_else(|| invalid("backup needs an explicit file name"))?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let parent = fs::canonicalize(parent)?;
    let path = parent.join(name);
    if path.starts_with(&pool.root) || pool.root.starts_with(&path) {
        return Err(invalid(
            "backup path must be independent of the guarded pool",
        ));
    }
    for member in pool.members()? {
        let member = fs::canonicalize(member.root)?;
        if path.starts_with(&member) || member.starts_with(&path) {
            return Err(invalid(
                "backup path must be independent of enrolled worktrees",
            ));
        }
    }
    Ok(path)
}

fn admit_pack(input: &fs::File, blobs: &[String]) -> io::Result<(ObjectId, u64)> {
    let bytes = input.metadata()?.len();
    let mut pack = BlobPack::open_inventory(input.try_clone()?)?;
    if !pack
        .indexed_spans()
        .map(|(id, _)| id.to_string())
        .eq(blobs.iter().cloned())
    {
        return Err(invalid(
            "backup pack does not contain exactly this quarantine's Blob set",
        ));
    }
    Ok((pack.checked_pack_identity()?, bytes))
}

impl SharedPool {
    pub fn export_loose_quarantine(
        path: &Path,
        pool_id: Uuid,
        plan: ObjectId,
        into: &Path,
    ) -> io::Result<LooseQuarantineBackup> {
        let (pool, _root, archive, manifest) = quarantine_generation(path, pool_id, plan)?;
        let into = independent_path(&pool, into)?;
        let parent = into.parent().expect("canonical destination has a parent");
        match fs::symlink_metadata(&into) {
            Ok(_) => return Err(invalid("backup destination already exists")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
        let mut builder = StreamingPack::from_stage(NamedTempFile::new_in(parent)?)?;
        for blob in &manifest.blobs {
            let id = blob.parse().map_err(io::Error::other)?;
            let mut file = read_file(&archive, blob)?
                .ok_or_else(|| invalid("quarantine no longer has all of its archived Blobs"))?;
            let length = loose_blob_body_length(&mut file)?;
            builder.push(&mut file, id, length)?;
        }
        let (temp, count) = builder.finish()?;
        let (pack, bytes) = admit_pack(temp.as_file(), &manifest.blobs)?;
        temp.as_file().sync_all()?;
        temp.persist_noclobber(&into).map_err(|e| e.error)?;
        sync_directory(parent)?;
        Ok(LooseQuarantineBackup {
            pool: pool_id,
            plan: plan.to_string(),
            pack: pack.to_string(),
            bytes,
            blobs: count,
        })
    }

    pub fn release_loose_quarantine(
        path: &Path,
        pool_id: Uuid,
        plan: ObjectId,
        roots: ObjectId,
        supplied_backup: &Path,
        expected_pack: Option<ObjectId>,
    ) -> io::Result<LooseQuarantineRelease> {
        let (pool, root, archive, manifest) = quarantine_generation(path, pool_id, plan)?;
        if read_file(&archive, RESTORING)?.is_some() || read_file(&archive, RESTORED)?.is_some() {
            return Err(invalid(
                "a restored quarantine cannot be released by its old plan",
            ));
        }
        let backup = independent_path(&pool, supplied_backup)?;
        let input = open_regular_nofollow(&backup)?;
        let (pack, bytes) = admit_pack(&input, &manifest.blobs)?;
        if expected_pack.is_some_and(|id| id != pack) {
            return Err(invalid(
                "the verified external backup differs from the expected pack",
            ));
        }
        let marker = pack.to_string();
        let previous = read_file(&archive, EXTERNAL_BACKUP)?
            .map(|f| read_bounded(f, 64))
            .transpose()?;
        if previous
            .as_ref()
            .is_some_and(|value| value != marker.as_bytes())
        {
            return Err(invalid(
                "release recovery requires the original independently verified backup",
            ));
        }
        let finalized = read_file(&archive, RELEASED)?
            .map(|file| read_bounded(file, 0))
            .transpose()?
            .is_some();
        if finalized && previous.is_none() {
            return Err(invalid(
                "finalized quarantine release has no backup receipt",
            ));
        }
        pool.audit_frozen_roots_at(true, roots)?;
        let objects = root.open_dir_nofollow("objects")?;
        let mut present = Vec::new();
        for blob in &manifest.blobs {
            let id = blob.parse().map_err(io::Error::other)?;
            let (shard, name) = location(&objects, id, false)?;
            if let Some(shard) = shard {
                match shard.symlink_metadata(name) {
                    Ok(_) => {
                        return Err(invalid(
                            "a live loose name exists; do not release its quarantine",
                        ));
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                    Err(error) => return Err(error),
                }
            }
            match prove_blob(&archive, blob, id)? {
                Some(stamp) if !finalized => present.push((blob, stamp)),
                Some(_) => {
                    return Err(invalid(
                        "a finalized archive name returned; old release does not authorize it",
                    ));
                }
                None if previous.is_some() => (),
                None => {
                    return Err(invalid(
                        "an archive name is absent without a durable release receipt",
                    ));
                }
            }
        }
        let mut removed = 0;
        if expected_pack.is_some() && !finalized {
            input.sync_all()?;
            sync_directory(backup.parent().expect("canonical backup parent"))?;
            let original = same_file::Handle::from_file(input.try_clone()?)?;
            if same_file::Handle::from_file(open_regular_nofollow(&backup)?)? != original {
                return Err(invalid("external backup name changed before release"));
            }
            if previous.is_none() {
                write_marker(&archive, EXTERNAL_BACKUP, marker.as_bytes())?;
            }
            cut("external-release-intent");
            for (blob, expected) in &present {
                let file = read_file(&archive, blob)?
                    .ok_or_else(|| invalid("loose archive name moved during release"))?;
                if super::stamp(&file)? != *expected {
                    return Err(invalid("loose archive name changed during release"));
                }
                archive.remove_file(blob.as_str())?;
                removed += 1;
                cut("external-release-unlink");
            }
            sync(&archive)?;
            cut("external-release-durable");
            write_marker(&archive, RELEASED, &[])?;
        }
        Ok(LooseQuarantineRelease {
            pool: pool_id,
            plan: plan.to_string(),
            root_set: roots.to_string(),
            backup: marker,
            backup_bytes: bytes,
            archived_names: present.len() - removed,
            removed_names: removed,
            released: finalized || expected_pack.is_some(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{format::Identity, repository::Repository};
    use std::process::Command;

    #[test]
    fn release_cut_worker() {
        let Some(bank) = std::env::var_os("RAVEL_TEST_EXTERNAL_RELEASE_BANK") else {
            return;
        };
        let Some(backup) = std::env::var_os("RAVEL_TEST_EXTERNAL_RELEASE_PACK") else {
            return;
        };
        let encoded = std::env::var("RAVEL_TEST_EXTERNAL_RELEASE_PINS").unwrap();
        let mut pins = encoded.split(',');
        let pool = pins.next().unwrap().parse().unwrap();
        let plan = pins.next().unwrap().parse().unwrap();
        let roots = pins.next().unwrap().parse().unwrap();
        let pack = pins.next().unwrap().parse().unwrap();
        SharedPool::release_loose_quarantine(
            Path::new(&bank),
            pool,
            plan,
            roots,
            Path::new(&backup),
            Some(pack),
        )
        .unwrap();
        panic!("external quarantine release cut was not reached");
    }

    #[test]
    fn external_backup_release_requires_exact_independent_pack_and_is_restartable() {
        for phase in [
            "external-release-intent",
            "external-release-unlink",
            "external-release-durable",
        ] {
            let t = tempfile::tempdir().unwrap();
            let bank = t.path().join("bank");
            let work = t.path().join("repo");
            let backup = t.path().join("outside.pack");
            fs::create_dir(&work).unwrap();
            let pool = SharedPool::initialize_guarded(&bank).unwrap();
            let pool_id = pool.id();
            let repo = Repository::initialize_shared(&work, &pool).unwrap();
            fs::write(work.join("retained"), b"protected root").unwrap();
            repo.stage_files(vec!["retained".parse().unwrap()]).unwrap();
            let pinned = repo
                .commit_staged(
                    &"main".parse().unwrap(),
                    Identity {
                        name: b"Fixture".to_vec(),
                        email: b"fixture@example.test".to_vec(),
                        seconds: 1,
                        offset_minutes: 0,
                    },
                    b"kept".to_vec(),
                )
                .unwrap();
            let input = [vec![31; 64 << 10], vec![72; 64 << 10]];
            let ids = input
                .iter()
                .map(|b| repo.pool().put_blob(b.as_slice(), b.len() as u64).unwrap())
                .collect::<Vec<_>>();
            let roots = pool
                .audit_frozen_roots(true)
                .unwrap()
                .frozen_root_capture
                .unwrap()
                .root_set
                .parse()
                .unwrap();
            drop(repo);
            drop(pool);
            let plan =
                SharedPool::quarantine_unseen_loose_blobs(&bank, pool_id, roots, ids.clone(), None)
                    .unwrap()
                    .plan
                    .parse()
                    .unwrap();
            SharedPool::quarantine_unseen_loose_blobs(
                &bank,
                pool_id,
                roots,
                ids.clone(),
                Some(plan),
            )
            .unwrap();
            assert!(
                SharedPool::export_loose_quarantine(
                    &bank,
                    pool_id,
                    plan,
                    &bank.join("not-independent")
                )
                .is_err()
            );
            assert!(
                SharedPool::export_loose_quarantine(
                    &bank,
                    pool_id,
                    plan,
                    &work.join("not-independent")
                )
                .is_err()
            );
            let external =
                SharedPool::export_loose_quarantine(&bank, pool_id, plan, &backup).unwrap();
            assert_eq!(external.blobs, 2);
            assert!(external.bytes < 128 << 10);
            let expected: ObjectId = external.pack.parse().unwrap();
            assert!(
                SharedPool::release_loose_quarantine(
                    &bank,
                    pool_id,
                    plan,
                    roots,
                    &backup,
                    Some(pinned)
                )
                .is_err()
            );
            let preview =
                SharedPool::release_loose_quarantine(&bank, pool_id, plan, roots, &backup, None)
                    .unwrap();
            assert!(!preview.released && preview.archived_names == 2);
            let encoded = format!("{pool_id},{plan},{roots},{expected}");
            let child = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "shared_pool::loose_quarantine::backup::tests::release_cut_worker",
                ])
                .env("RAVEL_TEST_EXTERNAL_RELEASE_BANK", &bank)
                .env("RAVEL_TEST_EXTERNAL_RELEASE_PACK", &backup)
                .env("RAVEL_TEST_EXTERNAL_RELEASE_PINS", encoded)
                .env("RAVEL_TEST_LOOSE_QUARANTINE_CUT", phase)
                .output()
                .unwrap();
            assert_eq!(child.status.code(), Some(99), "{phase} {child:?}");
            assert!(SharedPool::restore_quarantined_loose_blobs(&bank, pool_id, plan).is_err());
            let old_name = t.path().join("backup-offline");
            fs::rename(&backup, &old_name).unwrap();
            assert!(
                SharedPool::release_loose_quarantine(
                    &bank,
                    pool_id,
                    plan,
                    roots,
                    &backup,
                    Some(expected)
                )
                .is_err()
            );
            fs::rename(&old_name, &backup).unwrap();
            let complete = SharedPool::release_loose_quarantine(
                &bank,
                pool_id,
                plan,
                roots,
                &backup,
                Some(expected),
            )
            .unwrap();
            assert!(complete.released && complete.archived_names == 0);
            assert_eq!(
                SharedPool::release_loose_quarantine(
                    &bank,
                    pool_id,
                    plan,
                    roots,
                    &backup,
                    Some(expected)
                )
                .unwrap()
                .removed_names,
                0
            );
            let repo = Repository::open(&work).unwrap();
            repo.verify_commit_closure(pinned).unwrap();
            let admitted = repo.pool().attach_blob_pack(&backup).unwrap();
            assert_eq!(admitted.pack, external.pack);
            for (id, data) in ids.iter().zip(input) {
                let mut observed = Vec::new();
                repo.pool().copy_blob(*id, &mut observed).unwrap();
                assert_eq!(observed, data);
            }
        }
    }
}
