//! Additive exact pack relayout. Legacy locators and original files remain valid.
use super::{SurveyPack, catalog_snapshot, cut, file, invalid, version};
use crate::{
    blob_pack::{BlobPack, PackEncoding},
    object::ObjectId,
    pool::LoosePool,
    repository::{database, read_pool_id, sql_error},
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
};

const MAX_SOURCES: usize = 16;
const MAX_OBJECTS: usize = 32_768;
const MAX_REPACK_BYTES: u64 = 128 << 20;
const MAX_SOURCE_READ_BYTES: u64 = 512 << 20;

#[derive(Clone, Copy)]
pub struct PackRelayoutLimits {
    /// Physical bytes that may be scanned across the selected source packs.
    pub source_bytes: u64,
    /// Decoded bytes that may enter the replacement pack.
    pub payload_bytes: u64,
}

impl Default for PackRelayoutLimits {
    fn default() -> Self {
        Self {
            source_bytes: MAX_SOURCE_READ_BYTES,
            payload_bytes: MAX_REPACK_BYTES,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct PackRelayout {
    pub sources: Vec<String>,
    pub target: Option<String>,
    pub records: usize,
    pub payload_bytes: u64,
    pub newly_registered_bytes: u64,
}

#[derive(Debug, Serialize)]
pub struct PackRelayoutPreview {
    pub sources: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_id: Option<String>,
    pub active_source_packs: usize,
    pub source_file_bytes: u64,
    pub source_files_verified: bool,
    pub would_repack: bool,
    pub records: usize,
    pub payload_bytes: u64,
    pub replacement_file_upper_bound_bytes: u64,
}

struct VerifiedPlan {
    sources: Vec<String>,
    locators: BTreeMap<ObjectId, i64>,
    route_sources: BTreeMap<i64, ObjectId>,
    active_source_packs: usize,
    source_file_bytes: u64,
    payload_bytes: u64,
    physical: same_file::Handle,
}

impl VerifiedPlan {
    fn would_repack(&self) -> bool {
        self.active_source_packs >= 2
    }

    fn plan_id(&self, root: &Path, encoding: PackEncoding) -> io::Result<Option<ObjectId>> {
        let pool = match read_pool_id(root) {
            Ok(pool) => pool,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let mut h = blake3::Hasher::new();
        h.update(b"RAVEL\0PACK-RELAYOUT-PLAN\0v1\0");
        h.update(pool.as_bytes());
        h.update(&[match encoding {
            PackEncoding::Raw => 0,
            PackEncoding::Compact => 1,
        }]);
        h.update(&(self.sources.len() as u64).to_le_bytes());
        for source in &self.sources {
            h.update(source.as_bytes());
        }
        h.update(&(self.locators.len() as u64).to_le_bytes());
        for (blob, route) in &self.locators {
            let pack = self
                .route_sources
                .get(route)
                .ok_or_else(|| io::Error::other("selected plan route lost its source pack"))?;
            h.update(&blob.0);
            h.update(&pack.0);
        }
        Ok(Some(ObjectId(*h.finalize().as_bytes())))
    }

    fn confirm_shelf(&self, catalog: &Path) -> io::Result<()> {
        if same_file::Handle::from_path(catalog)? != self.physical {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "physical pack shelf changed",
            ));
        }
        Ok(())
    }
}

pub(crate) fn preview(
    root: &Path,
    sources: &[ObjectId],
    encoding: PackEncoding,
    limits: PackRelayoutLimits,
) -> io::Result<PackRelayoutPreview> {
    let checked = checked_plan(root, sources, None, limits)?;
    let writes_replacement = checked.would_repack();
    if writes_replacement {
        checked.confirm_shelf(&root.join("packs"))?;
    }
    let records = if writes_replacement {
        checked.locators.len()
    } else {
        0
    };
    let output = if writes_replacement {
        BlobPack::file_size_if_uncompressed(records, checked.payload_bytes, encoding)?
    } else {
        0
    };
    let plan_id = checked.plan_id(root, encoding)?.map(|id| id.to_string());
    Ok(PackRelayoutPreview {
        sources: checked.sources,
        plan_id,
        active_source_packs: checked.active_source_packs,
        source_file_bytes: checked.source_file_bytes,
        source_files_verified: writes_replacement,
        would_repack: writes_replacement,
        records,
        payload_bytes: checked.payload_bytes,
        replacement_file_upper_bound_bytes: output,
    })
}

pub(super) fn has_routes(db: &Connection) -> io::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='packed_routes')",
        [],
        |r| r.get(0),
    )
    .map_err(sql_error)
}

