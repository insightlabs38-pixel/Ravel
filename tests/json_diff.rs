use ravel::{format::Identity, repository::Repository, selector::Revision};
use std::{fs, process::Command};

#[test]
fn exact_json_diff_ignores_spelling_order_but_preserves_value_and_pointer_semantics() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let repo = Repository::initialize(root).unwrap();
    let branch = "main".parse().unwrap();
    let who = Identity {
        name: b"A".to_vec(),
        email: b"a@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let save = |data: &str| {
        fs::write(root.join("data.json"), data).unwrap();
        repo.stage_files(vec!["data.json".parse().unwrap()])
            .unwrap();
        repo.commit_staged(&branch, who.clone(), data.as_bytes().to_vec())
            .unwrap()
    };
    let before = save(r#"{"a/b": {"~": 1},"list":[1,2],"gone":true}"#);
    let reordered = save(r#"{"gone": true,"list":[1,2], "a/b":{"~":1}}"#);
    let after = save(r#"{"a/b":{"~":2},"list":[2,1],"added":null}"#);
    let bad = save(r#"{"a":1,"a":2}"#);
    let fraction = save(r#"{"n":9007199254740992.01}"#);
    let path = "data.json".parse().unwrap();
    fs::write(root.join("data.json"), b"dirty").unwrap();
    assert!(
        repo.diff_json(
            &Revision::Commit(before),
            &Revision::Commit(reordered),
            &path
        )
        .unwrap()
        .changes
        .is_empty()
    );
    assert!(
        !repo
            .diff(
                ravel::diff::Comparison::Revisions(
                    &Revision::Commit(before),
                    &Revision::Commit(reordered)
                ),
                true,
            )
            .unwrap()
            .is_empty(),
        "ordinary text diff still reports the byte change"
    );
    assert!(
        repo.diff_json(
            &Revision::Commit(before),
            &Revision::Commit(after),
            &"missing.json".parse().unwrap()
        )
        .is_err()
    );
    let out = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--json")
        .arg("--at")
        .arg(root)
        .args([
            "diff-json",
            "data.json",
            "--from",
            &before.to_string(),
            "--to",
            &after.to_string(),
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let decoded: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let rows = decoded["diff"]["changes"].as_array().unwrap();
    let edits: Vec<_> = rows
        .iter()
        .map(|row| {
            (
                row["pointer"].as_str().unwrap(),
                row["operation"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        edits,
        [
            ("/a~1b/~0", "replace"),
            ("/added", "add"),
            ("/gone", "remove"),
            ("/list", "replace")
        ]
    );
    assert!(rows[1]["after"].is_null());
    assert_eq!(rows[3]["before"], serde_json::json!([1, 2]));
    assert_eq!(rows[3]["after"], serde_json::json!([2, 1]));
    for (id, expected) in [(bad, "duplicate JSON"), (fraction, "use text diff")] {
        assert!(
            repo.diff_json(&Revision::Commit(before), &Revision::Commit(id), &path)
                .unwrap_err()
                .to_string()
                .contains(expected)
        );
    }
    assert_eq!(fs::read(root.join("data.json")).unwrap(), b"dirty");
    assert_eq!(repo.read_branch(&branch).unwrap(), Some(fraction));
}

#[test]
fn three_way_json_plan_resolves_disjoint_fields_without_hiding_overlap_or_writing() {
    use ravel::format::{Commit, MetadataObject, Mode, TreeEntry};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let repo = Repository::initialize(root).unwrap();
    let who = Identity {
        name: b"A".to_vec(),
        email: b"a@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let make = |data: &[u8], parent| {
        let blob = repo.pool().put_blob(data, data.len() as u64).unwrap();
        let tree = repo
            .pool()
            .put_metadata(&MetadataObject::Tree(vec![TreeEntry {
                name: b"data.json".to_vec(),
                mode: Mode::File,
                child: blob,
            }]))
            .unwrap();
        repo.pool()
            .put_metadata(&MetadataObject::Commit(Commit {
                root: tree,
                parents: Option::into_iter(parent).collect(),
                author: who.clone(),
                committer: who.clone(),
                message: data.to_vec(),
            }))
            .unwrap()
    };
    let base = make(br#"{"left":0,"right":0,"keep":null,"list":[0]}"#, None);
    let ours = make(br#"{"left":1,"right":0,"list":[1]}"#, Some(base));
    let independent = make(
        br#"{"left":0,"right":2,"keep":null,"list":[0]}"#,
        Some(base),
    );
    let overlap = make(br#"{"left":2,"right":0,"keep":1,"list":[2]}"#, Some(base));
    let main = "main".parse().unwrap();
    repo.compare_and_set_branch(&main, None, ours).unwrap();
    fs::write(root.join("data.json"), b"working only").unwrap();
    let count = repo.operations(100).unwrap().len();
    let ordinary = repo.plan_merge(&Revision::Commit(independent)).unwrap();
    assert_eq!(ordinary.conflicts.len(), 1);
    let plan = |id| {
        let result = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--json")
            .arg("--at")
            .arg(root)
            .args([
                "merge-json-plan",
                "data.json",
                "--base",
                &base.to_string(),
                "--ours",
                &ours.to_string(),
                "--theirs",
                &ravel::object::ObjectId::to_string(&id),
            ])
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        serde_json::from_slice::<serde_json::Value>(&result.stdout).unwrap()
    };
    let clean = plan(independent);
    assert_eq!(clean["applied"], false);
    assert_eq!(
        clean["plan"]["merged"],
        serde_json::json!({"left":1,"right":2,"list":[1]})
    );
    assert_eq!(clean["plan"]["conflicts"], serde_json::json!([]));
    let protected = plan(overlap);
    assert!(protected["plan"]["merged"].is_null());
    let conflicts = protected["plan"]["conflicts"].as_array().unwrap();
    assert_eq!(conflicts.len(), 3);
    assert_eq!(conflicts[0]["pointer"], "/keep");
    assert_eq!(conflicts[0]["reason"], "delete_modify");
    assert_eq!(conflicts[0]["base"]["present"], true);
    assert!(conflicts[0]["base"]["value"].is_null());
    assert_eq!(conflicts[0]["ours"]["present"], false);
    assert_eq!(conflicts[1]["reason"], "overlapping_value");
    assert_eq!(conflicts[2]["reason"], "array_changed");
    assert_eq!(repo.operations(100).unwrap().len(), count);
    assert_eq!(repo.read_branch(&main).unwrap(), Some(ours));
    assert_eq!(fs::read(root.join("data.json")).unwrap(), b"working only");
    #[cfg(unix)]
    {
        let cli = |args: &[&str]| {
            Command::new(env!("CARGO_BIN_EXE_ravel"))
                .arg("--json")
                .arg("--at")
                .arg(root)
                .arg("merge")
                .args(args)
                .output()
                .unwrap()
        };
        let start = cli(&[&overlap.to_string()]);
        assert!(!start.status.success());
        assert!(repo.pending_merge().unwrap().is_some());
        let refused = cli(&["--resolve-json", "data.json"]);
        assert!(!refused.status.success());
        assert!(String::from_utf8_lossy(&refused.stderr).contains("no resolution was recorded"));
        assert!(
            repo.pending_merge().unwrap().unwrap().conflicts[0]
                .custom
                .is_none()
        );
        assert!(cli(&["--abort"]).status.success());

        assert!(!cli(&[&independent.to_string()]).status.success());
        let resolved = cli(&["--resolve-json", "data.json"]);
        assert!(resolved.status.success(), "{resolved:?}");
        assert!(
            repo.pending_merge().unwrap().unwrap().conflicts[0]
                .custom
                .is_some()
        );
        assert_eq!(fs::read(root.join("data.json")).unwrap(), b"working only");
        let finish = [
            "--continue",
            "--message",
            "Finalize explicitly selected JSON",
            "--author-name",
            "A",
            "--author-email",
            "a@example.test",
        ];
        assert!(!cli(&finish).status.success());
        fs::write(
            root.join("data.json"),
            br#"{"left":1,"right":0,"list":[1]}"#,
        )
        .unwrap();
        let finished = cli(&finish);
        assert!(finished.status.success(), "{finished:?}");
        let merged: serde_json::Value =
            serde_json::from_slice(&fs::read(root.join("data.json")).unwrap()).unwrap();
        assert_eq!(merged, serde_json::json!({"left":1,"right":2,"list":[1]}));
        assert!(repo.pending_merge().unwrap().is_none());
    }
}

#[cfg(any(unix, windows))]
#[test]
fn selected_json_conflicts_are_resolved_together_or_not_at_all() {
    use ravel::{
        format::{Commit, MetadataObject, Mode, TreeEntry},
        object::blob_id,
        selector::Revision,
    };
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let repo = Repository::initialize(root).unwrap();
    let who = Identity {
        name: b"JSON batch".to_vec(),
        email: b"batch@example.test".to_vec(),
        seconds: 19,
        offset_minutes: 0,
    };
    let make = |texts: [&[u8]; 3], parent| {
        let mut entries = Vec::new();
        for (name, bytes) in ["a.json", "b.json", "blocked.json"].into_iter().zip(texts) {
            let child = repo.pool().put_blob(bytes, bytes.len() as u64).unwrap();
            entries.push(TreeEntry {
                name: name.as_bytes().to_vec(),
                mode: Mode::File,
                child,
            });
        }
        let tree = repo
            .pool()
            .put_metadata(&MetadataObject::Tree(entries))
            .unwrap();
        repo.pool()
            .put_metadata(&MetadataObject::Commit(Commit {
                root: tree,
                parents: Option::into_iter(parent).collect(),
                author: who.clone(),
                committer: who.clone(),
                message: b"exact JSON fixture".to_vec(),
            }))
            .unwrap()
    };
    let old = br#"{"left":0,"right":0}"#;
    let edited = br#"{"left":1,"right":0}"#;
    let base = make([old; 3], None);
    let new = make([edited; 3], Some(base));
    let side = make(
        [
            br#"{"left":0,"right":2}"#,
            br#"{"left":0,"right":3}"#,
            br#"{"left":9,"right":0}"#,
        ],
        Some(base),
    );
    let main = "main".parse().unwrap();
    repo.compare_and_set_branch(&main, None, new).unwrap();
    for file in ["a.json", "b.json", "blocked.json"] {
        fs::write(root.join(file), edited).unwrap();
    }
    let cli = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(root)
            .args(["--json", "merge"])
            .args(args)
            .output()
            .unwrap()
    };
    let target = side.to_string();
    assert!(!cli(&[&target]).status.success());
    let pending = repo.pending_merge().unwrap().unwrap();
    assert_eq!(pending.conflicts.len(), 3);
    let expected = b"{\n  \"left\": 1,\n  \"right\": 2\n}\n";
    assert!(repo.pool().verify_blob(blob_id(expected)).is_err());
    for group in [
        ["--resolve-json", "a.json", "--resolve-json", "blocked.json"],
        ["--resolve-json", "a.json", "--resolve-json", "a.json"],
        ["--resolve-json", "a.json", "--resolve-json", "missing.json"],
    ] {
        let outcome = cli(&group);
        assert!(!outcome.status.success(), "{group:?}: {outcome:?}");
        let current = repo.pending_merge().unwrap().unwrap();
        assert_eq!(current.operation, pending.operation);
        assert!(
            current
                .conflicts
                .iter()
                .all(|row| row.choice.is_none() && row.custom.is_none())
        );
        assert!(repo.pool().verify_blob(blob_id(expected)).is_err());
    }
    let result = cli(&["--resolve-json", "b.json", "--resolve-json", "a.json"]);
    assert!(result.status.success(), "{result:?}");
    let reopened = Repository::open(root).unwrap();
    let current = reopened.pending_merge().unwrap().unwrap();
    assert_eq!(current.operation, pending.operation);
    assert_eq!(current.conflicts[0].custom.unwrap().1, blob_id(expected));
    assert!(current.conflicts[1].custom.is_some());
    assert!(current.conflicts[2].custom.is_none());
    assert_eq!(fs::read(root.join("a.json")).unwrap(), edited);
    assert_eq!(fs::read(root.join("b.json")).unwrap(), edited);
    assert_eq!(reopened.read_branch(&main).unwrap(), Some(new));
    assert!(cli(&["--ours", "blocked.json"]).status.success());
    let done = cli(&[
        "--continue",
        "-m",
        "Batch resolve",
        "--author-name",
        "Fixture",
        "--author-email",
        "fixture@example.test",
    ]);
    assert!(done.status.success(), "{done:?}");
    let tip = reopened.read_branch(&main).unwrap().unwrap();
    assert_eq!(
        reopened
            .inspect_revision(&Revision::Commit(tip))
            .unwrap()
            .commit
            .parents,
        [new, side]
    );
    assert_eq!(fs::read(root.join("a.json")).unwrap(), expected);
    assert_eq!(
        fs::read(root.join("b.json")).unwrap(),
        b"{\n  \"left\": 1,\n  \"right\": 3\n}\n"
    );
    assert_eq!(fs::read(root.join("blocked.json")).unwrap(), edited);
    reopened.verify(true).unwrap();
}
