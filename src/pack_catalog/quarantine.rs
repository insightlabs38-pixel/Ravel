//! Guarded retirement of a fully superseded physical pack. A live pack name
//! can only disappear after the archived copy and new catalog are durable.
use super::{SurveyPack, catalog_snapshot, invalid};
use crate::{
    blob_pack::BlobPack,
    object::ObjectId,
    repository::{database, database_read_only, sql_error},
};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, DirBuilder, DirBuilderExt, OpenOptions, OpenOptionsExt};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use std::{collections::BTreeMap, io, path::Path};
use uuid::Uuid;

const QUARANTINE: &str = "pack-quarantine";
const QUARANTINE_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS pack_quarantines(
    identity BLOB PRIMARY KEY CHECK(length(identity)=32),
    plan BLOB NOT NULL CHECK(length(plan)=32),
    bytes INTEGER NOT NULL CHECK(bytes>0),
    entries INTEGER NOT NULL CHECK(entries BETWEEN 1 AND 1000000),
    moved_legacy INTEGER NOT NULL CHECK(moved_legacy>=0)
) WITHOUT ROWID, STRICT;";

#[derive(Debug, Serialize)]
pub struct PackQuarantine {
    pub plan: String,
    pub pack: String,
    pub pack_file_bytes: u64,
    pub moved_legacy_locators: usize,
    pub registered_before: bool,
    pub applied: bool,
    pub archived_name: String,
}

struct Plan {
    id: ObjectId,
    pack: SurveyPack,
    /// Sorted by content ID. The surviving original owner may not be active.
    replacements: BTreeMap<ObjectId, SurveyPack>,
}

fn fresh_plan(
    directory: &Dir,
    catalog: &Path,
    pool: Uuid,
    roots: ObjectId,
    id: ObjectId,
) -> io::Result<Option<Plan>> {
    let snapshot = catalog_snapshot(directory, catalog)?;
    let Some(pack) = snapshot.packs.iter().find(|pack| pack.id == id).copied() else {
        return Ok(None);
    };
    if snapshot
        .routes
        .values()
        .any(|(route, _)| *route == pack.seq)
    {
        return invalid("selected pack still has active routes");
    }
    let mut needed = snapshot
        .locators
        .iter()
        .filter_map(|(&object, &(seq, _))| (seq == pack.seq).then_some(object))
        .collect::<std::collections::BTreeSet<_>>();
    if needed
        .iter()
        .any(|object| !snapshot.routes.contains_key(object))
    {
        return invalid("selected pack still has active legacy routes");
    }
    let mut replacements = BTreeMap::new();
    for alternate in snapshot
        .packs
        .into_iter()
        .filter(|other| other.seq != pack.seq)
    {
        if needed.is_empty() {
            break;
        }
        let file = checked_open(directory, alternate)?;
        let matches = file
            .indexed_spans()
            .filter_map(|(id, _)| needed.remove(&id).then_some(id));
        for id in matches {
            replacements.insert(id, alternate);
        }
    }
    if !needed.is_empty() {
        return invalid("cannot preserve the original locator for every retiring Blob");
    }
    let mut hash = blake3::Hasher::new();
    hash.update(b"RAVEL\0PACK-QUARANTINE-PLAN\0v1\0");
    hash.update(pool.as_bytes());
    hash.update(&roots.0);
    hash.update(&pack.id.0);
    hash.update(&pack.seq.to_le_bytes());
    hash.update(&pack.bytes.to_le_bytes());
    hash.update(&(replacements.len() as u64).to_le_bytes());
    for (blob, alternate) in &replacements {
        hash.update(&blob.0);
        hash.update(&alternate.id.0);
        hash.update(&alternate.seq.to_le_bytes());
    }
    Ok(Some(Plan {
        id: ObjectId(*hash.finalize().as_bytes()),
        pack,
        replacements,
    }))
}

fn checked_open(dir: &Dir, pack: SurveyPack) -> io::Result<BlobPack> {
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
    let input = dir.open_with(format!("{}.pack", pack.id), &options)?;
    let meta = input.metadata()?;
    if !meta.is_file() || meta.len() != pack.bytes {
        return invalid("quarantine pack does not match its committed physical length");
    }
    let answer = BlobPack::open_inventory(input.into_std())?;
    if answer.len() != pack.count {
        return invalid("quarantine pack does not match its committed record count");
    }
    Ok(answer)
}

