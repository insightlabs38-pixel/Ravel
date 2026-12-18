#![cfg(unix)]
use serde_json::Value;
use std::{fs, path::Path, process::Command};

fn cli(root: &Path, args: &[&str]) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--json")
        .arg("--at")
        .arg(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn clean_standalone_workflow_with_exchange_and_exact_snapshot() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("native");
    fs::create_dir(&root).unwrap();
    cli(&root, &["init"]);
    let put = |path, data: &[u8]| fs::write(root.join(path), data).unwrap();
    let commit = |message| {
        cli(
            &root,
            &[
                "commit",
                "--author-name",
                "A",
                "--author-email",
                "a@example.test",
                "-m",
                message,
            ],
        )
    };
    fs::create_dir(root.join("nested")).unwrap();
    put("nested/file", b"one\ntwo\nthree\n");
    cli(&root, &["add", "nested/file"]);
    commit("initial");
    cli(&root, &["branch", "topic"]);
    put("nested/file", b"ONE\ntwo\nthree\n");
    assert_eq!(
        cli(&root, &["diff", "--stat"])["paths"][0]["text"]["inserted"],
        1
    );
    cli(&root, &["add", "nested/file"]);
    let left = commit("left");
    cli(&root, &["switch", "topic"]);
    put("nested/file", b"one\ntwo\nTHREE\n");
    cli(&root, &["add", "nested/file"]);
    let right = commit("right");
    cli(&root, &["switch", "main"]);
    let result = cli(
        &root,
        &[
            "merge",
            "topic",
            "--author-name",
            "A",
            "--author-email",
            "a@example.test",
            "-m",
            "both",
        ],
    );
    let show = cli(&root, &["show", "--stat"]);
    assert_eq!(show["id"], result["commit"]);
    assert_eq!(
        show["parents"],
        serde_json::json!([left["commit"], right["commit"]])
    );
    assert_eq!(
        cli(&root, &["log", "--all-parents"])["commits"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    assert_eq!(
        cli(
            &root,
            &["op", "show", result["operation"].as_str().unwrap()]
        )["operation"]["kind"],
        "merge"
    );
    assert_eq!(
        cli(&root, &["verify", "--deep"])["verification"]["objects"]["commits"],
        4
    );

    let bare = temp.path().join("bare.git");
    cli(&root, &["git", "export", "--into", bare.to_str().unwrap()]);
    let imported = temp.path().join("imported");
    cli(
        &root,
        &[
            "git",
            "import",
            bare.to_str().unwrap(),
            "--into",
            imported.to_str().unwrap(),
        ],
    );
    assert_eq!(cli(&imported, &["show"])["id"], show["id"]);
    assert_eq!(
        cli(&imported, &["verify", "--deep"])["verification"]["objects"]["commits"],
        4
    );

    let snapshot = temp.path().join("snapshot");
    put("nested/file", b"uncommitted state");
    let result = cli(
        &imported,
        &["materialize", "--into", snapshot.to_str().unwrap()],
    );
    assert_eq!(result["materialized"]["commit"], show["id"]);
    assert_eq!(result["materialized"]["files"], 1);
    assert_eq!(result["materialized"]["directories"], 1);
    assert_eq!(
        fs::read(snapshot.join("nested/file")).unwrap(),
        b"ONE\ntwo\nTHREE\n"
    );
    assert_eq!(
        fs::read(root.join("nested/file")).unwrap(),
        b"uncommitted state"
    );
    assert!(!snapshot.join(".ravel").exists());
}
