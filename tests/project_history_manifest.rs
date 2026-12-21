use ravel::{
    format::Identity,
    project::{ComponentSpec, Project},
    repository::Repository,
    selector::Revision,
};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs,
    path::Path,
    process::{Command, Output},
};

fn cli(at: &Path, argv: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(at)
        .arg("--json")
        .args(argv)
        .output()
        .unwrap()
}
fn read(out: Output) -> Value {
    assert!(out.status.success(), "{out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn wide_mounted_history_pages_keep_exact_anchors_and_omit_unselected_owners() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path();
    let location = root.join("project");
    fs::create_dir(&location).unwrap();
    let project = Project::initialize(&location, "literal-wide-history").unwrap();
    let main = "main".parse().unwrap();
    let identity = Identity {
        name: b"History Fixture".to_vec(),
        email: b"history@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let mut owners = Vec::new();
    let mut scope = String::new();
    for name in ["app", "lib", "quiet"] {
        let owner = root.join(name);
        fs::create_dir_all(owner.join("src")).unwrap();
        let repo = Repository::initialize(&owner).unwrap();
        let mount = format!("work/{name}");
        let mut index = Vec::new();
        for i in 0..if name == "quiet" { 1 } else { 1100 } {
            let path = format!("src/entry-{i:04}.txt");
            fs::write(owner.join(&path), format!("{name} pinned content")).unwrap();
            index.push(path.parse().unwrap());
            if name != "quiet" {
                scope.push_str(&mount);
                scope.push('/');
                scope.push_str(&path);
                scope.push_str("\r\n");
            }
        }
        repo.stage_files(index).unwrap();
        repo.commit_staged(
            &main,
            identity.clone(),
            format!("start {name}").into_bytes(),
        )
        .unwrap();
        project
            .add_component(
                &repo,
                ComponentSpec {
                    name: name.to_owned(),
                    mount,
                    role: "source".to_owned(),
                    requires: vec![],
                },
            )
            .unwrap();
        owners.push(repo);
    }
    let publish = |expected, overrides: BTreeMap<String, Revision>| {
        project
            .prepare_snapshot(&main, expected, &overrides)
            .and_then(|intent| project.resume_snapshot(intent.operation))
            .unwrap()
    };
    let first = publish(None, BTreeMap::new());
    let revise = |which: usize, name, path: &str| {
        let repo = &owners[which];
        fs::write(repo.info().root.join(path), b"explicit change").unwrap();
        repo.stage_files(vec![path.parse().unwrap()]).unwrap();
        let pin = repo
            .commit_staged(
                &main,
                identity.clone(),
                b"one selected or omitted edit".to_vec(),
            )
            .unwrap();
        BTreeMap::from([(name, Revision::Commit(pin))])
    };
    let quiet = publish(
        Some(first.id),
        revise(0, "app".to_owned(), "unselected.txt"),
    );
    let lib = publish(
        Some(quiet.id),
        revise(1, "lib".to_owned(), "src/entry-0777.txt"),
    );
    let app = publish(
        Some(lib.id),
        revise(0, "app".to_owned(), "src/entry-0999.txt"),
    );
    fs::rename(root.join("quiet"), root.join("quiet-offline")).unwrap();
    let file = root.join("review.txt");
    fs::write(&file, &scope).unwrap();
    let path = file.to_str().unwrap();
    let limit = scope.len().to_string();
    let low = (scope.len() - 1).to_string();
    let whole = [
        "project",
        "snapshot",
        "history-page",
        "--paths-from",
        path,
        "--limit",
        "1",
        "--scan",
        "1",
        "--paths-byte-budget",
    ];
    let mut too_small = whole.to_vec();
    too_small.push(&low);
    assert!(!cli(&location, &too_small).status.success());
    let mut cmd = whole.to_vec();
    cmd.push(&limit);
    let latest = read(cli(&location, &cmd))["history_page"].clone();
    assert_eq!(latest["anchor"], app.id.to_string());
    assert_eq!(latest["rows"][0]["snapshot"], app.id.to_string());
    assert_eq!(latest["path_scope"]["paths"], 2200);
    assert_eq!(latest["path_scope"]["payload_verified"], false);
    let identity = latest["path_scope"]["id"].as_str().unwrap();

    let old_anchor = latest["next_anchor"].as_str().unwrap();
    assert_eq!(old_anchor, lib.id.to_string());
    // Moving the visible ref does not move an already returned exact anchor.
    project
        .fork_snapshot(
            &"other".parse().unwrap(),
            &ravel::snapshots::SnapshotSelector::Id(first.id),
        )
        .unwrap();
    // Writes reverify all owner bindings. Restore the omitted owner only
    // for publication, then remove it for both sides of the read proof.
    fs::rename(root.join("quiet-offline"), root.join("quiet")).unwrap();
    publish(Some(app.id), BTreeMap::new());
    fs::rename(root.join("quiet"), root.join("quiet-offline")).unwrap();
    let paged = |anchor: &str| {
        let mut args = cmd.clone();
        args.insert(3, anchor);
        read(cli(&location, &args))["history_page"].clone()
    };
    let page = paged(old_anchor);
    assert_eq!(page["rows"][0]["snapshot"], lib.id.to_string());
    assert_eq!(page["path_scope"]["id"], identity);
    assert_eq!(page["next_anchor"], quiet.id.to_string());
    let skipped = paged(page["next_anchor"].as_str().unwrap());
    assert_eq!(skipped["examined"], 1);
    assert!(skipped["rows"].as_array().unwrap().is_empty());
    let initial = paged(skipped["next_anchor"].as_str().unwrap());
    assert_eq!(initial["rows"][0]["snapshot"], first.id.to_string());
    assert!(initial["next_anchor"].is_null());

    let reordered = root.join("reordered.txt");
    let mut lines: Vec<_> = scope.lines().collect();
    lines.reverse();
    fs::write(&reordered, lines.join("\n")).unwrap();
    let repeat = read(cli(
        &location,
        &[
            "project",
            "snapshot",
            "history-page",
            &app.id.to_string(),
            "--paths-from",
            reordered.to_str().unwrap(),
        ],
    ))["history_page"]
        .clone();
    assert_eq!(repeat["path_scope"]["id"], identity);
    assert_eq!(repeat["rows"].as_array().unwrap().len(), 3);
}
