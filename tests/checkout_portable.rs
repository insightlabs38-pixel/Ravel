#![cfg(any(unix, windows))]

use ravel::{format::Identity, repository::Repository};
use std::{fs, path::Path, process::Command};

fn run(root: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(root)
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn checkout_writes_an_exact_ordinary_tree_and_refuses_dirty_files() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let repo = Repository::initialize(root).unwrap();
    let main = "main".parse().unwrap();
    let first = "earlier".parse().unwrap();
    let who = Identity {
        name: b"Fixture".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 2025,
        offset_minutes: 0,
    };

    fs::write(root.join("tracked"), b"first").unwrap();
    repo.stage_files(vec!["tracked".parse().unwrap()]).unwrap();
    let before = repo
        .commit_staged(&main, who.clone(), b"initial".to_vec())
        .unwrap();
    repo.compare_and_set_branch(&first, None, before).unwrap();

    fs::write(root.join("tracked"), b"second").unwrap();
    fs::create_dir(root.join("nested")).unwrap();
    fs::write(root.join("nested/new"), b"exact new content").unwrap();
    repo.stage_files(vec![
        "tracked".parse().unwrap(),
        "nested/new".parse().unwrap(),
    ])
    .unwrap();
    let after = repo
        .commit_staged(&main, who, b"new files".to_vec())
        .unwrap();

    fs::write(root.join("tracked"), b"keep dirty version").unwrap();
    let refused = run(root, &["switch", "earlier"]);
    assert!(!refused.status.success());
    assert_eq!(
        fs::read(root.join("tracked")).unwrap(),
        b"keep dirty version"
    );
    assert_eq!(repo.current_branch().unwrap(), main);
    assert!(repo.pending_switch().unwrap().is_none());
    fs::write(root.join("tracked"), b"second").unwrap();

    let output = run(root, &["switch", "earlier"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(fs::read(root.join("tracked")).unwrap(), b"first");
    assert!(!root.join("nested/new").exists());
    assert_eq!(repo.read_branch(&first).unwrap(), Some(before));
    assert_eq!(repo.read_branch(&main).unwrap(), Some(after));

    let output = run(root, &["switch", "main"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(fs::read(root.join("tracked")).unwrap(), b"second");
    assert_eq!(
        fs::read(root.join("nested/new")).unwrap(),
        b"exact new content"
    );
    assert_eq!(repo.current_branch().unwrap(), main);
    assert!(repo.pending_switch().unwrap().is_none());
    repo.verify(true).unwrap();
}
