//! Fresh packed restore. Scratch owns all unpacked Blob writes; the candidate
//! repository never receives a loose copy and stays unpublished until it can
//! prove the exact closure with its own catalog.
use super::{
    BundleReceipt, closure_inventory, closure_verified, finish_archive, header, invalid, publish,
    read_private_records, restore_cut, restore_new,
};
use crate::{
    blob_pack::{BlobPack, PackEncoding},
    format::Kind,
    pool::{LoosePool, PackAttachment},
    repository::{Repository, database, sql_error},
};
use rusqlite::TransactionBehavior;
use serde::Serialize;
use std::{io, path::Path};

const PACKED_RESTORE_SCHEMA: u32 = 17;

#[derive(Debug, Serialize)]
pub struct PackedRestoreReceipt {
    pub bundle: BundleReceipt,
    pub pack: PackAttachment,
    pub minimum_repository_schema: u32,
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
            // This sibling is inside restore_new's private enclosing stage.
            // It is never an object pool bound to the published repository.
            let stage = target
                .parent()
                .ok_or_else(|| invalid("missing restore staging parent"))?;
            let payload = tempfile::tempdir_in(stage)?;
            let scratch = LoosePool::open(payload.path())?;
            let mut total = 0;
            let records = read_private_records(&scratch, count, &mut reader, &mut total)?;
            finish_archive(reader)?;
            if closure_inventory(&scratch, &[root], |id| scratch.blob_envelope(id))? != records {
                return Err(invalid("bundle records differ from the exact full closure"));
            }
            let blobs: Vec<_> = records
                .iter()
                .filter_map(|(&id, &kind)| (kind == Kind::Blob).then_some(id))
                .collect();
            if blobs.is_empty() {
                return Err(invalid(
                    "packed restore requires at least one Blob; use ordinary restore",
                ));
            }
            let blob_count = blobs.len();
            let input_pack = payload.path().join("complete.blobs");
            BlobPack::write_encoded(&scratch, blobs, &input_pack, PackEncoding::Compact)?;

            let mut packed = None;
            let repo = Repository::initialize_bundle_restore(target, None, |repo| {
                repo.pool().populate_provisional(|population| {
                    for (&id, &kind) in &records {
                        if kind != Kind::Blob {
                            population.put_metadata(&scratch.get_metadata(id, kind)?, id)?;
                        }
                    }
                    Ok(())
                })?;
                let attached = repo.pool().attach_blob_pack(&input_pack)?;
                if !attached.new_pack
                    || attached.entries != blob_count
                    || attached.newly_registered != blob_count
                {
                    return Err(invalid(
                        "packed restore catalog differs from the checked Blob set",
                    ));
                }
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
            drop(scratch);
            payload.close()?;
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
            })
        },
        || {},
    )
}

fn fence_reader(repo: &Repository) -> io::Result<()> {
    let mut db = database(&repo.info().root.join(".ravel"), false)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sql_error)?;
    crate::rebase::ensure_schema(&tx)?;
    // A v16 reader refuses this repository before returning it to a caller.
    // Never raise the floor on an existing repository via this operation.
    tx.pragma_update(None, "user_version", PACKED_RESTORE_SCHEMA)
        .map_err(sql_error)?;
    tx.commit().map_err(sql_error)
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
        for point in [
            "packed-before-verify",
            "packed-before-ready",
            "before-directory",
        ] {
            let result = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "bundle::packed_restore::tests::packed_restore_cut_child",
                ])
                .env("RAVEL_TEST_PACKED_RESTORE_ARCHIVE", &input)
                .env("RAVEL_TEST_PACKED_RESTORE_TARGET", &dest)
                .env("RAVEL_TEST_BUNDLE_CUT", point)
                .output()
                .unwrap();
            assert_eq!(result.status.code(), Some(81), "{point}: {result:?}");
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
