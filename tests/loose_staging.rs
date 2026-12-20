#![cfg(any(unix, windows))]
use ravel::{object::ObjectId, pool::LoosePool};
use std::{
    fs,
    io::{self, Read},
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};
const TOTAL: u64 = 16 << 20;
const PARTIAL: u64 = 4 << 20;

struct Controlled {
    root: std::path::PathBuf,
    remaining: u64,
}
impl io::Read for Controlled {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        if self.remaining == 0 {
            fs::write(self.root.join("stage-ready"), [])?;
            std::thread::sleep(Duration::from_secs(20));
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "test cut not sent",
            ));
        }
        let n = self.remaining.min(into.len() as u64) as usize;
        into[..n].fill(0xA5);
        self.remaining -= n as u64;
        Ok(n)
    }
}

#[test]
fn stage_cut_child() {
    let Some(root) = std::env::var_os("RAVEL_TEST_LOOSE_STAGE_ROOT") else {
        return;
    };
    let root = Path::new(&root);
    LoosePool::open(root)
        .unwrap()
        .put_blob(
            Controlled {
                root: root.to_path_buf(),
                remaining: PARTIAL,
            },
            TOTAL,
        )
        .unwrap();
}

#[test]
fn isolated_large_stage_can_recover_after_process_exit_without_changing_published_blobs() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let pool = LoosePool::open(root).unwrap();
    let small = pool.put_blob(&b"small"[..], 5).unwrap();
    assert!(!root.join("staging-loose-blob-v1").exists());
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "stage_cut_child"])
        .env("RAVEL_TEST_LOOSE_STAGE_ROOT", root)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    for _ in 0..150 {
        if root.join("stage-ready").is_file() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let ready = root.join("stage-ready").is_file();
    let blocked = pool.inspect_loose_staging(true);
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(ready, "writer never staged its bytes");
    assert_eq!(blocked.unwrap_err().kind(), io::ErrorKind::WouldBlock);
    let view = pool.inspect_loose_staging(false).unwrap();
    assert_eq!(view.staged_files, 1);
    assert_eq!(view.staged_bytes, PARTIAL + 24);
    let shelf = root.join("staging-loose-blob-v1");
    let unknown = shelf.join("leave-owner-note");
    fs::write(&unknown, b"keep").unwrap();
    assert!(pool.inspect_loose_staging(true).is_err());
    assert_eq!(
        pool.inspect_loose_staging(false).unwrap().staged_bytes,
        view.staged_bytes
    );
    assert_eq!(fs::read(&unknown).unwrap(), b"keep");
    fs::remove_file(&unknown).unwrap();
    let swept = pool.inspect_loose_staging(true).unwrap();
    assert_eq!(swept.removed_files, 1);
    assert_eq!(swept.removed_bytes, PARTIAL + 24);
    assert_eq!(pool.inspect_loose_staging(false).unwrap().staged_files, 0);
    pool.verify_blob(small).unwrap();
    let large: ObjectId = pool.put_blob(io::repeat(0xA5).take(TOTAL), TOTAL).unwrap();
    pool.verify_blob(large).unwrap();
    assert_eq!(pool.inspect_loose_staging(false).unwrap().staged_files, 0);
}
