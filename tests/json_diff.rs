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
