use ravel::{
    changes::RevisionCapture, format::Identity, repository::Repository, selector::Revision,
};
use std::{fs, path::Path, process::Command};

fn person() -> Identity {
    Identity {
        name: b"Split fixture".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 11,
        offset_minutes: 0,
    }
}

fn call(root: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_ravel"))
        .args(["--json", "--at"])
        .arg(root)
        .args(args)
        .output()
        .unwrap()
}
fn json(output: std::process::Output) -> serde_json::Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn exact_change_split_retains_the_source_and_publishes_two_independent_partitions() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let repo = Repository::initialize(root).unwrap();
    let main = "main".parse().unwrap();
    fs::write(root.join("docs"), "old docs\n").unwrap();
    fs::write(root.join("obsolete"), "old file\n").unwrap();
    fs::write(root.join("stable"), "stable file\n").unwrap();
    repo.stage_files(vec![
        "docs".parse().unwrap(),
        "obsolete".parse().unwrap(),
        "stable".parse().unwrap(),
    ])
    .unwrap();
    let base = repo
        .commit_staged(&main, person(), b"base".to_vec())
        .unwrap();
    let original = repo
        .create_change("mixed", "docs and behavior", &Revision::Current)
        .unwrap();
    fs::write(root.join("docs"), "frozen docs\n").unwrap();
    fs::write(root.join("code"), "frozen behavior\n").unwrap();
    let frozen = repo
        .revise_change(
            "mixed",
            RevisionCapture {
                include: vec!["docs".parse().unwrap(), "code".parse().unwrap()],
                remove: vec!["obsolete".parse().unwrap()],
                author: person(),
                message: "mixed exact changes".into(),
                expected: original.current.id,
            },
        )
        .unwrap();
    fs::write(root.join("docs"), "later revision\n").unwrap();
    let newer = repo
        .revise_change(
            "mixed",
            RevisionCapture {
                include: vec!["docs".parse().unwrap()],
                remove: vec![],
                author: person(),
                message: "later changed bytes".into(),
                expected: frozen.id,
            },
        )
        .unwrap();
    fs::write(root.join("pending"), "user staged separately\n").unwrap();
    repo.stage_files(vec!["pending".parse().unwrap()]).unwrap();
    let index_before = repo.staged_entries().unwrap();
    let froze = frozen.id.to_string();
    let command = |left, right| {
        call(
            root,
            &[
                "change",
                "split",
                "mixed",
                "--revision",
                &froze,
                "--first",
                left,
                "--remainder",
                right,
                "--path",
                "docs",
                "--path",
                "obsolete",
                "--author-name",
                "Split fixture",
                "--author-email",
                "fixture@example.test",
            ],
        )
    };
    repo.create_change("already", "occupied", &Revision::Current)
        .unwrap();
    assert!(!command("rolled-back", "already").status.success());
    assert!(repo.change("rolled-back").is_err());
    let result = json(command("documentation", "behavior"));
    let split = &result["split"];
    assert_eq!(split["source"], original.id.to_string());
    assert_eq!(split["source_revision"], froze);
    assert_eq!(split["first_paths"], 2);
    assert_eq!(split["remainder_paths"], 1);
    assert_eq!(split["first"]["current"]["base"], base.to_string());
    assert_eq!(split["remainder"]["current"]["base"], base.to_string());
    assert_eq!(repo.change("mixed").unwrap().current.id, newer.id);
    assert_eq!(repo.staged_entries().unwrap(), index_before);
    assert_eq!(repo.read_branch(&main).unwrap(), Some(base));
    assert_eq!(fs::read(root.join("docs")).unwrap(), b"later revision\n");
    assert_eq!(fs::read(root.join("obsolete")).unwrap(), b"old file\n");
    let reopened = Repository::open(root).unwrap();
    let left = reopened.change("documentation").unwrap();
    let right = reopened.change("behavior").unwrap();
    let get_paths = |tip| {
        reopened
            .diff_commit(Some(base), tip, false)
            .unwrap()
            .into_iter()
            .map(|r| r.path)
            .collect::<Vec<_>>()
    };
    assert_eq!(get_paths(left.current.proposed), ["docs", "obsolete"]);
    assert_eq!(get_paths(right.current.proposed), ["code"]);
    let review = reopened
        .diff_commit(Some(base), left.current.proposed, true)
        .unwrap();
    assert_eq!(
        review[0].text.as_ref().unwrap().edits[1].text,
        "frozen docs\n"
    );

    let link = json(call(root, &["change", "source", "documentation"]));
    assert_eq!(link["source"]["change"], original.id.to_string());
    assert_eq!(link["source"]["revision"], froze);
    assert_eq!(
        link["source"]["created_revision"],
        left.current.id.to_string()
    );
    assert_eq!(link["source"]["partition"], "first");
    assert_eq!(
        json(call(root, &["change", "source", "behavior"]))["source"]["partition"],
        "remainder"
    );
    assert!(json(call(root, &["change", "source", "mixed"]))["source"].is_null());
    let joined = json(call(
        root,
        &[
            "change",
            "combine",
            &left.current.id.to_string(),
            &right.current.id.to_string(),
            "--into",
            "rejoined",
            "--author-name",
            "Split fixture",
            "--author-email",
            "fixture@example.test",
        ],
    ));
    assert_eq!(joined["combined"]["paths"], 3);
    let joined_change = reopened.change("rejoined").unwrap();
    assert_eq!(joined_change.current.base, base);
    let expected = reopened
        .inspect_revision(&Revision::Commit(frozen.proposed))
        .unwrap();
    let actual = reopened
        .inspect_revision(&Revision::Commit(joined_change.current.proposed))
        .unwrap();
    assert_eq!(actual.commit.root, expected.commit.root);
    let proof = json(call(root, &["change", "source", "rejoined"]));
    assert_eq!(proof["source"]["partition"], "combined");
    assert_eq!(proof["source"]["revision"], left.current.id.to_string());
    assert_eq!(
        proof["source"]["other"]["revision"],
        right.current.id.to_string()
    );
    assert_eq!(reopened.staged_entries().unwrap(), index_before);
    assert_eq!(reopened.read_branch(&main).unwrap(), Some(base));

    let overlap = reopened
        .create_change("overlap", "same path", &Revision::Current)
        .unwrap();
    fs::write(root.join("docs"), b"other overlapping docs\n").unwrap();
    let overlap = reopened
        .revise_change(
            "overlap",
            RevisionCapture {
                include: vec!["docs".parse().unwrap()],
                remove: vec![],
                author: person(),
                message: "overlapping body".into(),
                expected: overlap.current.id,
            },
        )
        .unwrap();
    let conflict = call(
        root,
        &[
            "change",
            "combine",
            &left.current.id.to_string(),
            &overlap.id.to_string(),
            "--into",
            "would-overlap",
            "--author-name",
            "Test",
            "--author-email",
            "test@example.test",
        ],
    );
    assert!(!conflict.status.success());
    assert!(String::from_utf8_lossy(&conflict.stderr).contains("both Changes edit docs"));
    assert!(reopened.change("would-overlap").is_err());
    reopened.verify(true).unwrap();
}

