use ravel::{object::blob_id, repository::Repository};
use std::{fs, process::Command};

#[test]
fn explicit_staging_isolated_from_later_worktree_changes() {
    let dir = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(dir.path()).unwrap();
    fs::write(dir.path().join("a"), b"first").unwrap();
    fs::write(dir.path().join("b"), b"not staged").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .args(["--at"])
        .arg(dir.path())
        .args(["add", "a"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    fs::write(dir.path().join("a"), b"second").unwrap();
    let staged = repo.staged_entries().unwrap();
    assert_eq!(staged.len(), 1);
    assert_eq!(staged[0].path.as_str(), "a");
    assert_eq!(staged[0].id, blob_id(b"first"));
    assert_eq!(
        Repository::open(dir.path())
            .unwrap()
            .staged_entries()
            .unwrap(),
        staged
    );
}

#[test]
fn failed_file_batch_does_not_update_the_index() {
    let dir = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(dir.path()).unwrap();
    fs::write(dir.path().join("a"), b"first").unwrap();
    assert!(
        repo.stage_files(vec!["a".parse().unwrap(), "missing".parse().unwrap()])
            .is_err()
    );
    assert!(repo.staged_entries().unwrap().is_empty());
}

#[cfg(unix)]
#[test]
fn link_to_a_file_outside_the_repository_is_not_staged() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(dir.path()).unwrap();
    let target = outside.path().join("external");
    fs::write(&target, b"external").unwrap();
    std::os::unix::fs::symlink(target, dir.path().join("link")).unwrap();
    assert!(repo.stage_files(vec!["link".parse().unwrap()]).is_err());
    assert!(repo.staged_entries().unwrap().is_empty());
}

#[test]
fn commits_use_the_staged_snapshot_and_keep_unmodified_tree_entries() {
    use ravel::format::{Identity, Kind, MetadataObject};
    let dir = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(dir.path()).unwrap();
    let main = "main".parse().unwrap();
    let who = Identity {
        name: b"Author".to_vec(),
        email: b"a@example.test".to_vec(),
        seconds: 0,
        offset_minutes: 0,
    };
    fs::create_dir(dir.path().join("nested")).unwrap();
    fs::write(dir.path().join("a"), b"first").unwrap();
    fs::write(dir.path().join("nested/b"), b"nested").unwrap();
    repo.stage_files(vec!["nested/b".parse().unwrap(), "a".parse().unwrap()])
        .unwrap();
    fs::write(dir.path().join("a"), b"unstaged").unwrap();
    let first = repo
        .commit_staged(&main, who.clone(), b"first".to_vec())
        .unwrap();
    assert!(repo.staged_entries().unwrap().is_empty());
    let first_tree = repo.first_parent_log(&main, 1).unwrap()[0].1.root;
    let MetadataObject::Tree(initial) = repo.pool().get_metadata(first_tree, Kind::Tree).unwrap()
    else {
        panic!("not tree")
    };
    assert_eq!(initial[0].child, blob_id(b"first"));
    repo.stage_files(vec!["a".parse().unwrap()]).unwrap();
    let second = repo.commit_staged(&main, who, b"second".to_vec()).unwrap();
    let history = repo.first_parent_log(&main, 10).unwrap();
    assert_eq!(
        history.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
        vec![second, first]
    );
    let MetadataObject::Tree(later) = repo
        .pool()
        .get_metadata(history[0].1.root, Kind::Tree)
        .unwrap()
    else {
        panic!("not tree")
    };
    assert_eq!(later[1], initial[1]);
    assert_eq!(later[0].child, blob_id(b"unstaged"));
}

#[test]
fn cli_init_add_commit_log_survive_new_processes_without_capturing_unstaged_files() {
    let dir = tempfile::tempdir().unwrap();
    let cli = |args: &[&str]| {
        let r = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(dir.path())
            .arg("--json")
            .args(args)
            .output()
            .unwrap();
        assert!(
            r.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&r.stderr)
        );
        serde_json::from_slice::<serde_json::Value>(&r.stdout).unwrap()
    };
    cli(&["init"]);
    fs::write(dir.path().join("chosen"), b"staged").unwrap();
    fs::write(dir.path().join("untracked"), b"not included").unwrap();
    cli(&["add", "chosen"]);
    fs::write(dir.path().join("chosen"), b"changed later").unwrap();
    let receipt = cli(&[
        "commit",
        "--author-name",
        "Developer",
        "--author-email",
        "developer@example.test",
        "-m",
        "First",
    ]);
    let log = cli(&["log", "--limit", "1"]);
    assert_eq!(log["commits"][0]["id"], receipt["commit"]);
    let repo = Repository::open(dir.path()).unwrap();
    let history = repo.first_parent_log(&"main".parse().unwrap(), 1).unwrap();
    let tree = repo
        .pool()
        .get_metadata(history[0].1.root, ravel::format::Kind::Tree)
        .unwrap();
    let ravel::format::MetadataObject::Tree(tree) = tree else {
        panic!("expected a tree")
    };
    assert_eq!(tree.len(), 1);
    assert_eq!(tree[0].name, b"chosen");
    assert_eq!(tree[0].child, blob_id(b"staged"));
}

#[test]
fn cached_removal_is_reversible_then_prunes_an_empty_subtree_on_commit() {
    use ravel::{
        format::{Identity, Kind, MetadataObject},
        status::Change,
    };
    let dir = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(dir.path()).unwrap();
    let main = "main".parse().unwrap();
    let who = Identity {
        name: b"A".to_vec(),
        email: b"a@example.test".to_vec(),
        seconds: 0,
        offset_minutes: 0,
    };
    let nested = dir.path().join("nested");
    fs::create_dir(&nested).unwrap();
    let file = nested.join("a");
    fs::write(&file, b"kept").unwrap();
    let path = "nested/a".parse::<ravel::path::RepoPath>().unwrap();
    repo.stage_files(vec![path.clone()]).unwrap();
    repo.commit_staged(&main, who.clone(), b"first".to_vec())
        .unwrap();
    repo.stage_removals(&main, vec![path.clone()]).unwrap();
    let state = repo.status(&main, true).unwrap();
    assert_eq!(state[0].staged, Some(Change::Deleted));
    assert_eq!(state[0].working, Some(Change::Untracked));
    assert_eq!(repo.unstage(vec![path.clone()]).unwrap(), 1);
    assert!(repo.status(&main, true).unwrap().is_empty());
    let r = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .args(["--at"])
        .arg(dir.path())
        .args(["rm", "--cached", "nested/a"])
        .output()
        .unwrap();
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    repo.commit_staged(&main, who, b"removed".to_vec()).unwrap();
    let log = repo.first_parent_log(&main, 1).unwrap();
    assert_eq!(
        repo.pool().get_metadata(log[0].1.root, Kind::Tree).unwrap(),
        MetadataObject::Tree(vec![])
    );
    assert_eq!(fs::read(file).unwrap(), b"kept");
}
