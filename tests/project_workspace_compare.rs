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
        .commit_staged(&main, author, b"published".to_vec())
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

    drop(app);
    drop(lib);
    fs::rename(&source, root.join("source-offline")).unwrap();
    fs::rename(&helper, root.join("helper-offline")).unwrap();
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