struct Prior {
    plan: ObjectId,
    pack: SurveyPack,
    moved_legacy: usize,
}

fn existing_plan(db: &Connection, id: ObjectId) -> io::Result<Prior> {
    let table: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='pack_quarantines')",
        [], |r| r.get(0),
    ).map_err(sql_error)?;
    if !table {
        return invalid("pack is neither registered nor previously quarantined");
    }
    db.query_row(
        "SELECT plan,bytes,entries,moved_legacy FROM pack_quarantines WHERE identity=?1",
        [&id.0[..]],
        |r| {
            Ok(Prior {
                plan: ObjectId(r.get(0)?),
                pack: SurveyPack {
                    seq: 0,
                    id,
                    bytes: r.get(1)?,
                    count: r.get(2)?,
                },
                moved_legacy: r.get(3)?,
            })
        },
    )
    .optional()
    .map_err(sql_error)?
    .ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "selected pack has no exact quarantine receipt",
        )
    })
}

fn sync_dir(dir: &Dir) -> io::Result<()> {
    dir.open(".")?.into_std().sync_all()
}

fn shelf(root: &Dir, create: bool) -> io::Result<Dir> {
    match root.open_dir_nofollow(QUARANTINE) {
        Ok(dir) => Ok(dir),
        Err(error) if create && error.kind() == io::ErrorKind::NotFound => {
            let mut builder = DirBuilder::new();
            builder.mode(0o700);
            root.create_dir_with(QUARANTINE, &builder)?;
            sync_dir(root)?;
            root.open_dir_nofollow(QUARANTINE)
        }
        Err(error) => Err(error),
    }
}

fn protect_pack(root: &Dir, packs: &Dir, pack: SurveyPack, fresh: bool) -> io::Result<Dir> {
    let archive = shelf(root, fresh)?;
    let name = format!("{}.pack", pack.id);
    if fresh {
        match packs.hard_link(&name, &archive, &name) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
            Err(error) => return Err(error),
        }
    }
    checked_open(&archive, pack)?.verify_catalog_identity(pack.id)?;
    sync_dir(&archive)?;
    Ok(archive)
}

fn commit_catalog_move(catalog: &Path, plan: &Plan) -> io::Result<()> {
    let mut db = database(catalog, false)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sql_error)?;
    tx.execute_batch(QUARANTINE_SCHEMA).map_err(sql_error)?;
    for (blob, target) in &plan.replacements {
        let changed = tx
            .execute(
                "UPDATE packed_blobs SET pack=?1 WHERE blob=?2 AND pack=?3",
                params![target.seq, &blob.0[..], plan.pack.seq],
            )
            .map_err(sql_error)?;
        if changed != 1 {
            return invalid("original legacy locator changed during quarantine");
        }
    }
    tx.execute(
        "INSERT INTO pack_quarantines VALUES(?1,?2,?3,?4,?5)
         ON CONFLICT(identity) DO UPDATE SET plan=excluded.plan,bytes=excluded.bytes,
         entries=excluded.entries,moved_legacy=excluded.moved_legacy",
        params![
            &plan.pack.id.0[..],
            &plan.id.0[..],
            plan.pack.bytes,
            plan.pack.count,
            plan.replacements.len()
        ],
    )
    .map_err(sql_error)?;
    let removed = tx
        .execute(
            "DELETE FROM packs WHERE seq=?1 AND identity=?2",
            params![plan.pack.seq, &plan.pack.id.0[..]],
        )
        .map_err(sql_error)?;
    if removed != 1 {
        return invalid("selected pack catalog row changed during quarantine");
    }
    #[cfg(test)]
    cut("before-catalog-commit");
    tx.commit().map_err(sql_error)
}

