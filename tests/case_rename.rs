#![cfg(target_os = "linux")]
use std::{fs, path::Path, process::Command};

fn ravel(at: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_ravel"))
        .current_dir(at)
        .args(args)
        .output()
        .unwrap()
}
fn ok(at: &Path, args: &[&str]) {
    let result = ravel(at, args);
    assert!(result.status.success(), "{args:?}: {result:?}");
}
fn commit(at: &Path, msg: &str) {
    ok(
        at,
        &[
            "commit",
            "-m",
            msg,
            "--author-name",
            "A",
            "--author-email",
            "a@example.test",
        ],
    );
}

#[test]
fn independent_leaf_spellings_round_trip_without_overwriting_untracked_entries() {
    let dir = tempfile::tempdir().unwrap();
    let at = dir.path();
    ok(at, &["init"]);
    fs::create_dir(at.join("pkg")).unwrap();
    let upper = at.join("pkg/README");
    let lower = at.join("pkg/readme");
    fs::write(&upper, b"original\n").unwrap();
    ok(at, &["add", "pkg/README"]);
    commit(at, "original spelling");
    ok(at, &["branch", "original"]);
    fs::rename(&upper, &lower).unwrap();
    ok(at, &["rm", "--cached", "pkg/README"]);
    ok(at, &["add", "pkg/readme"]);
    commit(at, "other spelling");
    ok(at, &["switch", "original"]);
    assert_eq!(fs::read(&upper).unwrap(), b"original\n");
    assert!(!lower.exists());
    fs::write(&lower, b"untracked\n").unwrap();
    let result = ravel(at, &["switch", "main"]);
    assert!(!result.status.success());
    assert_eq!(fs::read(&upper).unwrap(), b"original\n");
    assert_eq!(fs::read(&lower).unwrap(), b"untracked\n");
}