pub(crate) fn relocate(
    pool: &LoosePool,
    root: &Path,
    sources: &[ObjectId],
    encoding: PackEncoding,
    expected: Option<ObjectId>,
    limits: PackRelayoutLimits,
) -> io::Result<PackRelayout> {
    relocate_with(pool, root, sources, encoding, expected, limits, || {})
}

fn relocate_with(
    pool: &LoosePool,
    root: &Path,
    sources: &[ObjectId],
    encoding: PackEncoding,
    expected: Option<ObjectId>,
    limits: PackRelayoutLimits,
    before_commit: impl FnOnce(),
) -> io::Result<PackRelayout> {
    let plan = checked_plan(root, sources, expected.map(|id| (encoding, id)), limits)?;
    let catalog = root.join("packs");
    let mut receipt = PackRelayout {
        sources: Vec::new(),
        target: None,
        records: 0,
        payload_bytes: 0,
        newly_registered_bytes: 0,
    };
    if !plan.would_repack() {
        receipt.sources = plan.sources;
        return Ok(receipt);
    }
    // Check the same format's framing upper bound before any write. Its
    // logical/physical representation constraints still apply to a larger
    // explicit operator budget.
    BlobPack::file_size_if_uncompressed(plan.locators.len(), plan.payload_bytes, encoding)?;
    let attachment = super::install_generated(root, |stage| {
        BlobPack::write_encoded_stage(
            pool,
            plan.locators.keys().copied().collect(),
            stage,
            encoding,
        )?;
        plan.confirm_shelf(&catalog)
    })?;
    if attachment.entries != plan.locators.len() || attachment.newly_registered != 0 {
        return invalid("replacement pack does not match the selected routes");
    }
    let target: ObjectId = attachment.pack.parse().map_err(io::Error::other)?;
    before_commit();
    plan.confirm_shelf(&catalog)?;
    cut("before-route-switch");
    publish_routes(&catalog, target, &plan.locators)?;
    cut("after-route-switch");
    receipt.sources = plan.sources;
    receipt.target = Some(attachment.pack);
    receipt.records = plan.locators.len();
    receipt.payload_bytes = plan.payload_bytes;
    receipt.newly_registered_bytes = if attachment.new_pack {
        attachment.bytes
    } else {
        0
    };
    Ok(receipt)
}

