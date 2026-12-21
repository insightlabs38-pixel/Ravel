//! Explicit storage-only Project archive framing. Native identities,
//! existing compact archives and authoritative Project refs are unchanged.
mod automatic;
mod catalog;
pub(crate) use automatic::try_release_family;
pub(super) use automatic::write_automatic;
pub use automatic::{AutomaticProjectBackup, ProjectBackupEncoding};
mod commands;
mod compatible;
pub(super) use commands::parent;
pub use commands::{
    FamilyFrameBudget, ReframedGeometry, ReframedProject, frame_bundle, unframe_bundle,
};
#[cfg(feature = "s3")]
pub(crate) use compatible::check_remote_archive;
pub(super) use compatible::{inspect_prefix, open_native};
mod extent;
#[cfg(feature = "s3")]
pub(crate) use extent::SectionSource;
mod plan;
mod reader;
mod rebuild;
mod selection;
pub use selection::FamilyFrameWork;
pub(crate) use selection::recover_workspace;
pub(super) use selection::{is_family, recover};
mod writer;

#[cfg(test)]
mod roundtrip {
    use super::{
        reader::{Admission, Reader},
        writer::{Record, write_layout},
    };
    use crate::{format::Kind, object::ObjectId, object::blob_hasher};
    use std::io::{Seek, Write};
    use uuid::Uuid;

    #[test]
    fn physical_roundtrip_uses_checked_typed_ids_and_spools_large_frame() {
        let dir = tempfile::tempdir().unwrap();
        let mut raw = tempfile::tempfile_in(dir.path()).unwrap();
        let framed = tempfile::tempfile_in(dir.path()).unwrap();
        let mut output = framed.try_clone().unwrap();
        let mut records = Vec::new();
        let owner = Uuid::from_bytes([184; 16]);
        let data = [102u8; 4096];
        for (blocks, class) in [(2, b"z".as_slice()), (1281, b"a".as_slice())] {
            let len = blocks * data.len();
            let mut digest = blob_hasher(len as u64);
            for _ in 0..blocks {
                digest.update(&data);
            }
            let id = ObjectId(*digest.finalize().as_bytes());
            records.push(Record {
                owner,
                id,
                kind: Kind::Blob,
                source_at: raw.stream_position().unwrap(),
                size: len as u64,
                family: class.to_vec(),
            });
            raw.write_all(&id.0).unwrap();
            raw.write_all(&[Kind::Blob as u8]).unwrap();
            raw.write_all(&(len as u64).to_le_bytes()).unwrap();
            for _ in 0..blocks {
                raw.write_all(&data).unwrap();
            }
        }
        records.sort_unstable_by_key(|r| r.id);
        let available = raw.metadata().unwrap().len() * 2;
        let fixed = b"known canonical prefix";
        let receipt = write_layout(&mut raw, &mut output, &records, fixed, 4 << 20).unwrap();
        assert_eq!(receipt.frames, 2);
        assert_eq!(receipt.pages, 1);
        let mut input = framed.try_clone().unwrap();
        input.rewind().unwrap();
        let mut reader = Reader::open(
            input,
            dir.path(),
            Admission {
                objects: 2,
                encoded: receipt.stored_bytes,
                decoded: available,
                directory: 4096,
            },
        )
        .unwrap();
        assert_eq!(reader.read_fixed(4096).unwrap(), fixed);
        for Record { id, size, .. } in records {
            let location = reader.locate(owner, id).unwrap();
            let streamed = reader
                .read_record(location, id, |body, len| {
                    let mut digest = blob_hasher(len);
                    let mut used = 0u64;
                    let mut chunk = [0u8; 8192];
                    loop {
                        let take = body.read(&mut chunk)?;
                        if take == 0 {
                            break;
                        }
                        digest.update(&chunk[..take]);
                        used += take as u64;
                    }
                    assert_eq!(digest.finalize().as_bytes(), &id.0);
                    Ok(used)
                })
                .unwrap();
            assert_eq!(streamed, size);
        }
        let (wire, decoded) = reader.work();
        assert_eq!(wire, receipt.stored_bytes);
        assert!(decoded > 5 << 20);
        drop(reader);
        drop(output);
        drop(framed);
        drop(raw);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
