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

#[test]
fn recursive_add_limits_discovery_and_preserves_tracked_ignored_files_and_removals() {
    use ravel::format::{Identity, Kind, MetadataObject};
    let t = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(t.path()).unwrap();
    let main = "main".parse().unwrap();
    let identity = Identity {
        name: b"Fixture".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 40,
        offset_minutes: 0,
    };
    for dir in [
        "scope/cache",
        "scope/nested",
        "scope/empty",
        "scope/.git",
        "outside",
    ] {
        fs::create_dir_all(t.path().join(dir)).unwrap();
    }
    let write = |path: &str, bytes: &[u8]| fs::write(t.path().join(path), bytes).unwrap();
    for path in [
        "scope/cache/tracked",
        "scope/deleted",
        "scope/removed",
        "outside/anchor",
    ] {
        write(path, b"original");
    }
    repo.stage_files(
        [
            "scope/cache/tracked",
            "scope/deleted",
            "scope/removed",
            "outside/anchor",
        ]
        .into_iter()
        .map(|p| p.parse().unwrap())
        .collect(),
    )
    .unwrap();
    repo.commit_staged(&main, identity.clone(), b"base".to_vec())
        .unwrap();
    write(".ravelignore", b"scope/cache/\nscope/local-only\n");
    write("scope/cache/tracked", b"new tracked bytes");
    write("scope/cache/untracked", b"ignored");
    write("scope/local-only", b"ignored");
    write("scope/nested/include", b"ordinary");
    write("scope/.git/keep-private", b"never stage native metadata");
    write("outside/new", b"outside selected roots");
    fs::remove_file(t.path().join("scope/deleted")).unwrap();
    repo.stage_removals(&main, vec!["scope/removed".parse().unwrap()])
        .unwrap();

    let add = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--json")
            .arg("--at")
            .arg(t.path())
            .arg("add")
            .args(args)
            .output()
            .unwrap()
    };
    let receipt = add(&["--recursive", "scope/nested", "scope", "scope/empty"]);
    assert!(receipt.status.success(), "{receipt:?}");
    let names: Vec<_> = repo
        .staged_entries()
        .unwrap()
        .into_iter()
        .map(|row| row.path.as_str().to_owned())
        .collect();
    assert_eq!(names, ["scope/cache/tracked", "scope/nested/include"]);
    assert_eq!(
        fs::read(t.path().join("scope/removed")).unwrap(),
        b"original"
    );
    let result = repo
        .commit_staged(&main, identity, b"scoped add".to_vec())
        .unwrap();
    let commit = repo
        .inspect_revision(&ravel::selector::Revision::Commit(result))
        .unwrap()
        .commit;
    let MetadataObject::Tree(tree) = repo.pool().get_metadata(commit.root, Kind::Tree).unwrap()
    else {
        panic!("not a Tree")
    };
    let scope = tree
        .into_iter()
        .find(|entry| entry.name == b"scope")
        .unwrap()
        .child;
    let MetadataObject::Tree(tree) = repo.pool().get_metadata(scope, Kind::Tree).unwrap() else {
        panic!("not a Tree")
    };
    assert!(
        tree.iter().any(|entry| entry.name == b"deleted"),
        "missing working file must not be staged as deletion"
    );
    assert!(
        !tree.iter().any(|entry| entry.name == b"removed"),
        "explicit staged removal must not be reversed"
    );
    assert!(!add(&["--recursive", ".", "scope"]).status.success());
    let root = add(&["--recursive", "."]);
    assert!(root.status.success(), "{root:?}");
    let names: Vec<_> = repo
        .staged_entries()
        .unwrap()
        .into_iter()
        .map(|row| row.path.as_str().to_owned())
        .collect();
    assert!(names.iter().any(|path| path == "outside/new"));
    assert!(names.iter().any(|path| path == ".ravelignore"));
    assert!(!names.iter().any(|path| path == "scope/cache/untracked"));
}

#[cfg(unix)]
#[test]
fn recursive_add_does_not_follow_linked_files_or_parent_directories() {
    let t = tempfile::tempdir().unwrap();
    let external = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(t.path()).unwrap();
    fs::create_dir(t.path().join("scope")).unwrap();
    fs::write(t.path().join("scope/safe"), b"ordinary").unwrap();
    fs::write(external.path().join("outside"), b"outside scope").unwrap();
    std::os::unix::fs::symlink(external.path(), t.path().join("scope/source")).unwrap();
    assert!(
        repo.stage_recursive(ravel::index::RecursiveAdd::Directories(vec![
            "scope".parse().unwrap()
        ]))
        .is_err()
    );
    assert!(
        repo.stage_recursive(ravel::index::RecursiveAdd::Directories(vec![
            "scope/source".parse().unwrap()
        ]))
        .is_err()
    );
    assert!(
        repo.stage_files(vec!["scope/source/outside".parse().unwrap()])
            .is_err()
    );
    assert!(repo.staged_entries().unwrap().is_empty());
}