fn checked_plan(
    root: &Path,
    sources: &[ObjectId],
    expected: Option<(PackEncoding, ObjectId)>,
    limits: PackRelayoutLimits,
) -> io::Result<VerifiedPlan> {
    use cap_fs_ext::DirExt;
    use cap_std::{ambient_authority, fs::Dir};
    let requested = sources.iter().copied().collect::<BTreeSet<_>>();
    if !(2..=MAX_SOURCES).contains(&requested.len()) || requested.len() != sources.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "repack needs 2–16 distinct source pack IDs",
        ));
    }
    let anchored = Dir::open_ambient_dir(root, ambient_authority())?.open_dir_nofollow("packs")?;
    let catalog = root.join("packs");
    let physical = same_file::Handle::from_file(anchored.try_clone()?.into_std_file())?;
    let snapshot = catalog_snapshot(&anchored, &catalog)?;
    let selected: BTreeMap<i64, SurveyPack> = snapshot
        .packs
        .into_iter()
        .filter(|pack| requested.contains(&pack.id))
        .map(|pack| (pack.seq, pack))
        .collect();
    if selected.len() != requested.len() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "source pack is not registered in this pool",
        ));
    }
    let source_file_bytes = selected
        .values()
        .try_fold(0u64, |total, row| total.checked_add(row.bytes))
        .ok_or_else(|| io::Error::other("source pack byte count overflow"))?;
    let mut by_pack = BTreeMap::<i64, Vec<ObjectId>>::new();
    let mut locators = BTreeMap::new();
    for (&id, &(legacy, _)) in &snapshot.locators {
        let seq = snapshot
            .routes
            .get(&id)
            .map_or(legacy, |&(current, _)| current);
        if selected.contains_key(&seq) {
            if locators.len() == MAX_OBJECTS {
                return invalid("repack exceeds the record count budget");
            }
            locators.insert(id, seq);
            by_pack.entry(seq).or_default().push(id);
        }
    }
    let mut plan = VerifiedPlan {
        sources: requested.iter().map(ToString::to_string).collect(),
        locators,
        route_sources: selected.iter().map(|(seq, row)| (*seq, row.id)).collect(),
        active_source_packs: by_pack.len(),
        source_file_bytes,
        payload_bytes: 0,
        physical,
    };
    if let Some((encoding, token)) = expected {
        plan.confirm_shelf(&catalog)?;
        if plan.plan_id(root, encoding)? != Some(token) {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "expected repack plan no longer matches this pool, format or active routes",
            ));
        }
    }
    if !plan.would_repack() {
        // No selected pair contributes active routes; this is a no-op.
        return Ok(plan);
    }
    if plan.source_file_bytes > limits.source_bytes {
        return invalid("source packs exceed the repack scan budget");
    }
    let mut bytes = 0u64;
    for (
        &seq,
        &SurveyPack {
            id,
            bytes: physical,
            count,
            ..
        },
    ) in &selected
    {
        let mut pack = BlobPack::open(&file(&catalog, id))?;
        if pack.physical_len()? != physical || pack.len() != count {
            return invalid("source pack disagrees with its committed record");
        }
        pack.verify_catalog_identity(id)?;
        for &blob in by_pack.get(&seq).into_iter().flatten() {
            bytes = bytes
                .checked_add(pack.record_length(blob)?)
                .filter(|n| *n <= limits.payload_bytes)
                .ok_or_else(|| io::Error::other("repack exceeds the decoded payload budget"))?;
        }
    }
    plan.payload_bytes = bytes;
    Ok(plan)
}

