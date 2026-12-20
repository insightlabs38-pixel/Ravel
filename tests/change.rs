use ravel::{format::Identity, repository::Repository};
use serde_json::Value;
use std::{fs, path::Path, process::Command};

fn cli(root: &Path, args: &[&str], success: bool) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--json")
        .arg("--at")
        .arg(root)
        .args(args)
        .output()
        .unwrap();
    assert_eq!(
        out.status.success(),
        success,
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(if success { &out.stdout } else { &out.stderr }).unwrap()
}

#[test]
fn managed_change_revisions_capture_only_explicit_paths_and_keep_index_and_ref() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let repo = Repository::initialize(root).unwrap();
    for path in ["selected", "unrelated", "removed"] {
        fs::write(root.join(path), b"base\n").unwrap();
    }
    repo.stage_files(
        ["selected", "unrelated", "removed"]
            .into_iter()
            .map(|p| p.parse().unwrap())
            .collect(),
    )
    .unwrap();
    let who = Identity {
        name: b"A".to_vec(),
        email: b"a@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let main = "main".parse().unwrap();
    let base = repo.commit_staged(&main, who, b"base".to_vec()).unwrap();
    let created = cli(
        root,
        &[
            "change",
            "create",
            "feature",
            "--description",
            "selected only",
        ],
        true,
    );
    let stable = created["change"]["id"].as_str().unwrap();
    let start = created["change"]["current"]["id"].as_str().unwrap();
    fs::write(root.join("unrelated"), b"staged but not part of change\n").unwrap();
    repo.stage_files(vec!["unrelated".parse().unwrap()])
        .unwrap();
    fs::write(root.join("selected"), b"selection\n").unwrap();
    let update = cli(
        root,
        &[
            "change",
            "revise",
            stable,
            "--path",
            "selected",
            "--remove",
            "removed",
            "--expect",
            start,
            "-m",
            "advance selected path",
            "--author-name",
            "A",
            "--author-email",
            "a@example.test",
        ],
        true,
    );
    let current = update["revision"]["id"].as_str().unwrap();
    let proposed = update["revision"]["proposed"].as_str().unwrap();
    assert_eq!(update["revision"]["change"], stable);
    assert_eq!(update["revision"]["previous"], start);
    assert_eq!(update["revision"]["base"], base.to_string());
    assert_ne!(proposed, base.to_string());
    assert_eq!(repo.read_branch(&main).unwrap(), Some(base));
    assert_eq!(repo.staged_entries().unwrap()[0].path.as_str(), "unrelated");
    assert_eq!(fs::read(root.join("removed")).unwrap(), b"base\n");
    let comparison = cli(root, &["change", "compare", start, current], true);
    let paths: Vec<_> = comparison["paths"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, ["removed", "selected"]);

    fs::write(root.join("selected"), b"later edit\n").unwrap();
    cli(
        root,
        &[
            "change",
            "revise",
            stable,
            "--path",
            "selected",
            "--expect",
            start,
            "-m",
            "stale",
            "--author-name",
            "A",
            "--author-email",
            "a@example.test",
        ],
        false,
    );
    let renamed = cli(root, &["change", "rename", stable, "review"], true);
    assert_eq!(renamed["change"]["id"], stable);
    assert_eq!(renamed["change"]["current"]["id"], current);
    let history = cli(root, &["change", "log", "review"], true);
    assert_eq!(history["revisions"].as_array().unwrap().len(), 2);
    assert_eq!(history["revisions"][1]["id"], start);
    assert_eq!(repo.verify(true).unwrap().change_revisions, 2);
}