#[cfg(any(unix, windows))]
#[test]
fn ordinary_rm_refuses_dirty_batches_and_stages_only_exact_clean_worktree_paths() {
    use ravel::format::Identity;
    let t = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(t.path()).unwrap();
    let main = "main".parse().unwrap();
    fs::write(t.path().join("first"), b"tracked one").unwrap();
    fs::write(t.path().join("second"), b"tracked two").unwrap();
    fs::write(t.path().join("untracked"), b"not tracked").unwrap();
    repo.stage_files(vec!["first".parse().unwrap(), "second".parse().unwrap()])
        .unwrap();
    let tip = repo
        .commit_staged(
            &main,
            Identity {
                name: b"A".to_vec(),
                email: b"a@example.test".to_vec(),
                seconds: 4,
                offset_minutes: 0,
            },
            b"tracked fixture".to_vec(),
        )
        .unwrap();
    let rm = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--json")
            .arg("--at")
            .arg(t.path())
            .arg("rm")
            .args(args)
            .output()
            .unwrap()
    };
    fs::write(t.path().join("second"), b"local edit").unwrap();
    assert!(!rm(&["first", "second"]).status.success());
    assert_eq!(fs::read(t.path().join("first")).unwrap(), b"tracked one");
    assert_eq!(fs::read(t.path().join("second")).unwrap(), b"local edit");
    assert!(repo.pending_switch().unwrap().is_none());
    assert!(!rm(&["first", "untracked"]).status.success());
    assert!(t.path().join("untracked").is_file());
    fs::write(t.path().join("second"), b"tracked two").unwrap();
    let out = rm(&["first"]);
    assert!(out.status.success(), "{out:?}");
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["worktree"], true);
    assert_eq!(json["removed"], serde_json::json!(["first"]));
    assert!(!t.path().join("first").exists());
    let status = repo.workspace_status(false).unwrap();
    assert_eq!(status.len(), 1);
    assert_eq!(status[0].path, "first");
    assert_eq!(status[0].staged, Some(ravel::status::Change::Deleted));
    assert_eq!(status[0].working, None);
    assert_eq!(repo.read_branch(&main).unwrap(), Some(tip));
    assert!(repo.pending_switch().unwrap().is_none());
    let cached = rm(&["--cached", "second"]);
    assert!(cached.status.success(), "{cached:?}");
    assert_eq!(fs::read(t.path().join("second")).unwrap(), b"tracked two");
    assert!(!rm(&["second"]).status.success());
    assert!(t.path().join("second").exists());
    repo.verify(true).unwrap();
}

#[test]
fn scoped_recursive_cli_makes_missing_tracked_removals_explicit_without_touching_files() {
    use ravel::format::Identity;

    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    let repo = Repository::initialize(root).unwrap();
    let scope = root.join("scope");
    fs::create_dir(&scope).unwrap();
    fs::write(scope.join("old"), b"rename over unchanged bytes").unwrap();
    fs::write(root.join("outside"), b"must stay pinned").unwrap();
    repo.stage_files(vec![
        "scope/old".parse().unwrap(),
        "outside".parse().unwrap(),
    ])
    .unwrap();
    repo.commit_staged(
        &"main".parse().unwrap(),
        Identity {
            name: b"Fixture".to_vec(),
            email: b"fixture@example.test".to_vec(),
            seconds: 7,
            offset_minutes: 0,
        },
        b"before".to_vec(),
    )
    .unwrap();
    fs::rename(scope.join("old"), scope.join("new")).unwrap();
    fs::remove_file(root.join("outside")).unwrap();

    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .args(["--json", "--at"])
            .arg(root)
            .args(args)
            .output()
            .unwrap()
    };
    let refused = run(&["add", "--include-deletions", "scope"]);
    assert!(!refused.status.success());
    assert!(repo.staged_entries().unwrap().is_empty());

    let accepted = run(&["add", "--recursive", "--include-deletions", "scope"]);
    assert!(accepted.status.success(), "{accepted:?}");
    let response: serde_json::Value = serde_json::from_slice(&accepted.stdout).unwrap();
    assert_eq!(response["removed"], serde_json::json!(["scope/old"]));
    assert_eq!(response["staged"].as_array().unwrap().len(), 1);
    assert_eq!(response["staged"][0]["path"], "scope/new");
    assert_eq!(
        fs::read(scope.join("new")).unwrap(),
        b"rename over unchanged bytes"
    );
    assert!(!root.join("outside").exists());
}

