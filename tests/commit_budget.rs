use std::{fs, path::Path, process::Command};
fn run(root: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_ravel"))
        .current_dir(root)
        .args(args)
        .output()
        .unwrap()
}
fn json(root: &Path, args: &[&str]) -> serde_json::Value {
    let output = run(root, args);
    assert!(output.status.success(), "{args:?}: {output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}
#[test]
fn explicit_budget_leaves_refs_and_staged_entries_intact_when_the_proof_cannot_finish() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    assert!(run(root, &["init"]).status.success());
    let commit = |message: &str, limit: &str| {
        run(
            root,
            &[
                "--json",
                "commit",
                "--author-name",
                "A",
                "--author-email",
                "a@example.test",
                "-m",
                message,
                "--object-budget",
                limit,
            ],
        )
    };
    fs::write(root.join("note"), b"first").unwrap();
    assert!(run(root, &["add", "note"]).status.success());
    assert!(commit("first", "3").status.success());
    let first = json(root, &["--json", "show", "@"])["id"].clone();
    fs::write(root.join("note"), b"second").unwrap();
    assert!(run(root, &["add", "note"]).status.success());
    let staged = json(root, &["--json", "status"]);
    for (limit, diagnostic) in [
        ("0", "object budget must be positive"),
        ("5", "work budget"),
    ] {
        let denied = commit("second", limit);
        assert!(!denied.status.success(), "{denied:?}");
        assert!(
            String::from_utf8_lossy(&denied.stderr).contains(diagnostic),
            "{denied:?}"
        );
        assert_eq!(json(root, &["--json", "show", "@"])["id"], first);
        assert_eq!(json(root, &["--json", "status"]), staged);
    }
    let admitted = commit("second", "6");
    assert!(admitted.status.success(), "{admitted:?}");
    assert_ne!(json(root, &["--json", "show", "@"])["id"], first);
    assert!(
        run(root, &["verify", "--deep", "--object-budget", "6"])
            .status
            .success()
    );
}

#[test]
fn branch_and_tag_admit_the_same_deep_graph_without_publishing_on_budget_failure() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("note"), b"first").unwrap();
    assert!(run(root, &["add", "note"]).status.success());
    assert!(
        run(
            root,
            &[
                "commit",
                "--author-name",
                "A",
                "--author-email",
                "a@example.test",
                "-m",
                "first"
            ]
        )
        .status
        .success()
    );
    let tip = json(root, &["--json", "show", "@"])["id"].clone();
    let original_branches = json(root, &["--json", "branch"]);
    let original_tags = json(root, &["--json", "tag"]);
    for command in ["branch", "tag"] {
        let denied = run(root, &[command, "keeper", "--object-budget", "2"]);
        assert!(!denied.status.success(), "{denied:?}");
    }
    assert_eq!(json(root, &["--json", "branch"]), original_branches);
    assert_eq!(json(root, &["--json", "tag"]), original_tags);
    assert_eq!(
        json(
            root,
            &["--json", "branch", "keeper", "--object-budget", "3"]
        )["tip"],
        tip
    );
    let new_tags = json(root, &["--json", "tag", "keeper", "--object-budget", "3"]);
    assert_eq!(new_tags["tags"][0]["target"], tip);
}
