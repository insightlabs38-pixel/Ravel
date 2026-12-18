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

#[test]
fn divergent_preflight_refuses_dirty_changes_without_mutating_files_or_active_branch() {
    use ravel::{
        format::{Kind, MetadataObject},
        transition::Transition,
    };
    let dir = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(dir.path()).unwrap();
    let main = "main".parse().unwrap();
    let topic = "topic".parse().unwrap();
    let who = Identity {
        name: b"A".to_vec(),
        email: b"a@example.test".to_vec(),
        seconds: 0,
        offset_minutes: 0,
    };
    let file = dir.path().join("file");
    fs::write(&file, b"base").unwrap();
    repo.stage_files(vec!["file".parse().unwrap()]).unwrap();
    let base = repo
        .commit_staged(&main, who.clone(), b"base".to_vec())
        .unwrap();
    repo.compare_and_set_branch(&topic, None, base).unwrap();
    repo.switch_identical(&topic).unwrap();
    fs::write(&file, b"topic").unwrap();
    repo.stage_files(vec!["file".parse().unwrap()]).unwrap();
    let updated = repo.commit_staged(&topic, who, b"topic".to_vec()).unwrap();
    fs::write(&file, b"unrelated dirty change").unwrap();
    assert_eq!(
        repo.prepare_switch(&main).unwrap_err().kind(),
        ErrorKind::WouldBlock
    );
    assert_eq!(fs::read(&file).unwrap(), b"unrelated dirty change");
    fs::write(&file, b"topic").unwrap();
    let plan = repo.prepare_switch(&main).unwrap();
    assert_eq!(plan.old_tip, Some(updated));
    assert_eq!(plan.new_tip, base);
    assert!(matches!(plan.changes[0].1, Transition::Replace { .. }));
    let MetadataObject::Commit(committed) =
        repo.pool().get_metadata(updated, Kind::Commit).unwrap()
    else {
        panic!("missing commit")
    };
    assert!(!committed.message.is_empty());
    assert_eq!(repo.current_branch().unwrap(), topic);
    let operation = repo.record_switch_intent(&main).unwrap();
    let reopened = Repository::open(dir.path()).unwrap();
    let pending = reopened.pending_switch().unwrap().unwrap();
    assert_eq!(pending.operation, operation);
    assert_eq!(pending.plan.old_tip, Some(updated));
    assert_eq!(pending.plan.new_tip, base);
    assert_eq!(pending.plan.changes, plan.changes);
    assert_eq!(pending.plan.index_generation(), plan.index_generation());
    let path = "file".parse().unwrap();
    assert!(reopened.stage_files(vec![path]).is_err());
    assert!(reopened.record_switch_intent(&main).is_err());
    assert_eq!(reopened.current_branch().unwrap(), topic);
    assert!(
        !reopened
            .cancel_prepared_switch(uuid::Uuid::new_v4())
            .unwrap()
    );
    assert!(reopened.pending_switch().unwrap().is_some());
    assert!(reopened.cancel_prepared_switch(operation).unwrap());
    assert!(reopened.pending_switch().unwrap().is_none());
    assert_eq!(fs::read(file).unwrap(), b"topic");
}

#[test]
fn cooperating_worktree_lock_blocks_conflicting_processes_and_releases_on_close() {
    use fs2::FileExt;
    let dir = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(dir.path()).unwrap();
    let main = "main".parse().unwrap();
    let staged = dir.path().join("restore-me");
    fs::write(&staged, b"original").unwrap();
    repo.stage_files(vec!["restore-me".parse().unwrap()])
        .unwrap();
    repo.commit_staged(
        &main,
        Identity {
            name: b"A".to_vec(),
            email: b"a@example.test".to_vec(),
            seconds: 0,
            offset_minutes: 0,
        },
        b"snapshot".to_vec(),
    )
    .unwrap();
    fs::remove_file(&staged).unwrap();
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(dir.path().join(".ravel/init.lock"))
        .unwrap();
    let status = || {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(dir.path())
            .arg("status")
            .output()
            .unwrap()
    };
    FileExt::try_lock_shared(&lock).unwrap();
    assert!(status().status.success(), "shared readers should coexist");
    assert!(
        repo.restore_missing(&main, &"restore-me".parse().unwrap())
            .is_err()
    );
    assert!(!staged.exists());
    FileExt::unlock(&lock).unwrap();
    FileExt::try_lock_exclusive(&lock).unwrap();
    assert!(!status().status.success());
    let path = dir.path().join("file");
    fs::write(&path, b"unchanged").unwrap();
    assert!(repo.stage_files(vec!["file".parse().unwrap()]).is_err());
    drop(lock);
    repo.restore_missing(&main, &"restore-me".parse().unwrap())
        .unwrap();
    assert_eq!(fs::read(staged).unwrap(), b"original");
    let result = status();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(fs::read(path).unwrap(), b"unchanged");
}