#[test]
fn staged_topology_transition_checks_all_explicit_removals_before_publishing() {
    use ravel::format::Identity;
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let repo = Repository::initialize(dir).unwrap();
    let main = "main".parse().unwrap();
    let identity = || Identity {
        name: b"Staging Fixture".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 37,
        offset_minutes: 0,
    };
    let commit = |msg: &[u8]| repo.commit_staged(&main, identity(), msg.to_vec());
    fs::write(dir.join("expand"), b"old regular file").unwrap();
    fs::create_dir_all(dir.join("collapse/sub")).unwrap();
    fs::write(dir.join("collapse/a"), b"old directory leaf").unwrap();
    fs::write(
        dir.join("collapse/sub/b"),
        b"must be explicitly removed too",
    )
    .unwrap();
    fs::write(dir.join("retained"), b"preserved original bytes").unwrap();
    repo.stage_files(
        ["expand", "collapse/a", "collapse/sub/b", "retained"]
            .map(|p| p.parse().unwrap())
            .to_vec(),
    )
    .unwrap();
    let base = commit(b"base").unwrap();
    fs::remove_file(dir.join("expand")).unwrap();
    fs::create_dir_all(dir.join("expand/tree")).unwrap();
    fs::write(dir.join("expand/tree/child"), b"new nested file").unwrap();
    fs::remove_dir_all(dir.join("collapse")).unwrap();
    fs::write(dir.join("collapse"), b"new replacement file").unwrap();
    repo.stage_files(
        ["expand/tree/child", "collapse"]
            .map(|p| p.parse().unwrap())
            .to_vec(),
    )
    .unwrap();

    let staged = repo.staged_entries().unwrap();
    assert!(commit(b"refuse missing tombstones").is_err());
    assert_eq!(repo.read_branch(&main).unwrap(), Some(base));
    assert_eq!(repo.staged_entries().unwrap(), staged);
    repo.stage_removals(
        &main,
        ["expand", "collapse/a"]
            .map(|p| p.parse().unwrap())
            .to_vec(),
    )
    .unwrap();
    assert!(commit(b"refuse partial directory replacement").is_err());
    assert_eq!(repo.read_branch(&main).unwrap(), Some(base));
    assert_eq!(repo.staged_entries().unwrap(), staged);

    let removed = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(dir)
        .args(["rm", "--cached", "collapse/sub/b"])
        .output()
        .unwrap();
    assert!(removed.status.success(), "{removed:?}");
    let published = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(dir)
        .args([
            "commit",
            "-m",
            "publish both exact topology transitions",
            "--author-name",
            "Staging Fixture",
            "--author-email",
            "fixture@example.test",
        ])
        .output()
        .unwrap();
    assert!(published.status.success(), "{published:?}");
    let tip = repo.read_branch(&main).unwrap().unwrap();
    assert_ne!(tip, base);
    assert!(repo.staged_entries().unwrap().is_empty());
    assert!(repo.workspace_status(true).unwrap().is_empty());
    let plain = dir.join("materialized");
    repo.materialize(&ravel::selector::Revision::Commit(tip), &plain)
        .unwrap();
    assert_eq!(
        fs::read(plain.join("expand/tree/child")).unwrap(),
        b"new nested file"
    );
    assert_eq!(
        fs::read(plain.join("collapse")).unwrap(),
        b"new replacement file"
    );
    assert_eq!(
        fs::read(plain.join("retained")).unwrap(),
        b"preserved original bytes"
    );
    repo.verify(true).unwrap();
}

#[test]
fn recursive_discovery_budgets_are_exact_and_leave_the_prior_index_on_refusal() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let repo = Repository::initialize(home).unwrap();
    fs::write(home.join("prior"), b"already staged").unwrap();
    repo.stage_files(vec!["prior".parse().unwrap()]).unwrap();
    let prior = repo.staged_entries().unwrap();
    fs::create_dir(home.join("scope")).unwrap();
    fs::write(home.join("scope/a"), b"one").unwrap();
    fs::write(home.join("scope/b"), b"two").unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(home)
            .arg("--json")
            .args(args)
            .output()
            .unwrap()
    };
    for (option, value) in [
        ("--discovery-entries", "1"),
        ("--discovery-path-bytes", "13"),
    ] {
        let rejected = run(&["add", "--recursive", option, value, "scope"]);
        assert!(!rejected.status.success());
        assert!(String::from_utf8_lossy(&rejected.stderr).contains(option));
        assert_eq!(repo.staged_entries().unwrap(), prior);
    }
    let exact = run(&[
        "add",
        "--recursive",
        "--discovery-entries",
        "2",
        "--discovery-path-bytes",
        "14",
        "scope",
    ]);
    assert!(
        exact.status.success(),
        "{}",
        String::from_utf8_lossy(&exact.stderr)
    );
    assert_eq!(repo.staged_entries().unwrap().len(), 3);
    assert!(
        !run(&["add", "--discovery-entries", "2", "scope/a"])
            .status
            .success()
    );
}
