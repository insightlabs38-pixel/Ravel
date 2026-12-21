use ravel::{
    format::Identity,
    project::{ComponentSpec, Project},
    repository::Repository,
};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs,
    path::Path,
    process::{Command, Output},
};

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ravel"))
        .args(["--json", "--at"])
        .arg(root)
        .args(args)
        .output()
        .unwrap()
}

fn result(root: &Path, args: &[&str]) -> Value {
    let result = run(root, args);
    assert!(
        result.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    serde_json::from_slice(&result.stdout).unwrap()
}

#[test]
fn pinned_workspace_comparison_separates_config_pin_and_mounted_file_changes() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let project_root = root.join("project");
    let make = |name: &str| {
        let path = root.join(name);
        fs::create_dir(&path).unwrap();
        path
    };
    make("project");
    let project = Project::initialize(&project_root, "workspace-compare").unwrap();
    let source = make("source");
    let helper = make("helper");
    let app = Repository::initialize(&source).unwrap();
    let lib = Repository::initialize(&helper).unwrap();
    let main = "main".parse().unwrap();
    let author = Identity {
        name: b"Fixture".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    for (name, repo, bytes) in [
        ("app", &app, b"actual program\n".as_slice()),
        ("lib", &lib, b"separate library\n".as_slice()),
    ] {
        fs::write(repo.info().root.join("file"), bytes).unwrap();
        repo.stage_files(vec!["file".parse().unwrap()]).unwrap();
        repo.commit_staged(&main, author.clone(), b"initial".to_vec())
            .unwrap();
        project
            .add_component(
                repo,
                ComponentSpec {
                    name: name.into(),
                    mount: name.into(),
                    role: "source".into(),
                    requires: vec![],
                },
            )
            .unwrap();
    }
    let capture = |name: &str, pins| {
        let expected = project.snapshot_ref(&main).unwrap();
        let intent = project.prepare_snapshot(&main, expected, &pins).unwrap();
        let saved = project.resume_snapshot(intent.operation).unwrap();
        project
            .create_workspace(name, &saved.id.to_string().parse().unwrap())
            .unwrap();
        saved
    };
    let base = capture("Early", BTreeMap::new());
    project.select_workspace("Early").unwrap();
    let manifest = project.manifest().unwrap();
    let mut config = manifest.manifest;
    let lib_id = config
        .components
        .iter()
        .find(|r| r.name == "lib")
        .unwrap()
        .id;
    let app_record = config
        .components
        .iter_mut()
        .find(|r| r.name == "app")
        .unwrap();
    let app_id = app_record.id;
    app_record.requires.push(lib_id);
    project.apply_manifest(manifest.id, config).unwrap();
    let config_only = capture("Configured", BTreeMap::new());
    assert_eq!(base.pins, config_only.pins);
    let compare = |a, b, flags: &[&str]| {
        let mut args = vec!["project", "workspace", "compare", a, b];
        args.extend_from_slice(flags);
        result(&project_root, &args)["workspace_diff"].clone()
    };
    let layout = compare("early", "CONFIGURED", &["--layout-only"]);
    assert_eq!(layout["from"]["name"], "Early");
    assert_eq!(layout["from"]["snapshot"], base.id.to_string());
    assert_eq!(layout["to"]["snapshot"], config_only.id.to_string());
    assert_eq!(layout["pins"], serde_json::json!([]));
    assert!(layout["files"].is_null());
    assert_eq!(
        layout["manifest_change"]["components"][0]["component"],
        app_id.to_string()
    );
    assert_eq!(
        layout["manifest_change"]["components"][0]["fields"],
        serde_json::json!(["requires"])
    );
    assert_eq!(
        compare("Early", "Configured", &[])["files"]["paths"],
        serde_json::json!([])
    );

    fs::write(source.join("file"), b"published edit\n").unwrap();
    app.stage_files(vec!["file".parse().unwrap()]).unwrap();
    let new_tip = app
        .commit_staged(&main, author.clone(), b"published".to_vec())
        .unwrap();
    let edited = capture(
        "Published",
        BTreeMap::from([("app".into(), ravel::selector::Revision::Commit(new_tip))]),
    );
    fs::write(source.join("file"), b"unfinished staged edit\n").unwrap();
    app.stage_files(vec!["file".parse().unwrap()]).unwrap();
    fs::write(source.join("file"), b"unfinished unstaged edit\n").unwrap();
    let change = compare("Configured", "Published", &["--patch"]);
    assert_eq!(change["pins"][0]["after"]["commit"], new_tip.to_string());
    assert_eq!(change["pins"].as_array().unwrap().len(), 1);
    assert_eq!(change["files"]["paths"][0]["path"], "app/file");
    assert_eq!(
        change["files"]["paths"][0]["text"]["edits"][1]["text"],
        "published edit\n"
    );
    assert!(!change.to_string().contains("unfinished"));
    let equivalent = result(
        &project_root,
        &[
            "project",
            "snapshot",
            "diff",
            &config_only.id.to_string(),
            &edited.id.to_string(),
            "--patch",
        ],
    );
    assert_eq!(change["files"], equivalent["diff"]);
    assert_eq!(project.workspace(None).unwrap().name, "Early");
    assert_eq!(project.snapshot_ref(&main).unwrap(), Some(edited.id));
    assert_eq!(
        fs::read(source.join("file")).unwrap(),
        b"unfinished unstaged edit\n"
    );
    assert!(
        !run(
            &project_root,
            &["project", "workspace", "compare", "missing", "Published"]
        )
        .status
        .success()
    );
    assert!(
        !run(
            &project_root,
            &[
                "project",
                "workspace",
                "compare",
                "Early",
                "Published",
                "--layout-only",
                "--patch"
            ]
        )
        .status
        .success()
    );

    // A real changed, unavailable second owner must not be opened by an app-only
    // comparison. A manifest can compare both old and new names of a moved mount.
    fs::write(helper.join("file"), b"published library edit\n").unwrap();
    lib.stage_files(vec!["file".parse().unwrap()]).unwrap();
    let library_tip = lib
        .commit_staged(&main, author, b"library update".to_vec())
        .unwrap();
    let manifest = project.manifest().unwrap();
    let mut moved = manifest.manifest;
    moved
        .components
        .iter_mut()
        .find(|row| row.id == app_id)
        .unwrap()
        .mount = "apps/editor".parse().unwrap();
    project.apply_manifest(manifest.id, moved).unwrap();
    let wide = capture(
        "Moved",
        BTreeMap::from([
            ("app".into(), ravel::selector::Revision::Commit(new_tip)),
            ("lib".into(), ravel::selector::Revision::Commit(library_tip)),
        ]),
    );
    drop(lib);
    fs::rename(&helper, root.join("helper-offline")).unwrap();
    fs::write(
        root.join("paths"),
        b"apps/editor/file\napp/file\nlib/not-present\n",
    )
    .unwrap();
    let manifest_path = root.join("paths");
    let manifest_name = manifest_path.to_str().unwrap();
    // A missing path under the *changed* omitted owner still needs that owner
    // to prove missing. Keep the successful query limited to the moved app.
    assert!(
        !run(
            &project_root,
            &[
                "project",
                "workspace",
                "compare",
                "Configured",
                "Moved",
                "--name-only",
                "--paths-from",
                manifest_name
            ]
        )
        .status
        .success()
    );
    let mut scope = b"apps/editor/file\napp/file\n".to_vec();
    for index in 0..2200 {
        scope.extend(format!("apps/editor/unused/{index:04}\n").as_bytes());
    }
    fs::write(&manifest_path, &scope).unwrap();
    let scoped = compare(
        "configured",
        "MOVED",
        &["--name-only", "--paths-from", manifest_name],
    );
    assert!(scoped["files"].is_null());
    assert_eq!(scoped["pins"].as_array().unwrap().len(), 2);
    assert_eq!(scoped["to"]["snapshot"], wide.id.to_string());
    assert_eq!(
        scoped["path_diff"]["paths"],
        serde_json::json!(["app/file", "apps/editor/file"])
    );
    assert_eq!(scoped["path_diff"]["payload_verified"], false);
    assert_eq!(
        scoped["manifest_change"]["components"][0]["fields"],
        serde_json::json!(["mount"])
    );
    let equivalent = result(
        &project_root,
        &[
            "project",
            "snapshot",
            "diff",
            &config_only.id.to_string(),
            &wide.id.to_string(),
            "--name-only",
            "--paths-from",
            manifest_name,
        ],
    );
    assert_eq!(equivalent["diff"], scoped["path_diff"]);
    let direct = compare(
        "Configured",
        "Moved",
        &["--name-only", "--path", "apps/editor"],
    );
    assert_eq!(
        direct["path_diff"]["paths"],
        serde_json::json!(["apps/editor/file"])
    );
    let short = (scope.len() - 1).to_string();
    for flags in [
        vec!["--name-only"],
        vec!["--name-only", "--patch"],
        vec!["--name-only", "--layout-only"],
        vec!["--paths-from", manifest_name],
        vec![
            "--name-only",
            "--path",
            "app",
            "--paths-from",
            manifest_name,
        ],
        vec![
            "--name-only",
            "--paths-from",
            manifest_name,
            "--paths-byte-budget",
            &short,
        ],
    ] {
        let mut args = vec!["project", "workspace", "compare", "Configured", "Moved"];
        args.extend(flags);
        assert!(!run(&project_root, &args).status.success(), "{args:?}");
    }
    assert_eq!(project.workspace(None).unwrap().name, "Early");
    assert_eq!(project.snapshot_ref(&main).unwrap(), Some(wide.id));
    assert_eq!(
        fs::read(source.join("file")).unwrap(),
        b"unfinished unstaged edit\n"
    );

    drop(app);
    fs::rename(&source, root.join("source-offline")).unwrap();
    let after = compare("Configured", "Published", &["--layout-only"]);
    assert!(after["files"].is_null());
    assert_eq!(after["pins"], change["pins"]);
    assert!(
        !run(
            &project_root,
            &["project", "workspace", "compare", "Configured", "Published"]
        )
        .status
        .success()
    );
}
