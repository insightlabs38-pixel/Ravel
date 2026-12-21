//! Fresh packed restore. The private candidate streams directly into a
//! catalog stage, never writes loose Blob copies, and stays unpublished
//! until it proves the exact closure with its own catalog.
use super::{
    BundleReceipt, closure_verified, finish_archive, header, invalid, publish,
    read_record_inventory, restore_cut, restore_new, write_bundle_record,
};
use crate::object::ObjectId;
use crate::{
    format::Kind,
    pack_catalog::RestorePack,
    pool::{GroupedMetadataStorage, PackAttachment},
    repository::{
        GROUPED_METADATA_CATALOG_SCHEMA, GROUPED_METADATA_SCHEMA, Repository, database, sql_error,
    },
};
use rusqlite::{TransactionBehavior, params};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    io::{self, Read},
    path::Path,
};

pub(crate) const PACKED_RESTORE_SCHEMA: u32 = 17;

#[derive(Debug, Serialize)]
pub struct PackedRestoreReceipt {
    pub bundle: BundleReceipt,
    pub pack: PackAttachment,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub additional_packs: Vec<PackAttachment>,
    pub minimum_repository_schema: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata_pack: Option<GroupedMetadataStorage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata_groups: Option<usize>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub reused_blob_pack: bool,
}

/// Restore one exact full native bundle into a fresh independently verified
/// local repository. This neither retires live loose storage nor changes the
/// input archive, and does not make a shared pool eligible for reclamation.
pub fn restore_packed(input: &Path, into: &Path) -> io::Result<PackedRestoreReceipt> {
    if !cfg!(any(target_os = "linux", target_os = "macos", windows)) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "packed restore requires atomic new-directory publication",
        ));
    }
    let (mut reader, source, root, base, count) = header(input)?;
    if base.is_some() {
        return Err(invalid("packed restore requires a full bundle"));
    }
    restore_new(
        into,
        |target| {
            let mut total = 0;
            let mut packed = None;
            let repo = Repository::initialize_bundle_restore(target, None, |repo| {
                let (records, builder) =
                    read_private_packed_records(repo, count, &mut reader, &mut total, None)?;
                finish_archive(reader)?;
                let attached = builder.publish()?;
                restore_cut("packed-before-verify");
                if closure_verified(repo, root)? != records {
                    return Err(invalid(
                        "packed restore does not reproduce the exact bundle closure",
                    ));
                }
                fence_reader(repo)?;
                publish(repo, &"main".parse().map_err(io::Error::other)?, None, root)?;
                restore_cut("packed-before-ready");
                packed = Some(attached);
                Ok(())
            })?;
            drop(repo);
            let pack = packed.ok_or_else(|| invalid("packed restore lost its verified receipt"))?;
            Ok(PackedRestoreReceipt {
                bundle: BundleReceipt {
                    commit: root.to_string(),
                    source_repository: source,
                    objects: count,
                    base: None,
                    payload_bytes: total,
                },
                pack,
                additional_packs: Vec::new(),
                minimum_repository_schema: PACKED_RESTORE_SCHEMA,
                metadata_pack: None,
                metadata_groups: None,
                reused_blob_pack: false,
            })
        },
        || {},
    )
}

/// Populate one fresh local clone directly into its own packed catalog.
pub(crate) fn copy_and_publish_private_packed_clone(
    source: &Repository,
    into: &Repository,
    tip: ObjectId,
) -> io::Result<PackedRestoreReceipt> {
    copy_and_publish_private_packed_clone_with_budget(source, into, tip, None)
}

pub(crate) fn copy_and_publish_private_packed_clone_with_budget(
    source: &Repository,
    into: &Repository,
    tip: ObjectId,
    byte_budget: Option<u64>,
) -> io::Result<PackedRestoreReceipt> {
    copy_and_publish_private_packed_clone_with_policy(source, into, tip, byte_budget, false)
}

pub(crate) fn copy_and_publish_private_packed_clone_with_policy(
    source: &Repository,
    into: &Repository,
    tip: ObjectId,
    byte_budget: Option<u64>,
    reuse_blob_pack: bool,
) -> io::Result<PackedRestoreReceipt> {
    let records = super::closure_for_full_emission(source, &[tip])?;
    copy_and_publish_private_packed_inventory(
        source.pool(),
        source.info().id,
        into,
        tip,
        &records,
        byte_budget,
        reuse_blob_pack,
    )
}

