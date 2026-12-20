//! Reversible quarantine of exact loose Blob names absent from all enrolled
//! roots. The compatible, exclusive lease is held until all barriers finish.
mod backup;
use super::{SharedPool, invalid, maintenance};
use crate::{object::ObjectId, pool::verify_blob_bytes};
pub(super) use backup::independent_path;
pub use backup::{LooseQuarantineBackup, LooseQuarantineRelease};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, DirBuilder, DirBuilderExt, OpenOptions, OpenOptionsExt},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    io::{self, Write},
    os::unix::fs::MetadataExt,
    path::Path,
};
use uuid::Uuid;

const SHELF: &str = "loose-quarantine";
const INTENT: &str = "INTENT";
const EXTERNAL_BACKUP: &str = "EXTERNAL-BACKUP";
const RELEASED: &str = "RELEASED";
const RESTORING: &str = "RESTORING";
const RESTORED: &str = "RESTORED";
const MANIFEST_BYTES: u64 = 16 << 20;

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: u8,
    pool: Uuid,
    root_set: String,
    blobs: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct LooseQuarantine {
    pub pool: Uuid,
    pub root_set: String,
    pub plan: String,
    pub selected: usize,
    pub active_loose_names: usize,
    pub archived_names: usize,
    pub applied: bool,
    pub restored: bool,
}

fn sync(dir: &Dir) -> io::Result<()> {
    dir.open(".")?.into_std().sync_all()
}