fn publish_routes(
    catalog: &Path,
    target: ObjectId,
    expected: &BTreeMap<ObjectId, i64>,
) -> io::Result<()> {
    let mut db = database(catalog, false)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sql_error)?;
    if version(&tx)? != 1 {
        return invalid("unknown packed Blob catalog version");
    }
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS packed_routes(
        blob BLOB PRIMARY KEY REFERENCES packed_blobs(blob),
        pack INTEGER NOT NULL REFERENCES packs(seq)
    ) WITHOUT ROWID, STRICT;",
    )
    .map_err(sql_error)?;
    let seq = tx
        .query_row(
            "SELECT seq FROM packs WHERE identity=?1",
            [&target.0[..]],
            |r| r.get::<_, i64>(0),
        )
        .optional()
        .map_err(sql_error)?
        .ok_or_else(|| io::Error::other("replacement pack was not attached"))?;
    {
        let mut current = tx
            .prepare(
                "SELECT COALESCE(r.pack,b.pack) FROM packed_blobs b
            LEFT JOIN packed_routes r USING(blob) WHERE b.blob=?1",
            )
            .map_err(sql_error)?;
        let mut select = tx
            .prepare(
                "INSERT INTO packed_routes(blob,pack) VALUES(?1,?2)
            ON CONFLICT(blob) DO UPDATE SET pack=excluded.pack",
            )
            .map_err(sql_error)?;
        for (id, prior) in expected {
            let old = current
                .query_row([&id.0[..]], |r| r.get::<_, i64>(0))
                .optional()
                .map_err(sql_error)?;
            if old != Some(*prior) {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "selected packed routes changed before publication",
                ));
            }
            select.execute(params![&id.0[..], seq]).map_err(sql_error)?;
        }
    }
    tx.commit().map_err(sql_error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cap_std::{ambient_authority, fs::Dir};
    use std::{collections::HashSet, fs, process::Command};

    struct Fixture {
        temp: tempfile::TempDir,
        sources: [ObjectId; 2],
        retained: Vec<(ObjectId, Vec<u8>)>,
    }

    impl Fixture {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let mut retained = Vec::new();
            let pool = LoosePool::open(temp.path()).unwrap();
            let mut sources = Vec::new();
            for group in 0..2u8 {
                let mut ids = Vec::new();
                for n in 0..8 {
                    let data = vec![group * 8 + n; 131_072];
                    let id = pool.put_blob(&data[..], data.len() as u64).unwrap();
                    retained.push((id, data));
                    ids.push(id);
                }
                let donor = temp.path().join(format!("donor-{group}.pack"));
                BlobPack::write(&pool, ids, &donor).unwrap();
                sources.push(pool.attach_blob_pack(&donor).unwrap().pack.parse().unwrap());
            }
            // Exercise packed reads in a disposable fixture, never actual loose retirement.
            for (id, _) in &retained {
                let id = id.to_string();
                fs::remove_file(temp.path().join("objects").join(&id[..2]).join(&id[2..])).unwrap();
            }
            Self {
                temp,
                sources: sources.try_into().unwrap(),
                retained,
            }
        }
        fn root(&self) -> &Path {
            self.temp.path()
        }
        fn catalog(&self) -> std::path::PathBuf {
            self.root().join("packs")
        }
        fn original_data_is_readable(&self, pool: &LoosePool) {
            for (id, expected) in &self.retained {
                let mut actual = Vec::new();
                pool.copy_blob(*id, &mut actual).unwrap();
                assert_eq!(actual, *expected);
            }
            assert!(
                self.sources
                    .iter()
                    .all(|id| file(&self.catalog(), *id).is_file())
            );
        }
        fn audit_routes(&self) -> usize {
            let catalog = self.catalog();
            let anchored = Dir::open_ambient_dir(&catalog, ambient_authority()).unwrap();
            let retained = self
                .retained
                .iter()
                .map(|row| row.0)
                .collect::<HashSet<_>>();
            let result = super::super::inventory(&anchored, &catalog, true, &retained).unwrap();
            assert_eq!(result.1, self.retained.len());
            assert_eq!(result.0.distinct_blobs, self.retained.len());
            result.0.relocated_blobs
        }
    }

    #[test]
    fn verified_preview_keeps_catalog_bytes_and_predicts_the_raw_replacement() {
        for encoding in [PackEncoding::Raw, PackEncoding::Compact] {
            let f = Fixture::new();
            let pool = LoosePool::open(f.root()).unwrap();
            let catalog = f.catalog();
            let contents = || {
                fs::read_dir(&catalog)
                    .unwrap()
                    .map(|item| item.unwrap().file_name())
                    .collect::<BTreeSet<_>>()
            };
            let before = contents();
            let exact_state = fs::read(catalog.join("state.sqlite")).unwrap();
            let preview = pool.preview_repack_blobs(&f.sources, encoding).unwrap();
            assert!(preview.would_repack && preview.source_files_verified);
            assert_eq!(preview.active_source_packs, 2);
            assert_eq!(preview.records, f.retained.len());
            assert_eq!(preview.payload_bytes, 2 << 20);
            assert_eq!(
                preview.source_file_bytes,
                f.sources
                    .iter()
                    .map(|id| fs::metadata(file(&catalog, *id)).unwrap().len())
                    .sum::<u64>()
            );
            assert_eq!(contents(), before);
            assert_eq!(fs::read(catalog.join("state.sqlite")).unwrap(), exact_state);
            assert_eq!(f.audit_routes(), 0);

            let actual = pool.repack_blobs(&f.sources, encoding).unwrap();
            assert_eq!(actual.records, preview.records);
            assert_eq!(actual.payload_bytes, preview.payload_bytes);
            assert!(actual.newly_registered_bytes > 0);
            if encoding == PackEncoding::Raw {
                assert_eq!(
                    actual.newly_registered_bytes,
                    preview.replacement_file_upper_bound_bytes
                );
            } else {
                assert!(actual.newly_registered_bytes < preview.replacement_file_upper_bound_bytes);
            }
            f.original_data_is_readable(&pool);
            let state = fs::read(catalog.join("state.sqlite")).unwrap();
            let after = contents();
            let no_op = pool.preview_repack_blobs(&f.sources, encoding).unwrap();
            assert!(!no_op.would_repack && !no_op.source_files_verified);
            assert_eq!(no_op.records, 0);
            assert_eq!(no_op.replacement_file_upper_bound_bytes, 0);
            assert_eq!(contents(), after);
            assert_eq!(fs::read(catalog.join("state.sqlite")).unwrap(), state);
        }
    }

    #[test]
    fn exact_preview_binds_pool_and_routes_but_not_unrelated_catalog_entries() {
        let f = Fixture::new();
        let equivalent = Fixture::new();
        for root in [f.root(), equivalent.root()] {
            fs::write(root.join("ID"), uuid::Uuid::new_v4().to_string()).unwrap();
        }
        let pool = LoosePool::open(f.root()).unwrap();
        let peer = LoosePool::open(equivalent.root()).unwrap();
        assert_eq!(f.sources, equivalent.sources);
        let preview = pool
            .preview_repack_blobs(&f.sources, PackEncoding::Raw)
            .unwrap();
        let expected: ObjectId = preview.plan_id.unwrap().parse().unwrap();
        let peer_preview = peer
            .preview_repack_blobs(&equivalent.sources, PackEncoding::Raw)
            .unwrap();
        assert_ne!(
            peer_preview.plan_id.as_deref(),
            Some(expected.to_string().as_str())
        );

        let catalog = f.catalog();
        let state = fs::read(catalog.join("state.sqlite")).unwrap();
        for (encoding, plan) in [
            (PackEncoding::Compact, expected),
            (
                PackEncoding::Raw,
                peer_preview.plan_id.unwrap().parse().unwrap(),
            ),
        ] {
            let refused = pool
                .repack_blobs_at(&f.sources, encoding, Some(plan))
                .unwrap_err();
            assert_eq!(refused.kind(), io::ErrorKind::WouldBlock);
            assert_eq!(fs::read(catalog.join("state.sqlite")).unwrap(), state);
        }

        let unrelated = pool.put_blob(&b"unrelated"[..], 9).unwrap();
        let unrelated_file = f.root().join("unrelated.pack");
        BlobPack::write(&pool, vec![unrelated], &unrelated_file).unwrap();
        pool.attach_blob_pack(&unrelated_file).unwrap();
        let same = pool
            .preview_repack_blobs(&f.sources, PackEncoding::Raw)
            .unwrap();
        assert_eq!(same.plan_id.as_deref(), Some(expected.to_string().as_str()));
        assert_eq!(
            pool.repack_blobs_at(&f.sources, PackEncoding::Raw, Some(expected))
                .unwrap()
                .records,
            16
        );
        let state = fs::read(catalog.join("state.sqlite")).unwrap();
        assert_eq!(
            pool.repack_blobs_at(&f.sources, PackEncoding::Raw, Some(expected))
                .unwrap_err()
                .kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(fs::read(catalog.join("state.sqlite")).unwrap(), state);
        assert!(
            !pool
                .preview_repack_blobs(&f.sources, PackEncoding::Raw)
                .unwrap()
                .would_repack
        );
        f.original_data_is_readable(&pool);
    }

    #[test]
    fn repack_cut_child() {
        let Some(root) = std::env::var_os("RAVEL_TEST_REPACK_ROOT") else {
            return;
        };
        let root = Path::new(&root);
        let pool = LoosePool::open(root).unwrap();
        let list = std::env::var("RAVEL_TEST_REPACK_SOURCES").unwrap();
        let sources = list
            .split(',')
            .map(|raw| raw.parse().unwrap())
            .collect::<Vec<_>>();
        pool.repack_blobs(&sources, PackEncoding::Raw).unwrap();
        panic!("expected real process cut in packed route change");
    }

    #[test]
    fn generated_repack_has_one_recoverable_stage_before_registration() {
        let f = Fixture::new();
        let pool = LoosePool::open(f.root()).unwrap();
        let preview = pool
            .preview_repack_blobs(&f.sources, PackEncoding::Raw)
            .unwrap();
        let root_entries = || {
            fs::read_dir(f.root())
                .unwrap()
                .map(|row| row.unwrap().file_name())
                .collect::<BTreeSet<_>>()
        };
        let before = root_entries();
        let sources = f
            .sources
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "pack_catalog::relayout::tests::repack_cut_child"])
            .env("RAVEL_TEST_REPACK_ROOT", f.root())
            .env("RAVEL_TEST_REPACK_SOURCES", sources)
            .env("RAVEL_TEST_LIVE_PACK_CUT", "staged-payload")
            .status()
            .unwrap();
        assert_eq!(child.code(), Some(77));
        assert_eq!(root_entries(), before);
        let abandoned = pool.inspect_pack_staging(false).unwrap();
        assert_eq!(abandoned.staged_files, 1);
        assert_eq!(
            abandoned.staged_bytes,
            preview.replacement_file_upper_bound_bytes
        );
        assert_eq!(f.audit_routes(), 0);
        f.original_data_is_readable(&pool);
        let cleaned = pool.inspect_pack_staging(true).unwrap();
        assert_eq!(cleaned.removed_files, 1);
        assert_eq!(
            cleaned.removed_bytes,
            preview.replacement_file_upper_bound_bytes
        );
        let retry = pool.repack_blobs(&f.sources, PackEncoding::Raw).unwrap();
        assert_eq!(
            retry.newly_registered_bytes,
            preview.replacement_file_upper_bound_bytes
        );
        assert_eq!(f.audit_routes(), f.retained.len());
        f.original_data_is_readable(&pool);
    }

    #[test]
    fn routing_switch_recovers_before_and_after_commit_without_reclaiming_data() {
        for cut in ["before-route-switch", "after-route-switch"] {
            let f = Fixture::new();
            let old = LoosePool::open(f.root()).unwrap();
            f.original_data_is_readable(&old); // Open a legacy locator first.
            let sources = f
                .sources
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(",");
            let status = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "pack_catalog::relayout::tests::repack_cut_child"])
                .env("RAVEL_TEST_REPACK_ROOT", f.root())
                .env("RAVEL_TEST_REPACK_SOURCES", sources)
                .env("RAVEL_TEST_LIVE_PACK_CUT", cut)
                .status()
                .unwrap();
            assert_eq!(status.code(), Some(77));
            let published = cut == "after-route-switch";
            assert_eq!(f.audit_routes(), if published { 16 } else { 0 });
            f.original_data_is_readable(&old);
            let new = LoosePool::open(f.root()).unwrap();
            let replay = new.repack_blobs(&f.sources, PackEncoding::Raw).unwrap();
            assert_eq!(replay.records, if published { 0 } else { 16 });
            assert_eq!(f.audit_routes(), 16);
            f.original_data_is_readable(&new);
            let target = {
                let db = database(&f.catalog(), false).unwrap();
                db.query_row(
                    "SELECT DISTINCT p.identity FROM packed_routes r JOIN packs p ON r.pack=p.seq",
                    [],
                    |r| r.get::<_, [u8; 32]>(0),
                )
                .map(ObjectId)
                .unwrap()
            };
            let reader = new.catalog_for_tests().state.lock().unwrap();
            assert!(reader.routes);
            assert_eq!(reader.handles.front().unwrap().pack, target);
            let legacy = old.catalog_for_tests().state.lock().unwrap();
            assert!(!legacy.routes);
            assert!(f.sources.contains(&legacy.handles.front().unwrap().pack));
        }
    }

    #[test]
    fn a_stale_prepared_replacement_does_not_overwrite_another_route_switch() {
        let f = Fixture::new();
        let pool = LoosePool::open(f.root()).unwrap();
        let stale = relocate_with(
            &pool,
            f.root(),
            &f.sources,
            PackEncoding::Raw,
            None,
            PackRelayoutLimits::default(),
            || {
                let winner = pool
                    .repack_blobs(&f.sources, PackEncoding::Compact)
                    .unwrap();
                assert_eq!(winner.records, 16);
            },
        )
        .unwrap_err();
        assert_eq!(stale.kind(), io::ErrorKind::WouldBlock);
        assert_eq!(f.audit_routes(), 16);
        f.original_data_is_readable(&pool);
    }
    #[test]
    fn active_route_missing_its_blob_does_not_fall_back_to_legacy_bytes() {
        let f = Fixture::new();
        let pool = LoosePool::open(f.root()).unwrap();
        pool.repack_blobs(&f.sources, PackEncoding::Raw).unwrap();
        let victim = f.retained[0].0;
        let wrong = f.sources[1];
        let db = database(&f.catalog(), false).unwrap();
        db.execute(
            "UPDATE packed_routes SET pack=(SELECT seq FROM packs WHERE identity=?1) WHERE blob=?2",
            params![&wrong.0[..], &victim.0[..]],
        )
        .unwrap();
        let pool = LoosePool::open(f.root()).unwrap();
        assert_eq!(
            pool.verify_blob(victim).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        let catalog = f.catalog();
        let anchored = Dir::open_ambient_dir(&catalog, ambient_authority()).unwrap();
        let retained = f.retained.iter().map(|row| row.0).collect::<HashSet<_>>();
        assert!(super::super::inventory(&anchored, &catalog, true, &retained).is_err());
    }

    #[test]
    #[ignore = "interleaved physical relayout read experiment on a disposable pool"]
    fn measure_verified_routed_reads() {
        use std::time::Instant;
        let Some(scratch) = std::env::var_os("RAVEL_RELAYOUT_BENCH_DIR") else {
            panic!("set RAVEL_RELAYOUT_BENCH_DIR to a scratch filesystem");
        };
        println!("packs,trial,variant,wall_ms,payload_bytes,newly_registered_bytes");
        for groups in [2u8, 12] {
            let temp = tempfile::tempdir_in(&scratch).unwrap();
            let base = LoosePool::open(temp.path()).unwrap();
            let mut source = Vec::new();
            let mut groups_blobs = Vec::new();
            for group in 0..groups {
                let mut ids = Vec::new();
                for row in 0..128u8 {
                    let mut data = vec![group; 32 << 10];
                    data[0] = row;
                    let id = base.put_blob(&data[..], data.len() as u64).unwrap();
                    ids.push(id);
                }
                let donor = temp.path().join(format!("donor-{group}.pack"));
                BlobPack::write(&base, ids.clone(), &donor).unwrap();
                source.push(base.attach_blob_pack(&donor).unwrap().pack.parse().unwrap());
                groups_blobs.push(ids);
            }
            let ids: Vec<_> = (0..128)
                .flat_map(|row| groups_blobs.iter().map(move |group| group[row]))
                .collect();
            for id in &ids {
                let id = id.to_string();
                fs::remove_file(temp.path().join("objects").join(&id[..2]).join(&id[2..])).unwrap();
            }
            for &id in &ids {
                base.verify_blob(id).unwrap();
            }
            let route = LoosePool::open(temp.path()).unwrap();
            let receipt = route.repack_blobs(&source, PackEncoding::Raw).unwrap();
            for &id in &ids {
                route.verify_blob(id).unwrap();
            }
            assert_eq!(receipt.records, ids.len());
            // Both readers stay on the same physical pool and have warm file
            // caches. Only the legacy reader still fans out across all packs.
            for trial in 0..6 {
                let mut lanes = [("legacy", &base), ("replacement", &route)];
                if trial % 2 == 1 {
                    lanes.reverse();
                }
                for (variant, pool) in lanes {
                    let started = Instant::now();
                    for &id in &ids {
                        pool.verify_blob(id).unwrap();
                    }
                    println!(
                        "{groups},{trial},{variant},{:.3},{},{}",
                        started.elapsed().as_secs_f64() * 1000.0,
                        receipt.payload_bytes,
                        receipt.newly_registered_bytes
                    );
                }
            }
        }
    }
    #[test]
    #[ignore = "uses two real source snapshots extracted into physical scratch"]
    fn measure_relayout_with_real_repository_history() {
        use crate::{
            format::Identity, object::blob_id, repository::Repository, selector::Revision,
        };
        use std::time::Instant;

        fn inputs(root: &Path, into: &mut BTreeSet<std::path::PathBuf>, dir: &Path) {
            for entry in fs::read_dir(root.join(dir)).unwrap() {
                let entry = entry.unwrap();
                let rel = dir.join(entry.file_name());
                if entry.file_type().unwrap().is_dir() {
                    inputs(root, into, &rel);
                } else if rel.extension().is_some_and(|ext| ext == "rs") {
                    into.insert(rel);
                }
            }
        }
        let env = |name| std::path::PathBuf::from(std::env::var_os(name).unwrap());
        let corpus = [
            env("RAVEL_RELAYOUT_CORPUS_A"),
            env("RAVEL_RELAYOUT_CORPUS_B"),
        ];
        let scratch = env("RAVEL_RELAYOUT_BENCH_DIR");
        let sets: Vec<_> = corpus
            .iter()
            .map(|root| {
                let mut found = BTreeSet::new();
                inputs(root, &mut found, Path::new("src"));
                found
            })
            .collect();
        let files: Vec<_> = sets[0].intersection(&sets[1]).take(256).cloned().collect();
        assert!(
            files.len() >= 48,
            "use two substantial Git source snapshots"
        );

        let temp = tempfile::tempdir_in(scratch).unwrap();
        let work = temp.path().join("repository");
        fs::create_dir(&work).unwrap();
        let old = Repository::initialize(&work).unwrap();
        let branch = "main".parse().unwrap();
        let mut records = BTreeSet::new();
        let mut groups = vec![Vec::new(); 12];
        let mut tip = None;
        for (revision, snapshot) in corpus.iter().enumerate() {
            for (index, path) in files.iter().enumerate() {
                let data = fs::read(snapshot.join(path)).unwrap();
                let blob = blob_id(&data);
                if records.insert(blob) {
                    groups[index % 12].push(blob);
                }
                let out = work.join(path);
                fs::create_dir_all(out.parent().unwrap()).unwrap();
                fs::write(out, data).unwrap();
            }
            old.stage_files(
                files
                    .iter()
                    .map(|p| p.to_str().unwrap().parse().unwrap())
                    .collect(),
            )
            .unwrap();
            tip = Some(
                old.commit_staged(
                    &branch,
                    Identity {
                        name: b"Fixture".to_vec(),
                        email: b"fixture@example.test".to_vec(),
                        seconds: revision as i64 + 1,
                        offset_minutes: 0,
                    },
                    format!("corpus snapshot {revision}").into_bytes(),
                )
                .unwrap(),
            );
        }
        let mut sources = Vec::new();
        for (i, group) in groups.into_iter().enumerate() {
            assert!(!group.is_empty());
            let path = temp.path().join(format!("{i}.pack"));
            BlobPack::write(old.pool(), group, &path).unwrap();
            sources.push(
                old.pool()
                    .attach_blob_pack(&path)
                    .unwrap()
                    .pack
                    .parse()
                    .unwrap(),
            );
        }
        let pool_path = work.join(".ravel/pool");
        for id in &records {
            let text = id.to_string();
            fs::remove_file(pool_path.join("objects").join(&text[..2]).join(&text[2..])).unwrap();
        }
        let initial = serde_json::to_value(old.verify(true).unwrap()).unwrap();
        let new = Repository::open(&work).unwrap();
        let receipt = new
            .pool()
            .repack_blobs(&sources, PackEncoding::Raw)
            .unwrap();
        assert_eq!(receipt.records, records.len());
        let before = temp.path().join("before.bundle");
        let after = temp.path().join("after.bundle");
        old.write_bundle(&Revision::Commit(tip.unwrap()), &before)
            .unwrap();
        new.write_bundle(&Revision::Commit(tip.unwrap()), &after)
            .unwrap();
        assert_eq!(fs::read(&before).unwrap(), fs::read(&after).unwrap());

        println!("profile,trial,variant,wall_ms,files,retained_blobs,newly_registered_bytes");
        for trial in 0..8 {
            let mut lanes = [("legacy", &old), ("replacement", &new)];
            if trial % 2 == 1 {
                lanes.reverse();
            }
            for (variant, repo) in lanes {
                let now = Instant::now();
                let verified = repo.verify(true).unwrap();
                let elapsed = now.elapsed();
                assert_eq!(serde_json::to_value(verified).unwrap(), initial);
                println!(
                    "real-history,{trial},{variant},{:.3},{},{},{}",
                    elapsed.as_secs_f64() * 1000.0,
                    files.len(),
                    records.len(),
                    receipt.newly_registered_bytes
                );
            }
        }
    }
}
