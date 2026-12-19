use ravel::{object::blob_id, pool::LoosePool};
use std::{fs, io::ErrorKind, sync::Arc};

#[test]
fn small_blob_fast_path_retains_raw_format_lengths_and_corruption_checks() {
    let t = tempfile::tempdir().unwrap();
    let pool = LoosePool::open(t.path()).unwrap();
    for length in [0, 1, 4095, 4096, 4097, 65536] {
        let data = vec![0x83; length];
        let id = pool.put_blob(data.as_slice(), length as u64).unwrap();
        assert_eq!(id, blob_id(&data));
        let text = id.to_string();
        let path = t.path().join("objects").join(&text[..2]).join(&text[2..]);
        let envelope = fs::read(&path).unwrap();
        assert_eq!(&envelope[..4], b"RVOB");
        assert_eq!(&envelope[24..], data);
        assert_eq!(pool.put_blob(data.as_slice(), length as u64).unwrap(), id);
        assert_eq!(
            pool.put_blob(data.as_slice(), (length + 1) as u64)
                .unwrap_err()
                .kind(),
            ErrorKind::UnexpectedEof
        );
        if length != 0 {
            assert_eq!(
                pool.put_blob(data.as_slice(), (length - 1) as u64)
                    .unwrap_err()
                    .kind(),
                ErrorKind::InvalidData
            );
        }
        if length == 4096 {
            let mut corrupted = envelope;
            *corrupted.last_mut().unwrap() ^= 1;
            fs::write(&path, corrupted).unwrap();
            assert_eq!(
                pool.put_blob(data.as_slice(), length as u64)
                    .unwrap_err()
                    .kind(),
                ErrorKind::InvalidData
            );
        }
    }
    assert!(
        fs::read_dir(t.path().join("objects")).unwrap().all(|p| p
            .unwrap()
            .file_type()
            .unwrap()
            .is_dir())
    );
}

#[test]
fn concurrent_small_uploads_share_one_verified_loose_file() {
    let t = tempfile::tempdir().unwrap();
    let pool = Arc::new(LoosePool::open(t.path()).unwrap());
    let data = [0xb3; 4096];
    let id = blob_id(&data);
    std::thread::scope(|scope| {
        for _ in 0..12 {
            let pool = pool.clone();
            scope.spawn(move || assert_eq!(pool.put_blob(&data[..], 4096).unwrap(), id));
        }
    });
    pool.verify_blob(id).unwrap();
    let objects = t.path().join("objects");
    assert_eq!(fs::read_dir(&objects).unwrap().count(), 1);
    let hex = id.to_string();
    assert_eq!(fs::read_dir(objects.join(&hex[..2])).unwrap().count(), 1);
}
