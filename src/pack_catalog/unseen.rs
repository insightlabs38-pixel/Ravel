//! Guarded release of one Blob pack, with an optional exact survivor pack.
//! An independently placed standard pack remains verified and readable.
use super::{
    SurveyPack, catalog_snapshot, hash_physical, invalid, physical_size, publish_stage, quarantine,
    relayout, staging,
};
use crate::{
    blob_pack::BlobPack,
    object::ObjectId,
    repository::{database, database_read_only, sql_error},
};
use cap_fs_ext::DirExt;
use cap_std::fs::Dir;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use std::{
    fs,
    io::{self, Seek},
    os::unix::fs::MetadataExt,
    path::Path,
};
use uuid::Uuid;

const RECEIPTS: &str = "CREATE TABLE IF NOT EXISTS unseen_pack_releases(
     identity BLOB PRIMARY KEY CHECK(length(identity)=32),
     plan BLOB NOT NULL CHECK(length(plan)=32),
     pack_seq INTEGER NOT NULL CHECK(pack_seq>0),
     finalized INTEGER NOT NULL CHECK(finalized IN (0,1))
     ) WITHOUT ROWID, STRICT;";

#[derive(Serialize, Debug)]
pub struct UnseenPackRelease {
    pub plan: String,
    pub pack: String,
    pub bytes: u64,
    pub records: usize,
    pub registered_before: bool,
    pub live_name_removed: bool,
    pub released: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub survivor_pack: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub survivor_records: Option<usize>,
}

fn existing(db: &Connection, id: ObjectId) -> io::Result<Option<(ObjectId, i64, bool)>> {
    let exists: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='unseen_pack_releases' AND type='table')",
        [],
        |row| row.get(0),
    ).map_err(sql_error)?;
    if !exists {
        return Ok(None);
    }
    db.query_row(
        "SELECT plan,pack_seq,finalized FROM unseen_pack_releases WHERE identity=?1",
        [&id.0[..]],
        |r| Ok((ObjectId(r.get(0)?), r.get(1)?, r.get(2)?)),
    )
    .optional()
    .map_err(sql_error)
}

fn remove_routes(
    catalog: &Path,
    plan: ObjectId,
    pack: SurveyPack,
    survivors: Option<&Survivors>,
) -> io::Result<()> {
    let mut db = database(catalog, false)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sql_error)?;
    tx.execute_batch(RECEIPTS).map_err(sql_error)?;
    tx.execute(
        "INSERT INTO unseen_pack_releases VALUES(?1,?2,?3,0)",
        params![&pack.id.0[..], &plan.0[..], pack.seq],
    )
    .map_err(sql_error)?;
    let routes = relayout::has_routes(&tx)?;
    if let Some(survivors) = survivors {
        let destination: i64 = tx
            .query_row(
                "SELECT seq FROM packs WHERE identity=?1 AND entries=?2 AND bytes=?3",
                params![&survivors.id.0[..], survivors.ids.len(), survivors.bytes],
                |row| row.get(0),
            )
            .map_err(sql_error)?;
        let mut old = tx
            .prepare_cached("UPDATE packed_blobs SET pack=?1 WHERE blob=?2 AND pack=?3")
            .map_err(sql_error)?;
        for id in &survivors.ids {
            if old
                .execute(params![destination, &id.0[..], pack.seq])
                .map_err(sql_error)?
                != 1
            {
                return invalid("a survivor legacy route changed before guarded replacement");
            }
            if routes {
                tx.execute(
                    "UPDATE packed_routes SET pack=?1 WHERE blob=?2 AND pack=?3",
                    params![destination, &id.0[..], pack.seq],
                )
                .map_err(sql_error)?;
            }
        }
    }
    if routes {
        tx.execute(
            "DELETE FROM packed_routes WHERE pack=?1 AND blob IN (
                SELECT blob FROM packed_blobs WHERE pack=?1
             )",
            [pack.seq],
        )
        .map_err(sql_error)?;
    }
    let removed = tx
        .execute("DELETE FROM packed_blobs WHERE pack=?1", [pack.seq])
        .map_err(sql_error)?;
    if removed != pack.count - survivors.map_or(0, |part| part.ids.len()) {
        return invalid("record set changed before guarded pack release");
    }
    if tx
        .execute(
            "DELETE FROM packs WHERE seq=?1 AND identity=?2",
            params![pack.seq, &pack.id.0[..]],
        )
        .map_err(sql_error)?
        != 1
    {
        return invalid("pack identity changed before guarded release");
    }
    cut("before-commit");
    tx.commit().map_err(sql_error)
}

