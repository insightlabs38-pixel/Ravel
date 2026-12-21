#![cfg(any(target_os = "linux", target_os = "macos", windows))]

use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn command(at: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(at)
        .arg("--json")
        .args(args)
        .env("RAVEL_AUTHOR_NAME", "Workspace fixture")
        .env("RAVEL_AUTHOR_EMAIL", "workspace@example.test")
        .output()
        .unwrap()
}

fn value(at: &Path, args: &[&str]) -> Value {
    let out = command(at, args);
    assert!(out.status.success(), "{args:?}: {out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

fn text<'a>(v: &'a Value, field: &str) -> &'a str {
    v[field].as_str().unwrap()
}

fn commit(root: &Path, body: &str) -> String {
    fs::write(root.join("message.txt"), body).unwrap();
    value(root, &["add", "message.txt"]);
    text(
        &value(root, &["commit", "-m", "exact fixture edit"]),
        "commit",
    )
    .to_owned()
}

#[test]
fn carries_committed_workspace_heads_onto_independent_published_changes() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let project = home.join("project");
    let app = home.join("app");
    let lib = home.join("lib");
    for p in [&project, &app, &lib] {
        fs::create_dir(p).unwrap();
    }
    value(&app, &["init"]);
    value(&lib, &["init"]);
    let base_app = commit(&app, "base app");
    commit(&lib, "base lib");
    value(&project, &["project", "init", "workspace-test"]);
    let add_component = |name: &str, p: &Path| {
        value(
            &project,
            &[
                "project",
                "component",
                "add",
                name,
                "--repo",
                p.to_str().unwrap(),
                "--mount",
                name,
            ],
        );
    };
    add_component("app", &app);
    add_component("lib", &lib);
    let base = value(&project, &["project", "snapshot", "create"]);
    let base = text(&base["snapshot"], "id");
    let edits = home.join("workspace");
    value(
        &project,
        &[
            "project",
            "workspace",
            "provision",
            "owned",
            "--from",
            base,
            "--into",
            edits.to_str().unwrap(),
            "--component",
            "app",
        ],
    );
    let local_app = commit(&edits.join("app"), "committed app from separate workspace");
    fs::write(edits.join("app/message.txt"), "uncaptured working copy").unwrap();
    let next_lib = commit(&lib, "new library");
    let newer = value(
        &project,
        &[
            "project", "snapshot", "create", "--expect", base, "--pin", "lib=@",
        ],
    );
    let newer = text(&newer["snapshot"], "id");

    let ordinary = command(
        &project,
        &[
            "project",
            "workspace",
            "propose",
            "owned",
            "--expect",
            newer,
        ],
    );
    assert!(!ordinary.status.success());
    let reconciled = value(
        &project,
        &[
            "project",
            "workspace",
            "propose",
            "owned",
            "--expect",
            newer,
            "--reconcile-from",
            base,
        ],
    );
    let operation = text(&reconciled["intent"], "operation");
    assert_eq!(text(&reconciled["intent"], "workspace_base"), base);
    let pending = value(&project, &["project", "snapshot", "pending", operation]);
    assert_eq!(text(&pending["intent"], "workspace_base"), base);
    let visible = value(&project, &["project", "snapshot", "show", "main"]);
    assert_eq!(text(&visible["snapshot"], "id"), newer);
    let (first, second) = (
        text(&value(&app, &["show", "@"]), "id").to_owned(),
        text(&value(&lib, &["show", "@"]), "id").to_owned(),
    );
    assert_eq!(first, base_app);
    assert_eq!(second, next_lib);

    let published = value(&project, &["project", "snapshot", "resume", operation]);
    let result = text(&published["snapshot"], "id");
    let composition = home.join("composition");
    value(
        &project,
        &["project", "workspace", "create", "check", "--from", result],
    );
    value(
        &project,
        &[
            "project",
            "workspace",
            "materialize",
            "check",
            "--into",
            composition.to_str().unwrap(),
        ],
    );
    assert_eq!(
        fs::read(composition.join("app/message.txt")).unwrap(),
        b"committed app from separate workspace"
    );
    assert_eq!(
        fs::read(composition.join("lib/message.txt")).unwrap(),
        b"new library"
    );
    assert_eq!(
        fs::read(edits.join("app/message.txt")).unwrap(),
        b"uncaptured working copy"
    );
    assert_eq!(
        text(&value(&edits.join("app"), &["show", "@"]), "id"),
        local_app
    );

    let second = home.join("overlap");
    value(
        &project,
        &[
            "project",
            "workspace",
            "provision",
            "other",
            "--from",
            result,
            "--into",
            second.to_str().unwrap(),
            "--component",
            "app",
        ],
    );
    commit(&second.join("app"), "same component edited locally");
    commit(&app, "same component edited by bound owner");
    let conflicting = value(
        &project,
        &[
            "project", "snapshot", "create", "--expect", result, "--pin", "app=@",
        ],
    );
    let conflict_tip = text(&conflicting["snapshot"], "id");
    let before = value(&project, &["project", "snapshot", "pending"]);
    let overlap = command(
        &project,
        &[
            "project",
            "workspace",
            "propose",
            "other",
            "--expect",
            conflict_tip,
            "--reconcile-from",
            result,
        ],
    );
    assert!(!overlap.status.success());
    assert!(String::from_utf8_lossy(&overlap.stderr).contains("changed the same component: app"));
    assert_eq!(before, value(&project, &["project", "snapshot", "pending"]));
    let visible = value(&project, &["project", "snapshot", "show", "main"]);
    assert_eq!(text(&visible["snapshot"], "id"), conflict_tip);
}