fn subdir(dir: &Dir, name: &str, create: bool) -> io::Result<Option<Dir>> {
    match dir.open_dir_nofollow(name) {
        Ok(child) => Ok(Some(child)),
        Err(e) if e.kind() == io::ErrorKind::NotFound && create => {
            let mut options = DirBuilder::new();
            options.mode(0o700);
            dir.create_dir_with(name, &options)?;
            sync(dir)?;
            dir.open_dir_nofollow(name).map(Some)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn parse_manifest(dir: &Dir) -> io::Result<Option<Manifest>> {
    let Some(f) = read_file(dir, INTENT)? else {
        return Ok(None);
    };
    let bytes = crate::io::read_bounded(f, MANIFEST_BYTES)?;
    let data: Manifest = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    if data.schema != 1
        || data.root_set.parse::<ObjectId>().is_err()
        || data.blobs.is_empty()
        || !data.blobs.windows(2).all(|p| p[0] < p[1])
        || data.blobs.iter().any(|id| id.parse::<ObjectId>().is_err())
    {
        return Err(invalid("invalid loose quarantine manifest"));
    }
    Ok(Some(data))
}

fn canonical(manifest: &Manifest) -> io::Result<(ObjectId, Vec<u8>)> {
    let bytes = serde_json::to_vec(manifest).map_err(io::Error::other)?;
    if bytes.len() as u64 > MANIFEST_BYTES {
        return Err(invalid("loose quarantine manifest exceeds its byte budget"));
    }
    let mut hash = blake3::Hasher::new();
    hash.update(b"RAVEL\0LOOSE-QUARANTINE\0v1\0");
    hash.update(&bytes);
    Ok((ObjectId(*hash.finalize().as_bytes()), bytes))
}

fn read_file(dir: &Dir, name: &str) -> io::Result<Option<std::fs::File>> {
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
    match dir.open_with(name, &options) {
        Ok(f) if f.metadata()?.is_file() => Ok(Some(f.into_std())),
        Ok(_) => Err(invalid("loose quarantine target is not an ordinary file")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

#[derive(PartialEq, Eq)]
struct FileStamp {
    device: u64,
    inode: u64,
    len: u64,
}
fn stamp(file: &std::fs::File) -> io::Result<FileStamp> {
    let meta = file.metadata()?;
    Ok(FileStamp {
        device: meta.dev(),
        inode: meta.ino(),
        len: meta.len(),
    })
}
fn prove_blob(dir: &Dir, name: &str, id: ObjectId) -> io::Result<Option<FileStamp>> {
    let Some(mut file) = read_file(dir, name)? else {
        return Ok(None);
    };
    verify_blob_bytes(&mut file, id, None, &mut io::sink())?;
    stamp(&file).map(Some)
}

fn write_marker(dir: &Dir, name: &str, bytes: &[u8]) -> io::Result<()> {
    let pending = format!("pending-{}", Uuid::new_v4());
    let mut options = OpenOptions::new();
    options
        .write(true)
        .create_new(true)
        .follow(FollowSymlinks::No);
    let mut f = dir.open_with(&pending, &options)?.into_std();
    f.write_all(bytes)?;
    f.sync_all()?;
    drop(f);
    dir.hard_link(&pending, dir, name)?;
    sync(dir)?;
    dir.remove_file(&pending)?;
    Ok(())
}

fn location(objects: &Dir, id: ObjectId, create: bool) -> io::Result<(Option<Dir>, String)> {
    let hex = id.to_string();
    Ok((subdir(objects, &hex[..2], create)?, hex[2..].to_owned()))
}

impl SharedPool {
    pub fn quarantine_unseen_loose_blobs(
        path: &Path,
        pool_id: Uuid,
        roots: ObjectId,
        mut ids: Vec<ObjectId>,
        expected_plan: Option<ObjectId>,
    ) -> io::Result<LooseQuarantine> {
        ids.sort_unstable();
        if ids.is_empty() || ids.windows(2).any(|p| p[0] == p[1]) {
            return Err(invalid("name one or more distinct exact Blob IDs"));
        }
        let manifest = Manifest {
            schema: 1,
            pool: pool_id,
            root_set: roots.to_string(),
            blobs: ids.iter().map(ToString::to_string).collect(),
        };
        let (plan, bytes) = canonical(&manifest)?;
        if expected_plan.is_some_and(|given| given != plan) {
            return Err(invalid(
                "loose quarantine plan does not match the expected identity",
            ));
        }
        let lease = maintenance::exclusive(path, pool_id)?;
        let pool = Self::open_with_lease(path, Some(lease.clone()))?;
        if pool.id != pool_id || !pool.is_maintenance_owner() {
            return Err(invalid(
                "guarded pool changed during loose quarantine opening",
            ));
        }
        let root = Dir::open_ambient_dir(&pool.root, ambient_authority())?;
        if !lease.covers_directory(&root)? {
            return Err(invalid(
                "guarded pool moved during loose quarantine opening",
            ));
        }
        let physical = same_file::Handle::from_file(root.try_clone()?.into_std_file())?;
        let frozen = pool.capture_frozen_roots(true, &physical, || {})?;
        if frozen.root_set != roots {
            return Err(invalid(
                "captured guarded root set differs from the pinned roots",
            ));
        }
        let objects = root.open_dir_nofollow("objects")?;
        let storage = pool.objects()?;
        if storage.open_identity()? != physical {
            return Err(invalid(
                "guarded object pool does not match the selected root",
            ));
        }
        crate::verify::walk_in_pool(
            &storage,
            frozen.roots,
            |_, id| {
                if ids.binary_search(&id).is_ok() {
                    return Err(invalid("selected Blob is retained by an enrolled root"));
                }
                Ok(())
            },
            |id| storage.verify_blob(id),
        )?;

        let plan_name = plan.to_string();
        let mut bank = match subdir(&root, SHELF, false)? {
            Some(shelf) => subdir(&shelf, &plan_name, false)?,
            None => None,
        };
        let mut prior = bank.as_ref().map(parse_manifest).transpose()?.flatten();
        if prior.as_ref().is_some_and(|there| there != &manifest) {
            return Err(invalid("existing loose quarantine has a different intent"));
        }
        if let Some(dir) = &bank {
            if read_file(dir, EXTERNAL_BACKUP)?.is_some() {
                return Err(invalid(
                    "quarantine is already being released to its exported pack",
                ));
            }
            if read_file(dir, RESTORING)?.is_some() || read_file(dir, RESTORED)?.is_some() {
                return Err(invalid(
                    "a loose quarantine being restored or restored cannot be applied again",
                ));
            }
        }
        let mut to_move = Vec::new();
        let mut archived = 0;
        for id in &ids {
            let (shard, name) = location(&objects, *id, false)?;
            let source = match &shard {
                Some(dir) => prove_blob(dir, &name, *id)?,
                None => None,
            };
            let in_archive = if let Some(dir) = &bank {
                if prior.is_some() {
                    prove_blob(dir, &id.to_string(), *id)?.is_some()
                } else {
                    false
                }
            } else {
                false
            };
            if source.is_none() && !in_archive {
                return Err(invalid(
                    "selected Blob has neither its exact loose name nor a quarantine copy",
                ));
            }
            archived += usize::from(in_archive);
            if let Some(handle) = source {
                to_move.push((*id, handle, in_archive));
            }
        }
        if expected_plan.is_none() {
            return Ok(LooseQuarantine {
                pool: pool_id,
                root_set: roots.to_string(),
                plan: plan_name,
                selected: manifest.blobs.len(),
                active_loose_names: to_move.len(),
                archived_names: archived,
                applied: false,
                restored: false,
            });
        }
        if bank.is_none() {
            let shelf = subdir(&root, SHELF, true)?.expect("new shelf");
            bank = subdir(&shelf, &plan_name, true)?;
        }
        let bank = bank.expect("selected quarantine directory");
        if prior.take().is_none() {
            write_marker(&bank, INTENT, &bytes)?;
        }
        cut("intent");
        // Preserve every named byte and sync the archive before removing
        // the first live name. No fallback to an unanchored path or move.
        for (id, handle, present) in &to_move {
            if !present {
                let (shard, name) = location(&objects, *id, false)?;
                let shard = shard.ok_or_else(|| invalid("verified loose shard disappeared"))?;
                let file = read_file(&shard, &name)?
                    .ok_or_else(|| invalid("verified loose file disappeared"))?;
                if &stamp(&file)? != handle {
                    return Err(invalid("verified loose file was rebound before quarantine"));
                }
                let archive = id.to_string();
                shard.hard_link(&name, &bank, &archive)?;
                if prove_blob(&bank, &archive, *id)?.as_ref() != Some(handle) {
                    return Err(invalid(
                        "archive does not name the exact checked loose file",
                    ));
                }
            }
        }
        sync(&bank)?;
        cut("copies");
        for (id, handle, _) in to_move {
            let (shard, name) = location(&objects, id, false)?;
            let shard = shard.ok_or_else(|| invalid("verified loose shard disappeared"))?;
            let file = read_file(&shard, &name)?
                .ok_or_else(|| invalid("verified loose file disappeared"))?;
            if stamp(&file)? != handle {
                return Err(invalid("verified loose file changed before archive unlink"));
            }
            shard.remove_file(name)?;
            cut("unlink");
        }
        sync_selected_shards(&objects, &ids)?;
        Ok(LooseQuarantine {
            pool: pool_id,
            root_set: roots.to_string(),
            plan: plan_name,
            selected: manifest.blobs.len(),
            active_loose_names: 0,
            archived_names: manifest.blobs.len(),
            applied: true,
            restored: false,
        })
    }

    pub fn restore_quarantined_loose_blobs(
        path: &Path,
        pool_id: Uuid,
        plan: ObjectId,
    ) -> io::Result<LooseQuarantine> {
        let (_pool, root, bank, manifest) = quarantine_generation(path, pool_id, plan)?;
        if read_file(&bank, EXTERNAL_BACKUP)?.is_some() {
            return Err(invalid(
                "this quarantine is being released; recover from its verified exported pack",
            ));
        }
        let ids: Vec<ObjectId> = manifest
            .blobs
            .iter()
            .map(|id| id.parse().map_err(io::Error::other))
            .collect::<io::Result<_>>()?;
        let objects = root.open_dir_nofollow("objects")?;
        let mut missing = Vec::new();
        let mut archived = 0;
        for id in &ids {
            let (shard, name) = location(&objects, *id, false)?;
            let live = match &shard {
                Some(dir) => prove_blob(dir, &name, *id)?.is_some(),
                None => false,
            };
            let backup = prove_blob(&bank, &id.to_string(), *id)?.is_some();
            archived += usize::from(backup);
            if !live {
                if !backup {
                    return Err(invalid(
                        "quarantine has no verified restore copy of a selected Blob",
                    ));
                }
                missing.push(*id);
            }
        }
        if read_file(&bank, RESTORING)?.is_none() {
            write_marker(&bank, RESTORING, &[])?;
        }
        cut("restore-intent");
        for id in missing {
            let (shard, name) = location(&objects, id, true)?;
            let shard = shard.expect("restored object shard");
            bank.hard_link(id.to_string(), &shard, &name)?;
            if prove_blob(&shard, &name, id)?.is_none() {
                return Err(invalid("exact loose Blob disappeared after restore"));
            }
            cut("restore-link");
        }
        sync_selected_shards(&objects, &ids)?;
        if read_file(&bank, RESTORED)?.is_none() {
            write_marker(&bank, RESTORED, &[])?;
        }
        Ok(LooseQuarantine {
            pool: pool_id,
            root_set: manifest.root_set,
            plan: plan.to_string(),
            selected: manifest.blobs.len(),
            active_loose_names: manifest.blobs.len(),
            archived_names: archived,
            applied: true,
            restored: true,
        })
    }
}

fn quarantine_generation(
    path: &Path,
    pool_id: Uuid,
    plan: ObjectId,
) -> io::Result<(SharedPool, Dir, Dir, Manifest)> {
    let lease = maintenance::exclusive(path, pool_id)?;
    let pool = SharedPool::open_with_lease(path, Some(lease.clone()))?;
    if pool.id != pool_id || !pool.is_maintenance_owner() {
        return Err(invalid(
            "guarded pool changed during loose quarantine opening",
        ));
    }
    let root = Dir::open_ambient_dir(&pool.root, ambient_authority())?;
    if !lease.covers_directory(&root)? {
        return Err(invalid(
            "guarded pool moved during loose quarantine opening",
        ));
    }
    let shelf = root.open_dir_nofollow(SHELF)?;
    let bank = shelf.open_dir_nofollow(plan.to_string())?;
    let manifest =
        parse_manifest(&bank)?.ok_or_else(|| invalid("quarantine has no durable intent"))?;
    if manifest.pool != pool_id || canonical(&manifest)?.0 != plan {
        return Err(invalid(
            "quarantine manifest does not match the selected pool and plan",
        ));
    }
    Ok((pool, root, bank, manifest))
}

// Re-sync all named shards when resuming a cut after unlink or restore link,
// including paths that already reflect the intended namespace.
fn sync_selected_shards(objects: &Dir, ids: &[ObjectId]) -> io::Result<()> {
    let prefixes: BTreeSet<u8> = ids.iter().map(|id| id.0[0]).collect();
    for prefix in prefixes {
        if let Some(dir) = subdir(objects, &format!("{prefix:02x}"), false)? {
            sync(&dir)?;
        }
    }
    Ok(())
}

fn cut(_phase: &str) {
    #[cfg(test)]
    if std::env::var("RAVEL_TEST_LOOSE_QUARANTINE_CUT").as_deref() == Ok(_phase) {
        std::process::exit(99);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{format::Identity, repository::Repository};
    use std::{fs, process::Command};

    const CHILD: &str = "shared_pool::loose_quarantine::tests::quarantine_process_child";

    #[test]
    fn quarantine_process_child() {
        let Some(path) = std::env::var_os("RAVEL_TEST_LOOSE_QUARANTINE_PATH") else {
            return;
        };
        let parts = std::env::var("RAVEL_TEST_LOOSE_QUARANTINE_PINS").unwrap();
        let mut parts = parts.split(',');
        let pool = parts.next().unwrap().parse().unwrap();
        let plan = parts.next().unwrap().parse().unwrap();
        let roots = parts.next().unwrap().parse().unwrap();
        let ids = parts.map(|id| id.parse().unwrap()).collect();
        let phase = std::env::var("RAVEL_TEST_LOOSE_QUARANTINE_CUT").unwrap();
        if phase.starts_with("restore") {
            SharedPool::restore_quarantined_loose_blobs(Path::new(&path), pool, plan).unwrap();
        } else {
            SharedPool::quarantine_unseen_loose_blobs(
                Path::new(&path),
                pool,
                roots,
                ids,
                Some(plan),
            )
            .unwrap();
        }
        panic!("expected loose quarantine process cut");
    }

    fn loose(bank: &Path, id: ObjectId) -> std::path::PathBuf {
        let hex = id.to_string();
        bank.join("objects").join(&hex[..2]).join(&hex[2..])
    }

    #[test]
    fn guarded_quarantine_and_restore_keep_cross_member_roots_at_every_cut() {
        for phase in [
            "intent",
            "copies",
            "unlink",
            "restore-intent",
            "restore-link",
        ] {
            let temp = tempfile::tempdir().unwrap();
            let bank = temp.path().join("bank");
            let a = temp.path().join("a");
            let b = temp.path().join("b");
            fs::create_dir(&a).unwrap();
            fs::create_dir(&b).unwrap();
            let pool = SharedPool::initialize_guarded(&bank).unwrap();
            let pool_id = pool.id();
            let left = Repository::initialize_shared(&a, &pool).unwrap();
            let right = Repository::initialize_shared(&b, &pool).unwrap();
            fs::write(a.join("committed"), b"retained first member").unwrap();
            left.stage_files(vec!["committed".parse().unwrap()])
                .unwrap();
            let tip = left
                .commit_staged(
                    &"main".parse().unwrap(),
                    Identity {
                        name: b"Fixture".to_vec(),
                        email: b"fixture@example.test".to_vec(),
                        seconds: 2,
                        offset_minutes: 0,
                    },
                    b"kept".to_vec(),
                )
                .unwrap();
            fs::write(b.join("staged"), b"retained second member").unwrap();
            right.stage_files(vec!["staged".parse().unwrap()]).unwrap();
            let retained = crate::object::blob_id(b"retained second member");
            let data = [b"unused first".as_slice(), b"unused second".as_slice()];
            let ids: Vec<_> = data
                .iter()
                .map(|bytes| left.pool().put_blob(*bytes, bytes.len() as u64).unwrap())
                .collect();
            let roots = pool
                .audit_frozen_roots(true)
                .unwrap()
                .frozen_root_capture
                .unwrap()
                .root_set
                .parse()
                .unwrap();
            drop(left);
            drop(right);
            drop(pool);
            assert!(
                SharedPool::quarantine_unseen_loose_blobs(
                    &bank,
                    pool_id,
                    roots,
                    vec![retained],
                    None
                )
                .is_err()
            );
            assert!(!bank.join(SHELF).exists());

            let preview =
                SharedPool::quarantine_unseen_loose_blobs(&bank, pool_id, roots, ids.clone(), None)
                    .unwrap();
            assert!(
                !preview.applied && preview.active_loose_names == 2 && !bank.join(SHELF).exists()
            );
            let plan = preview.plan.parse().unwrap();
            assert!(
                SharedPool::quarantine_unseen_loose_blobs(
                    &bank,
                    pool_id,
                    roots,
                    ids.clone(),
                    Some(retained)
                )
                .is_err()
            );
            let busy = Repository::open(&a).unwrap();
            assert!(
                SharedPool::quarantine_unseen_loose_blobs(
                    &bank,
                    pool_id,
                    roots,
                    ids.clone(),
                    Some(plan)
                )
                .is_err()
            );
            drop(busy);
            if phase.starts_with("restore") {
                SharedPool::quarantine_unseen_loose_blobs(
                    &bank,
                    pool_id,
                    roots,
                    ids.clone(),
                    Some(plan),
                )
                .unwrap();
                assert!(ids.iter().all(|id| !loose(&bank, *id).exists()));
            }
            let pins = format!("{pool_id},{plan},{roots},{},{}", ids[0], ids[1]);
            let child = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", CHILD])
                .env("RAVEL_TEST_LOOSE_QUARANTINE_CUT", phase)
                .env("RAVEL_TEST_LOOSE_QUARANTINE_PATH", &bank)
                .env("RAVEL_TEST_LOOSE_QUARANTINE_PINS", pins)
                .output()
                .unwrap();
            assert_eq!(child.status.code(), Some(99), "{phase}: {child:?}");

            let left = Repository::open(&a).unwrap();
            left.verify_commit_closure(tip).unwrap();
            drop(left);
            let right = Repository::open(&b).unwrap();
            assert_eq!(right.verify(true).unwrap().staged, 1);
            assert!(loose(&bank, retained).is_file());
            drop(right);
            if phase.starts_with("restore") {
                assert!(
                    SharedPool::quarantine_unseen_loose_blobs(
                        &bank,
                        pool_id,
                        roots,
                        ids.clone(),
                        Some(plan)
                    )
                    .is_err()
                );
            } else if phase == "copies" {
                SharedPool::quarantine_unseen_loose_blobs(
                    &bank,
                    pool_id,
                    roots,
                    ids.clone(),
                    Some(plan),
                )
                .unwrap();
                assert!(ids.iter().all(|id| !loose(&bank, *id).exists()));
            }
            let restored =
                SharedPool::restore_quarantined_loose_blobs(&bank, pool_id, plan).unwrap();
            assert!(restored.restored && restored.active_loose_names == 2);
            assert!(
                SharedPool::restore_quarantined_loose_blobs(&bank, pool_id, plan)
                    .unwrap()
                    .restored
            );
            let left = Repository::open(&a).unwrap();
            for (id, expected) in ids.iter().zip(data) {
                let mut received = Vec::new();
                left.pool().copy_blob(*id, &mut received).unwrap();
                assert_eq!(received, expected);
            }
        }
    }
}
