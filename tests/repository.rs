use ravel::repository::Repository;
use std::{fs, io::ErrorKind, process::Command};

#[test]
fn cli_initializes_and_reopens_an_independent_private_pool() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("untouched"), b"workspace").unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .args(["--json", "--at"])
        .arg(dir.path())
        .arg("init")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    let repo = Repository::open(dir.path()).unwrap();
    assert_eq!(value["repository"]["id"], repo.info().id.to_string());
    assert_ne!(repo.info().id, repo.info().pool_id);
    assert_eq!(repo.info().default_branch, "main");
    assert_eq!(
        fs::read(dir.path().join("untouched")).unwrap(),
        b"workspace"
    );
    assert!(
        matches!(Repository::initialize(dir.path()), Err(e) if e.kind()==ErrorKind::AlreadyExists)
    );
    let id = repo.pool().put_blob(&b"abc"[..], 3).unwrap();
    repo.pool().verify_blob(id).unwrap();
}

#[test]
fn incomplete_ready_marker_is_not_opened_and_committed_ids_resume() {
    let dir = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(dir.path()).unwrap();
    let previous = repo.info().clone();
    fs::remove_file(dir.path().join(".ravel/READY")).unwrap();
    assert!(Repository::open(dir.path()).is_err());
    let resumed = Repository::initialize(dir.path()).unwrap();
    assert_eq!(resumed.info(), &previous);
    let stranger = uuid::Uuid::new_v4().to_string();
    fs::write(dir.path().join(".ravel/pool/ID"), stranger).unwrap();
    assert!(Repository::open(dir.path()).is_err());
}

#[test]
fn opening_missing_objects_does_not_create_a_replacement_directory() {
    let dir = tempfile::tempdir().unwrap();
    Repository::initialize(dir.path()).unwrap();
    let objects = dir.path().join(".ravel/pool/objects");
    fs::remove_dir(&objects).unwrap();
    assert!(Repository::open(dir.path()).is_err());
    assert!(!objects.exists());
}

#[test]
fn unknown_repository_versions_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    Repository::initialize(dir.path()).unwrap();
    let c = rusqlite::Connection::open(dir.path().join(".ravel/state.sqlite")).unwrap();
    c.pragma_update(None, "user_version", 99).unwrap();
    assert!(matches!(Repository::open(dir.path()), Err(e) if e.kind()==ErrorKind::InvalidData));
}

#[test]
fn concurrent_initialization_has_only_one_winner() {
    let dir = tempfile::tempdir().unwrap();
    let gate = std::sync::Barrier::new(4);
    std::thread::scope(|s| {
        let jobs: Vec<_> = (0..4)
            .map(|_| {
                s.spawn(|| {
                    gate.wait();
                    Repository::initialize(dir.path()).map(|r| r.info().clone())
                })
            })
            .collect();
        let accepted: Vec<_> = jobs
            .into_iter()
            .filter_map(|j| j.join().unwrap().ok())
            .collect();
        assert_eq!(accepted.len(), 1);
        assert_eq!(Repository::open(dir.path()).unwrap().info(), &accepted[0]);
    });
}
