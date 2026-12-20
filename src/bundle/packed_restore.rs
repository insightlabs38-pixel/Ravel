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
    repository::{GROUPED_METADATA_SCHEMA, Repository, database, sql_error},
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
    pub minimum_repository_schema: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata_pack: Option<GroupedMetadataStorage>,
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
                    read_private_packed_records(repo, count, &mut reader, &mut total)?;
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
                minimum_repository_schema: PACKED_RESTORE_SCHEMA,
                metadata_pack: None,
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
    let records = super::closure_for_full_emission(source, &[tip])?;
    if records.is_empty() || records.len() > super::MAX_COUNT {
        return Err(invalid("packed clone object count exceeds bounds"));
    }
    if !records.values().any(|kind| *kind == Kind::Blob) {
        return Err(invalid(
            "packed clone needs at least one Blob; use ordinary clone",
        ));
    }
    let mut total = 0;
    let source_pool = source.pool();
    let metadata_pack = into
        .pool()
        .group_fresh_clone_metadata(source_pool, &records, |len| {
            if len > super::MAX_METADATA {
                return Err(invalid("local transfer metadata exceeds decoded limit"));
            }
            super::add_budget(&mut total, len)
        })?;
    if metadata_pack.is_some() {
        restore_cut("packed-clone-after-metadata-storage");
    } else {
        super::copy_private_pool_records_scoped(
            source_pool,
            into.pool(),
            &records,
            &mut total,
            super::PrivateRecordScope::Metadata,
        )?;
    }
    let mut builder = into.pool().begin_private_restore_pack()?;
    for (&id, &kind) in &records {
        if kind == Kind::Blob {
            source_pool.feed_provisional_blob(id, |len, mut body| {
                super::add_budget(&mut total, len)?;
                builder.push(&mut body, id, len)
            })?;
        }
    }
    let attached = builder.publish()?;
    restore_cut("packed-clone-before-verify");
    let minimum_repository_schema = fence_reader_with(into, metadata_pack)?;
    let main = "main".parse().map_err(io::Error::other)?;
    if into.publish_exact_initial_inventory(&main, tip, &records)?
        != crate::refs::RefUpdate::Applied
    {
        return Err(invalid("packed clone ref changed before exact publication"));
    }
    Ok(PackedRestoreReceipt {
        bundle: BundleReceipt {
            commit: tip.to_string(),
            source_repository: source.info().id,
            objects: records.len(),
            base: None,
            payload_bytes: total,
        },
        pack: attached,
        minimum_repository_schema,
        metadata_pack,
    })
}

pub(crate) fn read_private_packed_records(
    repo: &Repository,
    count: usize,
    input: &mut impl Read,
    total: &mut u64,
) -> io::Result<(BTreeMap<ObjectId, Kind>, RestorePack)> {
    let mut builder = repo.pool().begin_private_restore_pack()?;
    let records = repo.pool().populate_provisional(|population| {
        read_record_inventory(count, input, total, |input, id, kind, len| {
            if kind == Kind::Blob {
                builder.push(input, id, len)
            } else {
                write_bundle_record(population, input, id, kind, len)
            }
        })
    })?;
    Ok((records, builder))
}

pub(crate) fn fence_reader(repo: &Repository) -> io::Result<()> {
    fence_reader_with(repo, None).map(|_| ())
}

pub(crate) fn fence_reader_with(
    repo: &Repository,
    metadata_pack: Option<GroupedMetadataStorage>,
) -> io::Result<u32> {
    let mut db = database(&repo.info().root.join(".ravel"), false)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sql_error)?;
    crate::rebase::ensure_schema(&tx)?;
    // Never raise the floor on an existing repository via this operation.
    let floor = if let Some(storage) = metadata_pack {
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
    } else {
        PACKED_RESTORE_SCHEMA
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
