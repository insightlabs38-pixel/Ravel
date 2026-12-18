use ravel::{format::Identity, repository::Repository};
use std::{fs, io::ErrorKind, process::Command};

#[test]
fn identical_tree_switch_preserves_dirty_bytes_and_commits_follow_the_workspace() {
    let dir = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(dir.path()).unwrap();
    let main = "main".parse().unwrap();
    let topic = "topic".parse().unwrap();
    let path = "file".parse::<ravel::path::RepoPath>().unwrap();
    let file = dir.path().join("file");
    let who = Identity {
        name: b"A".to_vec(),
        email: b"a@example.test".to_vec(),
        seconds: 0,
        offset_minutes: 0,
    };
    fs::write(&file, b"first").unwrap();
    repo.stage_files(vec![path.clone()]).unwrap();
    let base = repo
        .commit_staged(&main, who.clone(), b"first".to_vec())
        .unwrap();
    repo.compare_and_set_branch(&topic, None, base).unwrap();
    fs::write(&file, b"dirty").unwrap();
    repo.stage_files(vec![path.clone()]).unwrap();
    assert_eq!(
        repo.switch_identical(&topic).unwrap_err().kind(),
        ErrorKind::WouldBlock
    );
    repo.unstage(vec![path.clone()]).unwrap();
    let r = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(dir.path())
        .args(["switch", "topic"])
        .output()
        .unwrap();
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    assert_eq!(fs::read(&file).unwrap(), b"dirty");
    let reopened = Repository::open(dir.path()).unwrap();
    assert_eq!(reopened.current_branch().unwrap(), topic);
    reopened.stage_files(vec![path]).unwrap();
    assert!(
        reopened
            .commit_staged(&main, who.clone(), b"wrong".to_vec())
            .is_err()
    );
    let output = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--json")
        .arg("--at")
        .arg(dir.path())
        .args([
            "commit",
            "--author-name",
            "A",
            "--author-email",
            "a@example.test",
            "-m",
            "topic",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let receipt: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let next = receipt["commit"].as_str().unwrap().parse().unwrap();
    assert_eq!(reopened.read_branch(&main).unwrap(), Some(base));
    assert_eq!(reopened.read_branch(&topic).unwrap(), Some(next));
    assert_eq!(
        reopened.switch_identical(&main).unwrap_err().kind(),
        ErrorKind::WouldBlock
    );
    assert_eq!(reopened.current_branch().unwrap(), topic);
    let plan = reopened.plan_switch(&main).unwrap();
    assert_eq!(plan.len(), 1);
    assert_eq!(plan[0].0.as_str(), "file");
    assert!(matches!(
        plan[0].1,
        ravel::transition::Transition::Replace { .. }
    ));
    assert_eq!(fs::read(&file).unwrap(), b"dirty");
}