#[test]
fn only_one_concurrent_capture_can_advance_the_same_change_revision() {
    use ravel::changes::RevisionCapture;
    let tmp = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(tmp.path()).unwrap();
    for file in ["a", "b"] {
        fs::write(tmp.path().join(file), b"initial").unwrap();
    }
    repo.stage_files(vec!["a".parse().unwrap(), "b".parse().unwrap()])
        .unwrap();
    let who = Identity {
        name: b"A".to_vec(),
        email: b"a@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let main = "main".parse().unwrap();
    let base = repo
        .commit_staged(&main, who.clone(), b"base".to_vec())
        .unwrap();
    let start = repo
        .create_change(
            "race",
            "compare expected revision",
            &ravel::selector::Revision::Current,
        )
        .unwrap();
    for file in ["a", "b"] {
        fs::write(tmp.path().join(file), file.as_bytes()).unwrap();
    }
    let barrier = std::sync::Barrier::new(2);
    let results = std::thread::scope(|scope| {
        ["a", "b"]
            .into_iter()
            .map(|file| {
                let root = tmp.path();
                let who = who.clone();
                let barrier = &barrier;
                scope.spawn(move || {
                    let repo = Repository::open(root).unwrap();
                    barrier.wait();
                    repo.revise_change(
                        "race",
                        RevisionCapture {
                            include: vec![file.parse().unwrap()],
                            remove: Vec::new(),
                            author: who,
                            message: file.into(),
                            expected: start.current.id,
                        },
                    )
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|job| job.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    assert_eq!(repo.change_log("race", 10).unwrap().len(), 2);
    assert_eq!(repo.read_branch(&main).unwrap(), Some(base));
    assert!(repo.staged_entries().unwrap().is_empty());
}

#[test]
fn local_reviews_follow_exact_revisions_even_when_proposed_trees_repeat() {
    use ravel::{change_review::Decision, changes::RevisionCapture, selector::Revision};
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let repo = Repository::initialize(root).unwrap();
    let who = Identity {
        name: b"A".to_vec(),
        email: b"a@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    fs::write(root.join("note"), b"baseline").unwrap();
    repo.stage_files(vec!["note".parse().unwrap()]).unwrap();
    let main = "main".parse().unwrap();
    let head = repo
        .commit_staged(&main, who.clone(), b"base".to_vec())
        .unwrap();
    let c = repo
        .create_change(
            "feature",
            "local decision evidence",
            &Revision::Commit(head),
        )
        .unwrap();
    let edit = |value: &[u8], expected| {
        fs::write(root.join("note"), value).unwrap();
        repo.revise_change(
            "feature",
            RevisionCapture {
                include: vec!["note".parse().unwrap()],
                remove: vec![],
                author: who.clone(),
                message: "review fixture".into(),
                expected,
            },
        )
        .unwrap()
    };
    let first = edit(b"proposal", c.current.id);
    let receipt = cli(
        root,
        &[
            "change",
            "review",
            "feature",
            "--revision",
            &first.id.to_string(),
            "--reviewer",
            "Alice",
            "--decision",
            "approve",
        ],
        true,
    );
    assert_eq!(receipt["review"]["reviewer"], "alice");
    assert_eq!(
        receipt["review"]["proposed_commit"],
        first.proposed.to_string()
    );
    assert_eq!(repo.change_reviews("feature", None).unwrap().approvals, 1);
    repo.record_change_review(
        "feature",
        first.id,
        "bob",
        Decision::RequestChanges,
        "Please add a test",
    )
    .unwrap();
    assert!(
        repo.record_change_review(
            "feature",
            first.id,
            "someone_else",
            Decision::RequestChanges,
            ""
        )
        .is_err()
    );
    repo.record_change_review("feature", first.id, "bob", Decision::Withdraw, "")
        .unwrap();
    let history = repo.change_reviews("feature", Some(first.id)).unwrap();
    assert_eq!(history.event_count, 3);
    assert_eq!(history.changes_requested, 0);
    assert_eq!(history.approvals, 1);
    assert!(
        repo.record_change_review("feature", first.id, "bob", Decision::Withdraw, "")
            .is_err()
    );

    let second = edit(b"different", first.id);
    assert_eq!(
        repo.record_change_review("feature", first.id, "alice", Decision::Approve, "")
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::WouldBlock
    );
    let third = edit(b"proposal", second.id);
    let original = repo
        .inspect_revision(&Revision::Commit(first.proposed))
        .unwrap();
    let repeated = repo
        .inspect_revision(&Revision::Commit(third.proposed))
        .unwrap();
    assert_eq!(original.commit.root, repeated.commit.root);
    assert_ne!(first.id, third.id);
    let current = cli(root, &["change", "reviews", "feature"], true);
    assert_eq!(current["reviews"]["current"], true);
    assert_eq!(current["reviews"]["approvals"], 0);
    let historical = cli(
        root,
        &[
            "change",
            "reviews",
            "feature",
            "--revision",
            &first.id.to_string(),
        ],
        true,
    );
    assert_eq!(historical["reviews"]["current"], false);
    assert_eq!(historical["reviews"]["approvals"], 1);
    let other = repo
        .create_change("other", "separate", &Revision::Commit(head))
        .unwrap();
    assert_ne!(other.id, c.id);
    assert!(repo.change_reviews("other", Some(first.id)).is_err());
    assert_eq!(repo.read_branch(&main).unwrap(), Some(head));
    assert!(repo.staged_entries().unwrap().is_empty());
}

#[test]
fn a_single_change_revision_can_restructure_a_path_without_moving_its_branch_or_index() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    let repo = Repository::initialize(root).unwrap();
    let branch = "main".parse().unwrap();
    fs::write(root.join("slot"), b"before").unwrap();
    repo.stage_files(vec!["slot".parse().unwrap()]).unwrap();
    let base = repo
        .commit_staged(
            &branch,
            Identity {
                name: b"Fixture".to_vec(),
                email: b"fixture@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            b"base".to_vec(),
        )
        .unwrap();
    let created = cli(
        root,
        &[
            "change",
            "create",
            "reshape",
            "--description",
            "Move content under slot",
        ],
        true,
    );
    let predecessor = created["change"]["current"]["id"].as_str().unwrap();
    fs::remove_file(root.join("slot")).unwrap();
    fs::create_dir(root.join("slot")).unwrap();
    fs::write(root.join("slot/file"), b"after").unwrap();
    fs::write(root.join("unrelated"), b"keep staged only").unwrap();
    repo.stage_files(vec!["unrelated".parse().unwrap()])
        .unwrap();
    let before = repo.staged_entries().unwrap();
    let result = cli(
        root,
        &[
            "change",
            "revise",
            "reshape",
            "--expect",
            predecessor,
            "--path",
            "slot/file",
            "--remove",
            "slot",
            "-m",
            "Restructure exact path",
            "--author-name",
            "Fixture",
            "--author-email",
            "fixture@example.test",
        ],
        true,
    );
    let revision = &result["revision"];
    assert_eq!(revision["previous"], predecessor);
    assert_eq!(revision["base"], base.to_string());
    assert_eq!(repo.read_branch(&branch).unwrap(), Some(base));
    assert_eq!(repo.staged_entries().unwrap(), before);
    let proposed = revision["proposed"].as_str().unwrap().parse().unwrap();
    let plain = root.join("frozen");
    repo.materialize(&ravel::selector::Revision::Commit(proposed), &plain)
        .unwrap();
    assert_eq!(fs::read(plain.join("slot/file")).unwrap(), b"after");
    assert!(!plain.join("unrelated").exists());
    repo.verify(true).unwrap();
}