/// Fill and verify a private packed receiver from an exact inventory already
/// derived from its source pool and selected Commit.
pub(crate) fn copy_and_publish_private_packed_inventory(
    source_pool: &crate::pool::LoosePool,
    source_repository: uuid::Uuid,
    into: &Repository,
    tip: ObjectId,
    records: &std::collections::BTreeMap<ObjectId, Kind>,
    byte_budget: Option<u64>,
    reuse_blob_pack: bool,
) -> io::Result<PackedRestoreReceipt> {
    let blobs = records
        .iter()
        .filter(|(_, kind)| **kind == Kind::Blob)
        .map(|(&id, _)| id);
    let reusable = if reuse_blob_pack {
        crate::pack_catalog::exact_clone_pack(source_pool.root(), blobs.clone(), blobs.count())?
    } else {
        None
    };
    copy_and_publish_private_packed_inventory_with_pack(
        source_pool,
        source_repository,
        into,
        tip,
        records,
        byte_budget,
        reusable.map(Into::into),
    )
}

pub(crate) fn copy_and_publish_private_packed_inventory_with_pack(
    source_pool: &crate::pool::LoosePool,
    source_repository: uuid::Uuid,
    into: &Repository,
    tip: ObjectId,
    records: &BTreeMap<ObjectId, Kind>,
    byte_budget: Option<u64>,
    reusable: Option<crate::pack_catalog::ExactClonePacks>,
) -> io::Result<PackedRestoreReceipt> {
    if records.is_empty() || records.len() > super::MAX_COUNT {
        return Err(invalid("packed clone object count exceeds bounds"));
    }
    if !records.values().any(|kind| *kind == Kind::Blob) {
        return Err(invalid(
            "packed clone needs at least one Blob; use ordinary clone",
        ));
    }
    let blobs = || {
        records
            .iter()
            .filter(|(_, kind)| **kind == Kind::Blob)
            .map(|(&id, _)| id)
    };
    let charge_expected = byte_budget.is_some() || reusable.is_some();
    let mut reserved_blobs = 0;
    if charge_expected {
        if let Some(decoded) = reusable.as_ref().and_then(|pack| pack.decoded_bytes) {
            charge_clone_bytes(&mut reserved_blobs, decoded, byte_budget)?;
        } else {
            for id in blobs() {
                charge_clone_bytes(
                    &mut reserved_blobs,
                    source_pool.blob_length(id)?,
                    byte_budget,
                )?;
            }
        }
    }
    let mut total = reserved_blobs;
    let mut actual_blobs = 0;
    let metadata_pack =
        into.pool()
            .group_fresh_clone_metadata(source_pool, records, true, |len| {
                if len > super::MAX_METADATA {
                    return Err(invalid("local transfer metadata exceeds decoded limit"));
                }
                charge_clone_bytes(&mut total, len, byte_budget)
            })?;
    if metadata_pack.is_some() {
        restore_cut("packed-clone-after-metadata-storage");
    } else if byte_budget.is_some() {
        into.pool().populate_provisional(|population| {
            super::copy_local_records(
                source_pool,
                population,
                records.iter().filter(|(_, kind)| **kind != Kind::Blob),
                |n| charge_clone_bytes(&mut total, n, byte_budget),
            )
        })?;
    } else {
        super::copy_private_pool_records_scoped(
            source_pool,
            into.pool(),
            records,
            &mut total,
            super::PrivateRecordScope::Metadata,
            None,
        )?;
    }
    let reused_blob_pack = reusable.is_some();
    let (attached, additional_packs) = if let Some(packs) = reusable {
        let installed = packs.install(into.pool().root())?;
        for id in blobs() {
            charge_clone_bytes(
                &mut actual_blobs,
                into.pool().blob_length(id)?,
                Some(reserved_blobs),
            )?;
        }
        installed
    } else {
        let mut builder = into.pool().begin_private_restore_pack()?;
        for id in blobs() {
            source_pool.feed_provisional_blob(id, |len, mut body| {
                if charge_expected {
                    charge_clone_bytes(&mut actual_blobs, len, Some(reserved_blobs))?;
                } else {
                    super::add_budget(&mut total, len)?;
                }
                builder.push(&mut body, id, len)
            })?;
        }
        (builder.publish()?, Vec::new())
    };
    if charge_expected && actual_blobs != reserved_blobs {
        return Err(invalid("packed clone Blob bytes changed after admission"));
    }
    restore_cut("packed-clone-before-verify");
    let minimum_repository_schema = fence_reader_with_layout(into, metadata_pack.as_ref())?;
    let main = "main".parse().map_err(io::Error::other)?;
    if into.publish_exact_initial_inventory(&main, tip, records)? != crate::refs::RefUpdate::Applied
    {
        return Err(invalid("packed clone ref changed before exact publication"));
    }
    Ok(PackedRestoreReceipt {
        bundle: BundleReceipt {
            commit: tip.to_string(),
            source_repository,
            objects: records.len(),
            base: None,
            payload_bytes: total,
        },
        pack: attached,
        additional_packs,
        minimum_repository_schema,
        metadata_pack: metadata_pack.as_ref().map(|layout| layout.summary()),
        metadata_groups: metadata_pack
            .as_ref()
            .map(|layout| layout.group_count())
            .filter(|&n| n > 1),
        reused_blob_pack,
    })
}