fn finalize(catalog: &Path, pack: ObjectId, plan: ObjectId) -> io::Result<()> {
    let db = database(catalog, false)?;
    if db
        .execute(
            "UPDATE unseen_pack_releases SET finalized=1 WHERE identity=?1 AND plan=?2",
            params![&pack.0[..], &plan.0[..]],
        )
        .map_err(sql_error)?
        != 1
    {
        return invalid("missing durable guarded pack release");
    }
    Ok(())
}

fn proof_id(
    pool: Uuid,
    roots: ObjectId,
    pack: SurveyPack,
    survivors: Option<&Survivors>,
) -> ObjectId {
    let mut hash = blake3::Hasher::new();
    hash.update(b"RAVEL\0UNSEEN-GUARDED-PACK-RELEASE\0v1\0");
    hash.update(pool.as_bytes());
    hash.update(&roots.0);
    hash.update(&pack.id.0);
    hash.update(&pack.seq.to_le_bytes());
    hash.update(&pack.bytes.to_le_bytes());
    hash.update(&(pack.count as u64).to_le_bytes());
    if let Some(survivors) = survivors {
        hash.update(b"survivors-v1");
        hash.update(&survivors.id.0);
        hash.update(&survivors.bytes.to_le_bytes());
        hash.update(&(survivors.ids.len() as u64).to_le_bytes());
    }
    ObjectId(*hash.finalize().as_bytes())
}

pub(crate) struct Selection {
    pub owner: Uuid,
    pub roots: ObjectId,
    pub pack: ObjectId,
    pub expected: Option<ObjectId>,
}

fn version_stamp(file: &fs::File) -> io::Result<(u64, i64, i64, i64, i64)> {
    let m = file.metadata()?;
    Ok((
        m.len(),
        m.mtime(),
        m.mtime_nsec(),
        m.ctime(),
        m.ctime_nsec(),
    ))
}

struct Survivors {
    file: fs::File,
    id: ObjectId,
    bytes: u64,
    ids: Vec<ObjectId>,
}

impl Survivors {
    fn open(path: &Path, original: &[ObjectId]) -> io::Result<Self> {
        let file = crate::io::open_regular_nofollow(path)?;
        let before = version_stamp(&file)?;
        let mut pack = BlobPack::open_inventory(file.try_clone()?)?;
        let id = pack.checked_pack_identity()?;
        if version_stamp(&file)? != before {
            return invalid("survivor pack changed during verification");
        }
        let mut ids: Vec<_> = pack.indexed_spans().map(|(id, _)| id).collect();
        ids.sort_unstable();
        if ids.is_empty()
            || ids.len() >= original.len()
            || ids.iter().any(|id| original.binary_search(id).is_err())
        {
            return invalid("survivor pack must contain a nonempty proper subset of the old pack");
        }
        Ok(Self {
            file,
            id,
            bytes: before.0,
            ids,
        })
    }

