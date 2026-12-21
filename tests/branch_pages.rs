use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn run(root: &Path, args: &[&str], json: bool) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ravel"));
    cmd.arg("--at").arg(root);
    if json {
        cmd.arg("--json");
    }
    cmd.args(args).output().unwrap()
}
fn report(root: &Path, args: &[&str]) -> Value {
    let out = run(root, args, true);
    assert!(out.status.success(), "{out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn branch_pages_seek_by_name_and_distinguish_absent_rows_from_unborn_heads() {
    let dst = tempfile::tempdir().unwrap();
    let root = dst.path();
    report(root, &["init"]);
    assert_eq!(
        report(root, &["branch", "--limit", "1"]),
        json!({"schema":1, "branches":[], "current":"main","current_tip":null, "next_after":null})
    );
    fs::write(root.join("file"), b"exact common root").unwrap();
    report(root, &["add", "file"]);
    let tip = report(
        root,
        &[
            "commit",
            "-m",
            "exact common root",
            "--author-name",
            "Fixture",
            "--author-email",
            "fixture@example.test",
        ],
    )["commit"]
        .as_str()
        .unwrap()
        .to_owned();
    for branch in ["a", "b", "c"] {
        report(root, &["branch", branch]);
    }
    let rows = report(root, &["branch"]);
    assert!(rows.get("next_after").is_none() && rows.get("current_tip").is_none());
    let page = report(root, &["branch", "--limit", "2"]);
    assert_eq!(page["current_tip"], tip);
    assert_eq!(page["next_after"], "b");
    assert_eq!(
        page["branches"],
        json!([{"name":"a","tip":tip},{"name":"b","tip":tip}])
    );
    let out = run(root, &["branch", "--limit", "2"], false);
    assert!(out.status.success());
    let body = String::from_utf8(out.stdout).unwrap();
    assert!(!body.contains("(unborn)") && body.contains("Next page: branch --limit 2 --after=b"));
    report(root, &["branch-rename", "b", "zz", "--expect", &tip]);
    let next = report(root, &["branch", "--limit", "2", "--after=b"]);
    assert_eq!(
        next["branches"],
        json!([{"name":"c","tip":tip},{"name":"main","tip":tip}])
    );
    assert_eq!(next["next_after"], "main");
    let last = report(root, &["branch", "--limit", "2", "--after=main"]);
    assert_eq!(last["branches"], json!([{"name":"zz","tip":tip}]));
    assert!(last["next_after"].is_null());
    for args in [
        vec!["branch", "--after=b"],
        vec!["branch", "--limit", "0"],
        vec!["branch", "--limit", "1001"],
        vec!["branch", "unwanted", "--limit", "2"],
    ] {
        assert!(!run(root, &args, true).status.success(), "{args:?}");
    }
    assert_eq!(
        report(root, &["branch"])["branches"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
}