fn charge_clone_bytes(total: &mut u64, bytes: u64, cap: Option<u64>) -> io::Result<()> {
    let Some(cap) = cap else {
        return super::add_budget(total, bytes);
    };
    let after = total
        .checked_add(bytes)
        .ok_or_else(|| invalid("packed clone decoded byte count overflow"))?;
    if after > cap {
        return Err(invalid("packed clone exceeds the decoded byte budget"));
    }
    *total = after;
    Ok(())
}

pub(crate) fn read_private_packed_records(
    repo: &Repository,
    count: usize,
    input: &mut impl Read,
    total: &mut u64,
    budget: Option<u64>,
) -> io::Result<(BTreeMap<ObjectId, Kind>, RestorePack)> {
    let mut builder = repo.pool().begin_private_restore_pack()?;
    let records = repo.pool().populate_provisional(|population| {
        read_record_inventory(count, input, total, budget, |input, id, kind, len| {
            if kind == Kind::Blob {
                builder.push(input, id, len)
            } else {
                write_bundle_record(population, input, id, kind, len)
            }
        })
    })?;
    Ok((records, builder))
}

pub(crate) struct PackedArchiveRead<'a> {
    pub byte_budget: Option<u64>,
    pub object_limit: usize,
    pub rows_per_pack: usize,
    pub data_end_limit: u64,
    pub between_packs: &'a str,
}

pub(crate) type ArchivePackedRecords = (
    BTreeMap<ObjectId, Kind>,
    Vec<PackAttachment>,
    Option<RestorePack>,
);

/// Set each verified physical pack live within one unpublished archive restore.
pub(crate) fn read_multi_packed_records(
    repo: &Repository,
    count: usize,
    input: &mut impl Read,
    total: &mut u64,
    limits: PackedArchiveRead<'_>,
) -> io::Result<ArchivePackedRecords> {
    let mut attachments = Vec::new();
    let mut pack: Option<crate::pack_catalog::RestorePack> = None;
    let mut rows = 0;
    let inventory = repo.pool().populate_provisional(|population| {
        super::read_record_inventory_with_admission(
            count,
            input,
            total,
            limits.byte_budget,
            limits.object_limit,
            |source, id, kind, len| {
                if kind != Kind::Blob {
                    return write_bundle_record(population, source, id, kind, len);
                }
                if let Some(active) = &pack {
                    if rows == limits.rows_per_pack
                        || !active.admits_uncompressed(len, limits.data_end_limit)
                    {
                        let complete = pack.take().expect("active pack");
                        attachments.push(complete.publish()?);
                        restore_cut(limits.between_packs);
                        rows = 0;
                    }
                }
                if pack.is_none() {
                    let next = repo.pool().begin_private_restore_pack()?;
                    if !next.admits_uncompressed(len, limits.data_end_limit) {
                        return Err(invalid(
                            "archive Blob cannot fit one physical pack; use ordinary restore",
                        ));
                    }
                    pack = Some(next);
                }
                pack.as_mut()
                    .ok_or_else(|| invalid("archive lost its staged pack"))?
                    .push(source, id, len)?;
                rows += 1;
                Ok(())
            },
        )
    })?;
    Ok((inventory, attachments, pack))
}

pub(crate) fn fence_reader(repo: &Repository) -> io::Result<()> {
    fence_reader_with_layout(repo, None).map(|_| ())
}