    fn stage(&self, pool: &Path) -> io::Result<()> {
        // Keep the already bound file; never reopen an external path to
        // attach a possibly different pack between validation and writing.
        let mut input = self.file.try_clone()?;
        input.rewind()?;
        if physical_size(&input)? != self.bytes {
            return invalid("survivor pack now has a different extent");
        }
        let root = super::writable_directory(pool)?;
        let (_lease, mut stage) = staging::writer(&root)?;
        let id = hash_physical(&mut input, self.bytes, &mut stage)?;
        if id != self.id {
            return invalid("survivor pack changed before staging");
        }
        publish_stage(&root, stage, self.bytes, id).map(|_| ())
    }
}

pub(crate) fn release(
    root: &Dir,
    pool_path: &Path,
    pick: Selection,
    backup: &Path,
    retain: Option<&Path>,
    verify_roots_excluding: impl Fn(&[ObjectId]) -> io::Result<()>,
) -> io::Result<UnseenPackRelease> {
    let verified_backup = crate::io::open_regular_nofollow(backup)?;
    let backup_stamp = same_file::Handle::from_file(verified_backup.try_clone()?)?;
    let backup_version = version_stamp(&verified_backup)?;
    let check_backup = || {
        let current = crate::io::open_regular_nofollow(backup)?;
        if version_stamp(&current)? != backup_version
            || same_file::Handle::from_file(current)? != backup_stamp
        {
            return invalid("the independent backup changed during the guarded release");
        }
        Ok(())
    };
    let mut decoded = BlobPack::open_inventory(verified_backup.try_clone()?)?;
    decoded.verify_catalog_identity(pick.pack)?;
    let mut ids: Vec<_> = decoded.indexed_spans().map(|(id, _)| id).collect();
    ids.sort_unstable();
    check_backup()?;
    let bytes = backup_version.0;

    let survivors = retain.map(|file| Survivors::open(file, &ids)).transpose()?;
    let discarded: Vec<_> = match &survivors {
        Some(keep) => ids
            .iter()
            .copied()
            .filter(|id| keep.ids.binary_search(id).is_err())
            .collect(),
        None => ids.clone(),
    };

    let packs = root.open_dir_nofollow("packs")?;
    let catalog = pool_path.join("packs");
    let snap = catalog_snapshot(&packs, &catalog)?;
    let registered = snap.packs.iter().find(|row| row.id == pick.pack).copied();
    let reader = database_read_only(&catalog)?;
    let prior = existing(&reader, pick.pack)?;
    drop(reader);
    if registered.is_some() == prior.is_some() {
        return invalid(
            "pack is absent without a release receipt, or was reattached after release",
        );
    }
    let pack = registered
        .or_else(|| {
            prior.map(|(_, seq, _)| SurveyPack {
                seq,
                id: pick.pack,
                bytes,
                count: ids.len(),
            })
        })
        .expect("exactly one fresh registration or release receipt");
    if pack.bytes != bytes || pack.count != ids.len() {
        return invalid("backup does not match the exact committed pack extent");
    }
    let plan = proof_id(pick.owner, pick.roots, pack, survivors.as_ref());
    if prior.is_some_and(|(old, _, _)| old != plan)
        || pick.expected.is_some_and(|want| want != plan)
    {
        return invalid("guarded pack release does not match the exact pinned plan");
    }

    let name = format!("{}.pack", pack.id);
    let live_stamp = match quarantine::checked_input(&packs, pack) {
        Ok(source) => {
            if prior.is_some_and(|(_, _, finalised)| finalised) {
                return invalid("the live name reappeared after finalized pack release");
            }
            let stamp = same_file::Handle::from_file(source.try_clone()?)?;
            if stamp == backup_stamp {
                return invalid("backup must be an independent file, not a link to the live pack");
            }
            BlobPack::open_inventory(source)?.verify_catalog_identity(pack.id)?;
            Some(stamp)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound && prior.is_some() => None,
        Err(err) => return Err(err),
    };
    if registered.is_some() {
        if snap
            .locators
            .iter()
            .chain(&snap.routes)
            .any(|(id, (seq, _))| *seq == pack.seq && ids.binary_search(id).is_err())
        {
            return invalid(
                "selected pack has unrelated catalog routes outside its verified index",
            );
        }
        if ids.iter().any(|key| {
            snap.locators.get(key).map(|p| p.0) != Some(pack.seq)
                || snap
                    .routes
                    .get(key)
                    .or_else(|| snap.locators.get(key))
                    .map(|p| p.0)
                    != Some(pack.seq)
        }) {
            return invalid("not every selected record has both routes exclusively in this pack");
        }
        for other in snap.packs.iter().filter(|other| {
            other.seq != pack.seq && survivors.as_ref().is_none_or(|keep| other.id != keep.id)
        }) {
            let remaining = quarantine::checked_open(&packs, *other)?;
            if remaining
                .indexed_spans()
                .any(|(key, _)| ids.binary_search(&key).is_ok())
            {
                return invalid(
                    "selected pack has records also present in another registered pack",
                );
            }
        }
    }
    let attached = survivors
        .as_ref()
        .and_then(|keep| snap.packs.iter().find(|row| row.id == keep.id).copied());
    if let (Some(keep), Some(row)) = (&survivors, attached) {
        let mut check = quarantine::checked_open(&packs, row)?;
        if row.bytes != keep.bytes || row.count != keep.ids.len() {
            return invalid("registered survivor pack does not match its exact extent");
        }
        check.verify_catalog_identity(keep.id)?;
        if registered.is_none()
            && keep.ids.iter().any(|id| {
                snap.locators.get(id).map(|route| route.0) != Some(row.seq)
                    || snap
                        .routes
                        .get(id)
                        .or_else(|| snap.locators.get(id))
                        .map(|route| route.0)
                        != Some(row.seq)
            })
        {
            return invalid("a published survivor route is no longer exact");
        }
    } else if survivors.is_some() && registered.is_none() {
        return invalid("the survivor pack is missing after guarded replacement");
    }
    verify_roots_excluding(&discarded)?;

    let mut removed = false;
    let done = prior.is_some_and(|(_, _, finalised)| finalised);
    if pick.expected.is_some() && !done {
        verified_backup.sync_all()?;
        fs::File::open(backup.parent().expect("canonical backup parent"))?.sync_all()?;
        check_backup()?;
        if registered.is_some() {
            if let Some(keep) = survivors.as_ref().filter(|_| attached.is_none()) {
                keep.stage(pool_path)?;
            }
            if survivors.is_some() {
                cut("survivors-durable");
            }
            remove_routes(&catalog, plan, pack, survivors.as_ref())?;
        }
        cut("routes-durable");
        verify_roots_excluding(&discarded)?;
        check_backup()?;
        if let Some(stamp) = live_stamp {
            let live = quarantine::checked_input(&packs, pack)?;
            if same_file::Handle::from_file(live.try_clone()?)? != stamp {
                return invalid("the old live pack name changed during the guarded release");
            }
            BlobPack::open_inventory(live)?.verify_catalog_identity(pack.id)?;
            check_backup()?;
            packs.remove_file(&name)?;
            removed = true;
        }
        cut("name-unlinked");
        packs.open(".")?.into_std().sync_all()?;
        cut("name-durable");
        finalize(&catalog, pack.id, plan)?;
    }
    Ok(UnseenPackRelease {
        plan: plan.to_string(),
        pack: pack.id.to_string(),
        bytes,
        records: ids.len(),
        registered_before: registered.is_some(),
        live_name_removed: removed,
        released: done || pick.expected.is_some(),
        survivor_pack: survivors.as_ref().map(|keep| keep.id.to_string()),
        survivor_records: survivors.as_ref().map(|keep| keep.ids.len()),
    })
}

fn cut(_name: &str) {
    #[cfg(test)]
    if std::env::var("RAVEL_UNSEEN_PACK_RELEASE_CUT")
        .ok()
        .as_deref()
        == Some(_name)
    {
        std::process::exit(73);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        blob_pack::PackEncoding, format::Identity, repository::Repository, shared_pool::SharedPool,
    };
    use std::{path::PathBuf, process::Command};

    #[test]
    fn unseen_pack_cut_child() {
        let Some(bank) = std::env::var_os("RAVEL_TEST_UNSEEN_PACK_BANK") else {
            return;
        };
        let backup = PathBuf::from(std::env::var_os("RAVEL_TEST_UNSEEN_PACK_BACKUP").unwrap());
        let encoded = std::env::var("RAVEL_TEST_UNSEEN_PACK_PINS").unwrap();
        let mut s = encoded.split(',');
        let keep = std::env::var_os("RAVEL_TEST_UNSEEN_PACK_SURVIVORS").map(PathBuf::from);
        SharedPool::release_unseen_pack_with_survivors(
            Path::new(&bank),
            s.next().unwrap().parse().unwrap(),
            s.next().unwrap().parse().unwrap(),
            s.next().unwrap().parse().unwrap(),
            &backup,
            keep.as_deref(),
            Some(s.next().unwrap().parse().unwrap()),
        )
        .unwrap();
        panic!("unseen pack child did not reach its selected process cut");
    }

    #[test]
    fn exact_external_backup_fences_packed_reclamation_and_replays_every_cut() {
        for phase in [
            "before-commit",
            "routes-durable",
            "name-unlinked",
            "name-durable",
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let at = tmp.path();
            let bank = at.join("bank");
            let member = at.join("member");
            fs::create_dir(&member).unwrap();
            let pool = SharedPool::initialize_guarded(&bank).unwrap();
            let pool_id = pool.id();
            let repo = Repository::initialize_shared(&member, &pool).unwrap();
            let kept = b"preserved by its enrolled repository";
            fs::write(member.join("kept"), kept).unwrap();
            repo.stage_files(vec!["kept".parse().unwrap()]).unwrap();
            let commit = repo
                .commit_staged(
                    &"main".parse().unwrap(),
                    Identity {
                        name: b"Fixture".to_vec(),
                        email: b"fixture@example.test".to_vec(),
                        seconds: 1,
                        offset_minutes: 0,
                    },
                    b"retained root".to_vec(),
                )
                .unwrap();
            let head = repo.read_branch(&"main".parse().unwrap()).unwrap();
            assert_eq!(head, Some(commit));
            let kept = crate::object::blob_id(kept);
            let a = vec![b'A'; 160 << 10];
            let b = vec![b'B'; 180 << 10];
            let a = repo.pool().put_blob(a.as_slice(), a.len() as u64).unwrap();
            let b = repo.pool().put_blob(b.as_slice(), b.len() as u64).unwrap();
            let independent = at.join("verified-backup.pack");
            let retained = at.join("retained.pack");
            let attach = |path: &Path, ids| -> ObjectId {
                BlobPack::write_encoded(repo.pool(), ids, path, PackEncoding::Compact).unwrap();
                repo.pool()
                    .attach_blob_pack(path)
                    .unwrap()
                    .pack
                    .parse()
                    .unwrap()
            };
            let candidate = attach(&independent, vec![a, b]);
            let unrelated = repo
                .pool()
                .put_blob(b"unrelated loose control".as_slice(), 23)
                .unwrap();
            let retained_pack = attach(&retained, vec![kept, unrelated]);
            let duplicate = if phase == "before-commit" {
                let duplicate = at.join("overlap.pack");
                BlobPack::write_encoded(repo.pool(), vec![a], &duplicate, PackEncoding::Raw)
                    .unwrap();
                Some(
                    repo.pool()
                        .attach_blob_pack(&duplicate)
                        .unwrap()
                        .pack
                        .parse()
                        .unwrap(),
                )
            } else {
                None
            };
            for id in [a, b] {
                let name = id.to_string();
                // Disposable fixture construction: simulate a packed-only
                // initial population before the guarded operation.
                fs::remove_file(bank.join("objects").join(&name[..2]).join(&name[2..])).unwrap();
                repo.pool().verify_blob(id).unwrap();
            }
            let roots: ObjectId = pool
                .audit_frozen_roots(true)
                .unwrap()
                .frozen_root_capture
                .unwrap()
                .root_set
                .parse()
                .unwrap();
            drop(repo);
            drop(pool);
            if let Some(duplicate) = duplicate {
                let rejected = SharedPool::release_unseen_pack(
                    &bank,
                    pool_id,
                    roots,
                    candidate,
                    &independent,
                    None,
                )
                .unwrap_err();
                assert!(rejected.to_string().contains("also present"));
                let regular =
                    SharedPool::quarantine_guarded_pack(&bank, pool_id, roots, duplicate, None)
                        .unwrap();
                SharedPool::quarantine_guarded_pack(
                    &bank,
                    pool_id,
                    roots,
                    duplicate,
                    Some(regular.plan.parse().unwrap()),
                )
                .unwrap();
            }
            if phase == "before-commit" {
                // A deliberately inconsistent disposable catalog must not
                // lose an unrelated (not retained) route during release.
                let db = database(&bank.join("packs"), false).unwrap();
                db.execute_batch(
                    "CREATE TABLE IF NOT EXISTS packed_routes(
                    blob BLOB PRIMARY KEY REFERENCES packed_blobs(blob),
                    pack INTEGER NOT NULL REFERENCES packs(seq)
                ) WITHOUT ROWID, STRICT;",
                )
                .unwrap();
                db.execute(
                    "INSERT INTO packed_routes SELECT ?1,seq FROM packs WHERE identity=?2",
                    params![&unrelated.0[..], &candidate.0[..]],
                )
                .unwrap();
                let rejected = SharedPool::release_unseen_pack(
                    &bank,
                    pool_id,
                    roots,
                    candidate,
                    &independent,
                    None,
                )
                .unwrap_err();
                assert!(rejected.to_string().contains("unrelated catalog routes"));
                assert_eq!(
                    db.execute(
                        "DELETE FROM packed_routes WHERE blob=?1",
                        [&unrelated.0[..]]
                    )
                    .unwrap(),
                    1
                );
            }
            let live = bank.join("packs").join(format!("{candidate}.pack"));
            let hard_link = at.join("not-independent.pack");
            fs::hard_link(&live, &hard_link).unwrap();
            assert!(
                SharedPool::release_unseen_pack(&bank, pool_id, roots, candidate, &hard_link, None)
                    .is_err()
            );
            assert!(
                SharedPool::release_unseen_pack(
                    &bank,
                    pool_id,
                    roots,
                    retained_pack,
                    &retained,
                    None
                )
                .is_err()
            );
            fs::remove_file(&hard_link).unwrap();
            let pending = SharedPool::release_unseen_pack(
                &bank,
                pool_id,
                roots,
                candidate,
                &independent,
                None,
            )
            .unwrap();
            assert!(pending.registered_before && !pending.released && live.is_file());
            assert_eq!(pending.records, 2);
            let plan = pending.plan.parse().unwrap();
            assert!(
                SharedPool::release_unseen_pack(
                    &bank,
                    pool_id,
                    roots,
                    candidate,
                    &independent,
                    Some(ObjectId([0; 32]))
                )
                .is_err()
            );

            let child = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "pack_catalog::unseen::tests::unseen_pack_cut_child",
                ])
                .env("RAVEL_TEST_UNSEEN_PACK_BANK", &bank)
                .env("RAVEL_TEST_UNSEEN_PACK_BACKUP", &independent)
                .env(
                    "RAVEL_TEST_UNSEEN_PACK_PINS",
                    format!("{pool_id},{roots},{candidate},{plan}"),
                )
                .env("RAVEL_UNSEEN_PACK_RELEASE_CUT", phase)
                .status()
                .unwrap();
            assert_eq!(child.code(), Some(73), "interruption {phase}");

            let reader = Repository::open(&member).unwrap();
            reader.verify(true).unwrap();
            assert_eq!(reader.read_branch(&"main".parse().unwrap()).unwrap(), head);
            if phase == "before-commit" {
                assert!(live.is_file());
                reader.pool().verify_blob(a).unwrap();
            } else {
                assert!(reader.pool().verify_blob(a).is_err());
            }
            drop(reader);
            let release = SharedPool::release_unseen_pack(
                &bank,
                pool_id,
                roots,
                candidate,
                &independent,
                Some(plan),
            )
            .unwrap();
            assert!(release.released && !live.exists());
            let repeat = SharedPool::release_unseen_pack(
                &bank,
                pool_id,
                roots,
                candidate,
                &independent,
                Some(plan),
            )
            .unwrap();
            assert!(repeat.released && !repeat.live_name_removed);
            let receiver = at.join("recovery");
            fs::create_dir(&receiver).unwrap();
            let recovery = Repository::initialize(&receiver).unwrap();
            recovery.pool().attach_blob_pack(&independent).unwrap();
            for id in [a, b] {
                recovery.pool().verify_blob(id).unwrap();
            }
            let repo = Repository::open(&member).unwrap();
            repo.pool().attach_blob_pack(&independent).unwrap();
            drop(repo);
            assert!(
                SharedPool::release_unseen_pack(
                    &bank,
                    pool_id,
                    roots,
                    candidate,
                    &independent,
                    Some(plan)
                )
                .is_err()
            );
            assert!(live.is_file());
        }
    }
    #[test]
    fn guarded_mixed_pack_rewrite_keeps_rooted_payloads_and_recovers_every_cut() {
        for phase in [
            "survivors-durable",
            "before-commit",
            "routes-durable",
            "name-unlinked",
            "name-durable",
        ] {
            let temp = tempfile::tempdir().unwrap();
            let at = temp.path();
            let bank = at.join("bank");
            let worktree = at.join("member");
            fs::create_dir(&worktree).unwrap();
            let pool = SharedPool::initialize_guarded(&bank).unwrap();
            let pool_id = pool.id();
            let repo = Repository::initialize_shared(&worktree, &pool).unwrap();
            let keep_bytes = vec![b'K'; 200 << 10];
            let dead_bytes = vec![b'D'; 190 << 10];
            fs::write(worktree.join("kept"), &keep_bytes).unwrap();
            repo.stage_files(vec!["kept".parse().unwrap()]).unwrap();
            let tip = repo
                .commit_staged(
                    &"main".parse().unwrap(),
                    Identity {
                        name: b"Fixture".to_vec(),
                        email: b"fixture@example.test".to_vec(),
                        seconds: 1,
                        offset_minutes: 0,
                    },
                    b"pack survival".to_vec(),
                )
                .unwrap();
            let keep = crate::object::blob_id(&keep_bytes);
            let dead = repo
                .pool()
                .put_blob(dead_bytes.as_slice(), dead_bytes.len() as u64)
                .unwrap();
            let backup = at.join("complete.pack");
            let survivors = at.join("only-retained.pack");
            let wrong = at.join("wrong.pack");
            for (file, ids) in [
                (&backup, vec![keep, dead]),
                (&survivors, vec![keep]),
                (&wrong, vec![dead]),
            ] {
                BlobPack::write_encoded(repo.pool(), ids, file, PackEncoding::Compact).unwrap();
            }
            let original: ObjectId = repo
                .pool()
                .attach_blob_pack(&backup)
                .unwrap()
                .pack
                .parse()
                .unwrap();
            let expected_survivor = BlobPack::open(&survivors)
                .unwrap()
                .checked_pack_identity()
                .unwrap();
            for id in [keep, dead] {
                let hex = id.to_string();
                fs::remove_file(bank.join("objects").join(&hex[..2]).join(&hex[2..])).unwrap();
            }
            let roots: ObjectId = pool
                .audit_frozen_roots(true)
                .unwrap()
                .frozen_root_capture
                .unwrap()
                .root_set
                .parse()
                .unwrap();
            drop(repo);
            drop(pool);

            if phase == "routes-durable" {
                let db = database(&bank.join("packs"), false).unwrap();
                db.execute_batch(
                    "CREATE TABLE packed_routes(
                    blob BLOB PRIMARY KEY REFERENCES packed_blobs(blob),
                    pack INTEGER NOT NULL REFERENCES packs(seq)
                ) WITHOUT ROWID, STRICT;",
                )
                .unwrap();
                db.execute(
                    "INSERT INTO packed_routes SELECT ?1,seq FROM packs WHERE identity=?2",
                    params![&keep.0[..], &original.0[..]],
                )
                .unwrap();
            }

            assert!(
                SharedPool::release_unseen_pack(&bank, pool_id, roots, original, &backup, None)
                    .is_err()
            );
            assert!(
                SharedPool::release_unseen_pack_with_survivors(
                    &bank,
                    pool_id,
                    roots,
                    original,
                    &backup,
                    Some(&wrong),
                    None
                )
                .is_err()
            );
            let expected = SharedPool::release_unseen_pack_with_survivors(
                &bank,
                pool_id,
                roots,
                original,
                &backup,
                Some(&survivors),
                None,
            )
            .unwrap();
            assert_eq!(expected.survivor_records, Some(1));
            assert_eq!(
                expected.survivor_pack.as_deref(),
                Some(expected_survivor.to_string().as_str())
            );
            assert!(
                !bank
                    .join("packs")
                    .join(format!("{expected_survivor}.pack"))
                    .exists()
            );
            let plan = expected.plan.parse().unwrap();
            let child = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "pack_catalog::unseen::tests::unseen_pack_cut_child",
                ])
                .env("RAVEL_TEST_UNSEEN_PACK_BANK", &bank)
                .env("RAVEL_TEST_UNSEEN_PACK_BACKUP", &backup)
                .env("RAVEL_TEST_UNSEEN_PACK_SURVIVORS", &survivors)
                .env(
                    "RAVEL_TEST_UNSEEN_PACK_PINS",
                    format!("{pool_id},{roots},{original},{plan}"),
                )
                .env("RAVEL_UNSEEN_PACK_RELEASE_CUT", phase)
                .status()
                .unwrap();
            assert_eq!(child.code(), Some(73), "process cut {phase}");

            let reader = Repository::open(&worktree).unwrap();
            assert_eq!(
                reader.read_branch(&"main".parse().unwrap()).unwrap(),
                Some(tip)
            );
            reader.verify(true).unwrap();
            reader.pool().verify_blob(keep).unwrap();
            drop(reader);
            let completed = SharedPool::release_unseen_pack_with_survivors(
                &bank,
                pool_id,
                roots,
                original,
                &backup,
                Some(&survivors),
                Some(plan),
            )
            .unwrap();
            assert!(completed.released);
            assert!(!bank.join("packs").join(format!("{original}.pack")).exists());
            assert!(
                bank.join("packs")
                    .join(format!("{expected_survivor}.pack"))
                    .exists()
            );
            let reader = Repository::open(&worktree).unwrap();
            reader.verify(true).unwrap();
            reader.pool().verify_blob(keep).unwrap();
            assert!(reader.pool().verify_blob(dead).is_err());
            let mut image = BlobPack::open(&backup).unwrap();
            image.verify_catalog_identity(original).unwrap();
            assert!(image.indexed_spans().any(|(id, _)| id == dead));
        }
    }
}
