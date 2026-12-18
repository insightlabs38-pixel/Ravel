use ravel::{format::Identity, refs::RefUpdate, repository::Repository};
use std::{fs, io::ErrorKind, process::Command};

#[test]
fn named_branch_restores_its_committed_bytes_only_to_a_missing_file() {
    let dir = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(dir.path()).unwrap();
    let main = "main".parse().unwrap();
    let archive = "archive/v1".parse().unwrap();
    let who = Identity {
        name: b"A".to_vec(),
        email: b"a@example.test".to_vec(),
        seconds: 0,
        offset_minutes: 0,
    };
    let path = "nested/file".parse::<ravel::path::RepoPath>().unwrap();
    let parent = dir.path().join("nested");
    fs::create_dir(&parent).unwrap();
    let file = parent.join("file");
    fs::write(&file, b"old").unwrap();
    repo.stage_files(vec![path.clone()]).unwrap();
    let old = repo
        .commit_staged(&main, who.clone(), b"old".to_vec())
        .unwrap();
    assert_eq!(
        repo.compare_and_set_branch(&archive, None, old).unwrap(),
        RefUpdate::Applied
    );
    fs::write(&file, b"new").unwrap();
    repo.stage_files(vec![path.clone()]).unwrap();
    repo.commit_staged(&main, who, b"new".to_vec()).unwrap();
    assert_eq!(
        repo.restore_missing(&archive, &path).unwrap_err().kind(),
        ErrorKind::AlreadyExists
    );
    assert_eq!(fs::read(&file).unwrap(), b"new");
    fs::remove_file(&file).unwrap();
    let r = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(dir.path())
        .args(["restore", "--from", "archive/v1", "nested/file"])
        .output()
        .unwrap();
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    assert_eq!(fs::read(&file).unwrap(), b"old");
    assert_eq!(fs::read_dir(parent).unwrap().count(), 1);
    assert_eq!(repo.branches().unwrap()[0], (archive, old));
}

#[test]
fn restore_rejects_corrupt_source_and_leaves_no_partial_file() {
    let dir = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(dir.path()).unwrap();
    let main = "main".parse().unwrap();
    let path = "file".parse::<ravel::path::RepoPath>().unwrap();
    let file = dir.path().join("file");
    fs::write(&file, b"exact").unwrap();
    let entries = repo.stage_files(vec![path.clone()]).unwrap();
    let who = Identity {
        name: b"A".to_vec(),
        email: b"a@example.test".to_vec(),
        seconds: 0,
        offset_minutes: 0,
    };
    repo.commit_staged(&main, who, b"original".to_vec())
        .unwrap();
    fs::remove_file(&file).unwrap();
    let hex = entries[0].id.to_string();
    let body = dir
        .path()
        .join(".ravel/pool/objects")
        .join(&hex[..2])
        .join(&hex[2..]);
    let mut bytes = fs::read(&body).unwrap();
    bytes[24] ^= 1;
    fs::write(body, bytes).unwrap();
    assert!(repo.restore_missing(&main, &path).is_err());
    assert!(!file.exists());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}
