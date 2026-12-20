use ravel::{object::blob_id, pool::LoosePool};
use std::{fs, io::ErrorKind};

#[test]
fn raw_objects_are_verified_when_read_and_when_reused() {
    let tmp = tempfile::tempdir().unwrap();
    let pool = LoosePool::open(tmp.path()).unwrap();
    let bytes = b"Ravel";
    let id = pool.put_blob(&bytes[..], bytes.len() as u64).unwrap();
    assert_eq!(id, blob_id(bytes));
    assert_eq!(pool.put_blob(&bytes[..], bytes.len() as u64).unwrap(), id);
    pool.verify_blob(id).unwrap();
    let id_text = id.to_string();
    assert_eq!(id_text.parse::<ravel::object::ObjectId>().unwrap(), id);
    let path = tmp
        .path()
        .join("objects")
        .join(&id_text[..2])
        .join(&id_text[2..]);
    let mut content = fs::read(&path).unwrap();
    assert_eq!(&content[..4], b"RVOB");
    content[24] ^= 1;
    fs::write(path, content).unwrap();
    assert_eq!(
        pool.verify_blob(id).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
    assert_eq!(
        pool.put_blob(&bytes[..], bytes.len() as u64)
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidData
    );
}

#[test]
fn interrupted_length_validation_leaves_no_object() {
    let tmp = tempfile::tempdir().unwrap();
    let pool = LoosePool::open(tmp.path()).unwrap();
    assert_eq!(
        pool.put_blob(&b"short"[..], 9).unwrap_err().kind(),
        ErrorKind::UnexpectedEof
    );
    assert_eq!(
        pool.put_blob(&b"long"[..], 2).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
    assert_eq!(fs::read_dir(tmp.path().join("objects")).unwrap().count(), 0);
}

#[test]
fn parallel_publishers_converge_on_one_verified_object() {
    let tmp = tempfile::tempdir().unwrap();
    let pool = LoosePool::open(tmp.path()).unwrap();
    let payload = vec![0xA7; 256 * 1024 + 13];
    let id = blob_id(&payload);
    std::thread::scope(|scope| {
        let jobs: Vec<_> = (0..4)
            .map(|_| scope.spawn(|| pool.put_blob(&payload[..], payload.len() as u64)))
            .collect();
        for job in jobs {
            assert_eq!(job.join().unwrap().unwrap(), id);
        }
    });
    pool.verify_blob(id).unwrap();
}

#[test]
fn blob_v1_domain_and_header_match_explicit_reference_bytes() {
    let mut canonical = b"RAVEL-OBJECT\0\x01\x00\x01\x03\x00\x00\x00\x00\x00\x00\x00".to_vec();
    canonical.extend_from_slice(b"abc");
    assert_eq!(
        blob_id(b"abc").to_string(),
        blake3::hash(&canonical).to_hex().as_str()
    );
}

#[test]
fn process_exit_cannot_publish_a_partial_blob() {
    const STAGE: &str = "RAVEL_TEST_EXIT_DURING_BLOB";
    const SIZE: usize = 128 * 1024;
    if let Some(dir) = std::env::var_os(STAGE) {
        struct ExitAfterBlock(bool);
        impl std::io::Read for ExitAfterBlock {
            fn read(&mut self, dst: &mut [u8]) -> std::io::Result<usize> {
                if self.0 {
                    std::process::exit(71);
                }
                self.0 = true;
                dst.fill(0x5c);
                Ok(dst.len())
            }
        }
        let pool = LoosePool::open(std::path::Path::new(&dir)).unwrap();
        let _ = pool.put_blob(ExitAfterBlock(false), SIZE as u64);
        panic!("the worker was supposed to exit before publication");
    }
    let tmp = tempfile::tempdir().unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "process_exit_cannot_publish_a_partial_blob"])
        .env(STAGE, tmp.path())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(71));
    let pool = LoosePool::open(tmp.path()).unwrap();
    let payload = vec![0x5c; SIZE];
    let id = blob_id(&payload);
    assert_eq!(
        pool.verify_blob(id).unwrap_err().kind(),
        ErrorKind::NotFound
    );
    assert_eq!(pool.put_blob(&payload[..], SIZE as u64).unwrap(), id);
    pool.verify_blob(id).unwrap();
}

#[test]
fn raw_and_zstd_metadata_round_trip_without_changing_identity() {
    use ravel::format::{Identity, Kind, MetadataObject, Tag};
    let tmp = tempfile::tempdir().unwrap();
    let pool = LoosePool::open(tmp.path()).unwrap();
    for size in [5, 65536] {
        let object = MetadataObject::Tag(Tag {
            target_kind: Kind::Blob,
            target: blob_id(b"target"),
            name: b"tag".to_vec(),
            tagger: Identity {
                name: b"T".to_vec(),
                email: b"x@x".to_vec(),
                seconds: 0,
                offset_minutes: 0,
            },
            message: vec![b'a'; size],
            git_signature: None,
        });
        let id = pool.put_metadata(&object).unwrap();
        assert_eq!(id, object.id().unwrap());
        assert_eq!(pool.get_metadata(id, Kind::Tag).unwrap(), object);
        assert_eq!(pool.put_metadata(&object).unwrap(), id);
        assert!(pool.get_metadata(id, Kind::Tree).is_err());
        let id = id.to_string();
        let path = tmp.path().join("objects").join(&id[..2]).join(&id[2..]);
        let mut data = fs::read(&path).unwrap();
        assert_eq!(data[7], u8::from(size > 5));
        if size > 5 {
            data.push(0);
            let len = (data.len() - 24) as u64;
            data[16..24].copy_from_slice(&len.to_le_bytes());
            fs::write(path, data).unwrap();
            assert!(pool.get_metadata(id.parse().unwrap(), Kind::Tag).is_err());
        }
    }
}

#[test]
fn streamed_blob_copy_preserves_exact_content() {
    let tmp = tempfile::tempdir().unwrap();
    let pool = LoosePool::open(tmp.path()).unwrap();
    let payload = vec![0x66; 257 * 1024 + 3];
    let id = pool.put_blob(&payload[..], payload.len() as u64).unwrap();
    let mut recovered = Vec::new();
    pool.copy_blob(id, &mut recovered).unwrap();
    assert_eq!(payload, recovered);
}