pub(crate) fn fence_reader_with_layout(
    repo: &Repository,
    metadata_pack: Option<&crate::pool::MetadataGroupLayout>,
) -> io::Result<u32> {
    use crate::pool::MetadataGroupLayout;
    let mut db = database(&repo.info().root.join(".ravel"), false)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sql_error)?;
    crate::rebase::ensure_schema(&tx)?;
    // Never raise the floor on an existing repository via this operation.
    let floor = match metadata_pack {
        Some(MetadataGroupLayout::Single(storage)) => {
            tx.execute_batch(
                "CREATE TABLE packed_metadata_storage(
                 singleton INTEGER PRIMARY KEY CHECK(singleton=1),
                 records INTEGER NOT NULL CHECK(records BETWEEN 512 AND 65536),
                 bytes INTEGER NOT NULL CHECK(bytes>24)
             ) WITHOUT ROWID, STRICT;",
            )
            .map_err(sql_error)?;
            tx.execute(
                "INSERT INTO packed_metadata_storage(singleton,records,bytes) VALUES(1,?1,?2)",
                params![storage.records, storage.bytes],
            )
            .map_err(sql_error)?;
            GROUPED_METADATA_SCHEMA
        }
        Some(MetadataGroupLayout::Multiple(groups)) => {
            tx.execute_batch(
                "CREATE TABLE packed_metadata_groups(
                    ordinal INTEGER PRIMARY KEY CHECK(ordinal>=0),
                    records INTEGER NOT NULL CHECK(records BETWEEN 1 AND 65536),
                    bytes INTEGER NOT NULL CHECK(bytes>24)
                ) WITHOUT ROWID, STRICT;",
            )
            .map_err(sql_error)?;
            {
                let mut insert = tx.prepare(
                    "INSERT INTO packed_metadata_groups(ordinal,records,bytes) VALUES(?1,?2,?3)",
                ).map_err(sql_error)?;
                for (ordinal, group) in groups.iter().enumerate() {
                    insert
                        .execute(params![ordinal, group.records, group.bytes])
                        .map_err(sql_error)?;
                }
            }
            GROUPED_METADATA_CATALOG_SCHEMA
        }
        None => PACKED_RESTORE_SCHEMA,
    };
    tx.pragma_update(None, "user_version", floor)
        .map_err(sql_error)?;
    tx.commit().map_err(sql_error)?;
    Ok(floor)
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos", windows)))]
mod tests {
    use super::*;
    use crate::{format::Identity, selector::Revision};
    use std::{fs, process::Command};

    #[test]
    fn packed_restore_cut_child() {
        let Some(archive) = std::env::var_os("RAVEL_TEST_PACKED_RESTORE_ARCHIVE") else {
            return;
        };
        let target = std::env::var_os("RAVEL_TEST_PACKED_RESTORE_TARGET").unwrap();
        restore_packed(Path::new(&archive), Path::new(&target)).unwrap();
        panic!("packed restore did not reach its intended boundary");
    }

    #[test]
    fn pack_population_and_fenced_database_cuts_leave_no_published_destination() {
        let temp = tempfile::tempdir().unwrap();
        let donor = temp.path().join("source");
        fs::create_dir(&donor).unwrap();
        let repo = Repository::initialize(&donor).unwrap();
        let main = "main".parse().unwrap();
        fs::write(donor.join("page"), b"stored in the private pack").unwrap();
        repo.stage_files(vec!["page".parse().unwrap()]).unwrap();
        let tip = repo
            .commit_staged(
                &main,
                Identity {
                    name: b"Cut fixture".to_vec(),
                    email: b"cut@example.test".to_vec(),
                    seconds: 20,
                    offset_minutes: 0,
                },
                b"source".to_vec(),
            )
            .unwrap();
        let input = temp.path().join("complete.bundle");
        repo.write_bundle(&Revision::Current, &input).unwrap();
        let dest = temp.path().join("destination");
        for (variable, point, exit) in [
            ("RAVEL_TEST_LIVE_PACK_CUT", "staged-payload", 77),
            ("RAVEL_TEST_LIVE_PACK_CUT", "before-registration", 77),
            ("RAVEL_TEST_LIVE_PACK_CUT", "before-catalog-commit", 77),
            ("RAVEL_TEST_LIVE_PACK_CUT", "after-catalog-commit", 77),
            ("RAVEL_TEST_BUNDLE_CUT", "packed-before-verify", 81),
            ("RAVEL_TEST_BUNDLE_CUT", "packed-before-ready", 81),
            ("RAVEL_TEST_BUNDLE_CUT", "before-directory", 81),
        ] {
            let result = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "bundle::packed_restore::tests::packed_restore_cut_child",
                ])
                .env("RAVEL_TEST_PACKED_RESTORE_ARCHIVE", &input)
                .env("RAVEL_TEST_PACKED_RESTORE_TARGET", &dest)
                .env(variable, point)
                .output()
                .unwrap();
            assert_eq!(result.status.code(), Some(exit), "{point}: {result:?}");
            assert!(!dest.exists());
            assert!(Repository::open(&dest).is_err());
        }
        let retry = restore_packed(&input, &dest).unwrap();
        assert_eq!(retry.pack.entries, 1);
        let fresh = Repository::open(&dest).unwrap();
        assert_eq!(fresh.read_branch(&main).unwrap(), Some(tip));
        assert_eq!(fresh.verify(true).unwrap().objects.blobs, 1);
    }
}