#[test]
fn file_to_directory_changes_cannot_be_separated_across_partitions() {
    use ravel::changes::ChangeSplit;
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let repo = Repository::initialize(root).unwrap();
    fs::write(root.join("slot"), "regular file\n").unwrap();
    fs::write(root.join("rest"), "previous bytes\n").unwrap();
    repo.stage_files(vec!["slot".parse().unwrap(), "rest".parse().unwrap()])
        .unwrap();
    let base = repo
        .commit_staged(&"main".parse().unwrap(), person(), b"base".to_vec())
        .unwrap();
    let start = repo
        .create_change("shape", "two compatible captures", &Revision::Current)
        .unwrap();
    let removed = repo
        .revise_change(
            "shape",
            RevisionCapture {
                include: vec![],
                remove: vec!["slot".parse().unwrap()],
                author: person(),
                message: "remove old leaf".into(),
                expected: start.current.id,
            },
        )
        .unwrap();
    fs::remove_file(root.join("slot")).unwrap();
    fs::create_dir(root.join("slot")).unwrap();
    fs::write(root.join("slot/leaf"), "now a directory\n").unwrap();
    fs::write(root.join("rest"), "part two\n").unwrap();
    let frozen = repo
        .revise_change(
            "shape",
            RevisionCapture {
                include: vec!["slot/leaf".parse().unwrap(), "rest".parse().unwrap()],
                remove: vec![],
                author: person(),
                message: "add nested file and other edit".into(),
                expected: removed.id,
            },
        )
        .unwrap();
    let split = |selected: &[&str]| {
        repo.split_change(
            "shape",
            ChangeSplit {
                revision: frozen.id,
                selected: selected.iter().map(|path| path.parse().unwrap()).collect(),
                first: "shape-part".into(),
                remainder: "other-part".into(),
                committer: person(),
            },
        )
    };
    assert!(split(&["slot"]).is_err());
    assert!(repo.change("shape-part").is_err());
    assert!(repo.change("other-part").is_err());
    let partition = split(&["slot", "slot/leaf"]).unwrap();
    assert_eq!(partition.first_paths, 2);
    assert_eq!(partition.remainder_paths, 1);
    let changes = repo
        .diff_commit(Some(base), partition.first.current.proposed, false)
        .unwrap();
    assert_eq!(
        changes.iter().map(|r| r.path.as_str()).collect::<Vec<_>>(),
        ["slot", "slot/leaf"]
    );
}
