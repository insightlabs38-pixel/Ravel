use serde_json::Value;
use std::{fs, path::Path, process::Command};

fn cli(root: &Path, args: &[&str], success: bool) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--json")
        .arg("--at")
        .arg(root)
        .args(args)
        .output()
        .unwrap();
    assert_eq!(
        output.status.success(),
        success,
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(if success {
        &output.stdout
    } else {
        &output.stderr
    })
    .unwrap()
}

#[test]
fn event_order_ref_filters_and_noop_provenance() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    cli(root, &["init"], true);
    fs::write(root.join("f"), b"content").unwrap();
    cli(root, &["add", "f"], true);
    let initial = cli(
        root,
        &[
            "commit",
            "--author-name",
            "A",
            "--author-email",
            "a@example.test",
            "-m",
            "first",
        ],
        true,
    );
    cli(root, &["branch", "topic"], true);
    cli(root, &["switch", "topic"], true);
    cli(root, &["switch", "topic"], true);
    cli(root, &["tag", "release"], true);
    let events = cli(root, &["op", "log"], true);
    let rows = events["operations"].as_array().unwrap();
    assert_eq!(rows.len(), 4);
    for (row, kind) in rows.iter().zip(["tag", "switch", "branch", "commit"]) {
        assert_eq!(row["kind"], kind);
        let event = cli(root, &["op", "show", row["id"].as_str().unwrap()], true);
        assert_eq!(event["operation"], *row);
    }
    assert_eq!(rows[3]["after"], initial["commit"]);
    let branch = cli(root, &["reflog", "topic"], true);
    let rows = branch["operations"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["kind"], "branch");
}

#[cfg(any(unix, windows))]
#[test]
fn cli_undo_redo_preserve_ancestry_and_refuse_changed_destinations() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    cli(root, &["init"], true);
    let commit = |message| {
        cli(
            root,
            &[
                "commit",
                "--author-name",
                "A",
                "--author-email",
                "a@example.test",
                "-m",
                message,
            ],
            true,
        )
    };
    fs::write(root.join("f"), b"first").unwrap();
    cli(root, &["add", "f"], true);
    let first = commit("first");
    fs::write(root.join("f"), b"second").unwrap();
    cli(root, &["add", "f"], true);
    let second = commit("second");
    let history = cli(root, &["op", "log"], true);
    let last = history["operations"][0]["id"].as_str().unwrap();
    let first_operation = history["operations"][1]["id"].as_str().unwrap();
    let undo = [
        "op",
        "undo",
        last,
        "--author-name",
        "A",
        "--author-email",
        "a@example.test",
    ];
    cli(
        root,
        &[
            "op",
            "undo",
            first_operation,
            "--author-name",
            "A",
            "--author-email",
            "a@example.test",
        ],
        false,
    );
    fs::write(root.join("f"), b"uncommitted").unwrap();
    cli(root, &undo, false);
    assert_eq!(fs::read(root.join("f")).unwrap(), b"uncommitted");
    assert_eq!(cli(root, &["show"], true)["id"], second["commit"]);
    fs::write(root.join("f"), b"second").unwrap();
    let reversed = cli(root, &undo, true);
    assert_eq!(fs::read(root.join("f")).unwrap(), b"first");
    let reversed_id = reversed["operation"].as_str().unwrap();
    let entry = cli(root, &["op", "show", reversed_id], true);
    assert_eq!(entry["operation"]["kind"], "undo");
    assert_eq!(entry["operation"]["related"], last);
    let show = cli(root, &["show"], true);
    assert_eq!(show["parents"][0], second["commit"]);
    let redo = cli(
        root,
        &[
            "op",
            "redo",
            reversed_id,
            "--author-name",
            "A",
            "--author-email",
            "a@example.test",
        ],
        true,
    );
    assert_eq!(fs::read(root.join("f")).unwrap(), b"second");
    let show = cli(root, &["show"], true);
    assert_eq!(show["parents"][0], reversed["commit"]);
    let event = cli(
        root,
        &["op", "show", redo["operation"].as_str().unwrap()],
        true,
    );
    assert_eq!(event["operation"]["kind"], "redo");
    assert_eq!(event["operation"]["related"], reversed_id);
    assert_eq!(
        cli(root, &["log"], true)["commits"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    assert_ne!(first["commit"], reversed["commit"]);
}
