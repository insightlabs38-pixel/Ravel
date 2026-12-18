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