/// Caller holds the compatible exclusive pool lease and has verified all
/// retained roots and physical catalog packs. Repeat the proof after any
/// catalog transaction and before removing its now-unregistered live name.
pub(crate) fn retire(
    root: &Dir,
    path: &Path,
    pool: Uuid,
    roots: ObjectId,
    id: ObjectId,
    expect_plan: Option<ObjectId>,
    verify_roots: impl FnOnce() -> io::Result<()>,
) -> io::Result<PackQuarantine> {
    let packs = root.open_dir_nofollow("packs")?;
    let catalog = path.join("packs");
    let plan = fresh_plan(&packs, &catalog, pool, roots, id)?;
    let (plan_id, pack, moved_legacy) = if let Some(plan) = &plan {
        (plan.id, plan.pack, plan.replacements.len())
    } else {
        let prior = existing_plan(&database_read_only(&catalog)?, id)?;
        (prior.plan, prior.pack, prior.moved_legacy)
    };
    let name = format!("{id}.pack");
    if plan.is_none() && expect_plan.is_none() {
        // A stored receipt alone does not make an archive available.
        checked_open(&shelf(root, false)?, pack)?.verify_catalog_identity(pack.id)?;
    }
    if let Some(expected) = expect_plan {
        if expected != plan_id {
            return invalid("quarantine plan does not match the expected receipt");
        }
        // After this barrier a complete second name for the immutable
        // file exists outside the catalog's live pack namespace.
        let _archive = protect_pack(root, &packs, pack, plan.is_some())?;
        #[cfg(test)]
        cut("archive-ready");
        if let Some(plan) = &plan {
            commit_catalog_move(&catalog, plan)?;
        }
        #[cfg(test)]
        cut("catalog-moved");
        verify_roots()?;
        // Never remove a replacement or arbitrary file at the old name.
        match checked_open(&packs, pack) {
            Ok(mut old) => {
                old.verify_catalog_identity(id)?;
                drop(old);
                packs.remove_file(&name)?;
                #[cfg(test)]
                cut("before-name-barrier");
                sync_dir(&packs)?;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
        #[cfg(test)]
        cut("name-removed");
    }
    Ok(PackQuarantine {
        plan: plan_id.to_string(),
        pack: id.to_string(),
        pack_file_bytes: pack.bytes,
        moved_legacy_locators: moved_legacy,
        registered_before: plan.is_some(),
        applied: expect_plan.is_some(),
        archived_name: format!("{QUARANTINE}/{name}"),
    })
}

#[cfg(test)]
fn cut(phase: &str) {
    if std::env::var("RAVEL_TEST_PACK_QUARANTINE_CUT").as_deref() == Ok(phase) {
        std::process::exit(99);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        blob_pack::PackEncoding, format::Identity, object::blob_id, repository::Repository,
        shared_pool::SharedPool,
    };
    use std::{fs, process::Command};

    #[test]
    fn guarded_quarantine_preserves_earliest_surviving_locator_at_every_process_cut() {
        for (phase, registered, has_live_name) in [
            ("archive-ready", true, true),
            ("before-catalog-commit", true, true),
            ("catalog-moved", false, true),
            ("before-name-barrier", false, false),
            ("name-removed", false, false),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let at = temp.path();
            let bank = at.join("pool");
            let repo = at.join("member");
            fs::create_dir(&repo).unwrap();
            let pool = SharedPool::initialize_guarded(&bank).unwrap();
            let pool_id = pool.id();
            let repo = Repository::initialize_shared(&repo, &pool).unwrap();
            let bodies = [b"duplicate".as_slice(), b"second blob", b"unrelated copy"];
            for (name, data) in ["a", "b", "c"].into_iter().zip(bodies) {
                fs::write(repo.info().root.join(name), data).unwrap();
            }
            repo.stage_files(
                ["a", "b", "c"]
                    .into_iter()
                    .map(|n| n.parse().unwrap())
                    .collect(),
            )
            .unwrap();
            let branch = "main".parse().unwrap();
            let commit = repo
                .commit_staged(
                    &branch,
                    Identity {
                        name: b"Fixture".to_vec(),
                        email: b"fixture@example.test".to_vec(),
                        seconds: 1,
                        offset_minutes: 0,
                    },
                    b"packed fixture".to_vec(),
                )
                .unwrap();
            let [first, second, extra] = bodies.map(blob_id);
            let attach = |name: &str, ids: Vec<ObjectId>, encoding: PackEncoding| -> ObjectId {
                let path = at.join(name);
                BlobPack::write_encoded(repo.pool(), ids, &path, encoding).unwrap();
                repo.pool()
                    .attach_blob_pack(&path)
                    .unwrap()
                    .pack
                    .parse()
                    .unwrap()
            };
            let old = attach("old.pack", vec![first, second], PackEncoding::Raw);
            let earlier = attach("early.pack", vec![first, extra], PackEncoding::Compact);
            let roots = pool
                .audit_frozen_roots(true)
                .unwrap()
                .frozen_root_capture
                .unwrap()
                .root_set
                .parse()
                .unwrap();
            assert_ne!(old, earlier);
            let repo_path = repo.info().root.clone();
            drop(repo);
            drop(pool);
            assert!(SharedPool::quarantine_guarded_pack(&bank, pool_id, roots, old, None).is_err());
            assert!(!bank.join(QUARANTINE).exists());

            let repo = Repository::open(&repo_path).unwrap();
            let live: ObjectId = repo
                .pool()
                .repack_blobs(&[old, earlier], PackEncoding::Compact)
                .unwrap()
                .target
                .unwrap()
                .parse()
                .unwrap();
            assert!(![old, earlier].contains(&live));
            drop(repo);
            let preview =
                SharedPool::quarantine_guarded_pack(&bank, pool_id, roots, old, None).unwrap();
            assert_eq!(preview.moved_legacy_locators, 2);
            assert!(!preview.applied && preview.registered_before);
            assert!(
                SharedPool::quarantine_guarded_pack(&bank, pool_id, roots, old, Some(live))
                    .is_err()
            );
            assert!(!bank.join(QUARANTINE).exists());
            let plan = preview.plan.parse().unwrap();
            let pinned = format!("{pool_id},{roots},{old},{plan}");
            let child = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "pack_catalog::quarantine::tests::quarantine_cut_child",
                ])
                .env("RAVEL_TEST_PACK_QUARANTINE_CUT", phase)
                .env("RAVEL_TEST_PACK_QUARANTINE_POOL", &bank)
                .env("RAVEL_TEST_PACK_QUARANTINE_PINS", pinned)
                .output()
                .unwrap();
            assert_eq!(child.status.code(), Some(99), "{phase}: {child:?}");
            let path = bank.join("packs").join(format!("{old}.pack"));
            assert_eq!(path.exists(), has_live_name, "{phase}");
            assert!(bank.join(&preview.archived_name).is_file());
            let check =
                SharedPool::quarantine_guarded_pack(&bank, pool_id, roots, old, None).unwrap();
            assert_eq!(check.registered_before, registered, "{phase}");
            let repo = Repository::open(&repo_path).unwrap();
            assert_eq!(repo.read_branch(&branch).unwrap(), Some(commit));
            repo.verify_commit_closure(commit).unwrap();
            drop(repo);

            let done = SharedPool::quarantine_guarded_pack(&bank, pool_id, roots, old, Some(plan))
                .unwrap();
            assert!(done.applied && !path.exists(), "{phase}");
            assert_eq!(
                fs::read(bank.join(&preview.archived_name)).unwrap(),
                fs::read(at.join("old.pack")).unwrap()
            );
            let db = database_read_only(&bank.join("packs")).unwrap();
            let located = |object: ObjectId, active: bool| -> ObjectId {
                let seq = if active { "r.pack" } else { "b.pack" };
                db.query_row(
                    &format!(
                        "SELECT p.identity FROM packed_blobs b
                    JOIN packed_routes r USING(blob) JOIN packs p ON p.seq={seq} WHERE b.blob=?1"
                    ),
                    [&object.0[..]],
                    |row| row.get(0).map(ObjectId),
                )
                .unwrap()
            };
            assert_eq!(located(first, false), earlier);
            assert_eq!(located(first, true), live);
            assert_eq!(located(second, false), live);
            assert!(
                !SharedPool::quarantine_guarded_pack(&bank, pool_id, roots, old, Some(plan))
                    .unwrap()
                    .registered_before
            );
        }
    }

    #[test]
    fn quarantine_cut_child() {
        let Some(bank) = std::env::var_os("RAVEL_TEST_PACK_QUARANTINE_POOL") else {
            return;
        };
        let pins = std::env::var("RAVEL_TEST_PACK_QUARANTINE_PINS").unwrap();
        let mut fields = pins.split(',');
        let pool_id = fields.next().unwrap().parse().unwrap();
        let roots = fields.next().unwrap().parse().unwrap();
        let pack = fields.next().unwrap().parse().unwrap();
        let plan = fields.next().unwrap().parse().unwrap();
        SharedPool::quarantine_guarded_pack(Path::new(&bank), pool_id, roots, pack, Some(plan))
            .unwrap();
        panic!("test process did not reach the expected quarantine boundary");
    }
}
