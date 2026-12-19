#![cfg(any(target_os = "linux", target_os = "macos", windows))]
use ravel::{
    format::Identity,
    project::{ComponentSpec, Project},
    repository::Repository,
};
use std::{collections::BTreeMap, fs, path::Path, process::Command};

fn command(root: &Path, args: &[&str], good: bool) -> serde_json::Value {
    let p = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--json")
        .arg("--at")
        .arg(root)
        .args(args)
        .output()
        .unwrap();
    assert_eq!(
        p.status.success(),
        good,
        "{}",
        String::from_utf8_lossy(&p.stderr)
    );
    if good {
        serde_json::from_slice(&p.stdout)
            .unwrap_or_else(|e| panic!("{args:?}: {e}: {}", String::from_utf8_lossy(&p.stdout)))
    } else {
        serde_json::Value::Null
    }
}

#[test]
fn local_exact_project_paths_skip_omitted_owners_and_never_publish_partial_results() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let project_root = root.join("project");
    fs::create_dir(&project_root).unwrap();
    let project = Project::initialize(&project_root, "sparse-view").unwrap();
    let branch = "main".parse().unwrap();
    for (name, mount, bytes) in [
        ("app", "modules/product/app", b"pinned app".as_slice()),
        ("lib", "shared/library", b"pinned library".as_slice()),
        ("omit", "media", b"not selected".as_slice()),
    ] {
        let source = root.join(name);
        fs::create_dir(&source).unwrap();
        let repo = Repository::initialize(&source).unwrap();
        fs::create_dir(source.join("data")).unwrap();
        fs::write(source.join("data/selected"), bytes).unwrap();
        fs::write(source.join("peer"), b"not requested").unwrap();
        repo.stage_files(vec![
            "data/selected".parse().unwrap(),
            "peer".parse().unwrap(),
        ])
        .unwrap();
        repo.commit_staged(
            &branch,
            Identity {
                name: b"Fixture".to_vec(),
                email: b"test@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            b"exact pinned source".to_vec(),
        )
        .unwrap();
        project
            .add_component(
                &repo,
                ComponentSpec {
                    name: name.into(),
                    mount: mount.into(),
                    role: "source".into(),
                    requires: vec![],
                },
            )
            .unwrap();
        fs::write(source.join("data/selected"), b"dirty checkout").unwrap();
    }
    let intent = project
        .prepare_snapshot(&branch, None, &BTreeMap::new())
        .unwrap();
    let original = project.resume_snapshot(intent.operation).unwrap();
    command(
        &project_root,
        &["project", "workspace", "create", "exact", "--from", "main"],
        true,
    );
    let app = Repository::open(&root.join("app")).unwrap();
    fs::write(root.join("app/data/selected"), b"newer committed app").unwrap();
    app.stage_files(vec!["data/selected".parse().unwrap()])
        .unwrap();
    app.commit_staged(
        &branch,
        Identity {
            name: b"Fixture".to_vec(),
            email: b"test@example.test".to_vec(),
            seconds: 2,
            offset_minutes: 0,
        },
        b"advance independent app".to_vec(),
    )
    .unwrap();
    let successor = project
        .prepare_snapshot(
            &branch,
            Some(original.id),
            &BTreeMap::from([("app".into(), ravel::selector::Revision::Current)]),
        )
        .unwrap();
    let newer = project.resume_snapshot(successor.operation).unwrap();
    assert_ne!(newer.id, original.id);
    fs::write(root.join("app/data/selected"), b"dirty checkout").unwrap();
    fs::rename(root.join("omit"), root.join("offline-owner")).unwrap();

    let output = root.join("selected");
    let at = output.to_str().unwrap();
    let selected = [
        "--select",
        "shared/library/data/selected",
        "--select",
        "modules/product/app/data/selected",
    ];
    let mut args = vec!["project", "workspace", "materialize", "exact", "--into", at];
    args.extend(selected);
    let report = command(&project_root, &args, true)["workspace_export"].clone();
    assert_eq!(report["snapshot"], original.id.to_string());
    assert_eq!(report["source_content"], original.content.to_string());
    assert_eq!(report["scope"], "verified_working_path_export");
    assert_eq!(
        report["selected_paths"],
        serde_json::json!([
            "modules/product/app/data/selected",
            "shared/library/data/selected"
        ])
    );
    assert_eq!(
        fs::read(output.join("modules/product/app/data/selected")).unwrap(),
        b"pinned app"
    );
    assert_eq!(
        fs::read(output.join("shared/library/data/selected")).unwrap(),
        b"pinned library"
    );
    assert!(!output.join("modules/product/app/peer").exists());
    assert!(!output.join("media").exists());
    assert!(!output.join(".ravel-project").exists());
    command(&project_root, &args, false);
    assert_eq!(
        fs::read(output.join("modules/product/app/data/selected")).unwrap(),
        b"pinned app"
    );
    assert_eq!(
        fs::read(root.join("app/data/selected")).unwrap(),
        b"dirty checkout"
    );

    for selection in [
        vec![
            "--select",
            "modules/product/app/data/selected",
            "--select",
            "shared/library/missing",
        ],
        vec![
            "--select",
            "modules/product/app",
            "--select",
            "modules/product/app/data/selected",
        ],
        vec!["--select", "no-such-mount/path"],
        vec![
            "--select",
            "modules/product/app/data/selected",
            "--component",
            "app",
        ],
        vec![
            "--select",
            "modules/product/app/data/selected",
            "--include-dependencies",
        ],
        vec!["--select", "media/data/selected"],
    ] {
        let failed = root.join("must-not-exist");
        let mut args = vec![
            "project",
            "workspace",
            "materialize",
            "exact",
            "--into",
            failed.to_str().unwrap(),
        ];
        args.extend(selection);
        command(&project_root, &args, false);
        assert!(!failed.exists(), "{args:?}");
    }
    let whole = root.join("one-whole-mount");
    command(
        &project_root,
        &[
            "project",
            "workspace",
            "materialize",
            "exact",
            "--into",
            whole.to_str().unwrap(),
            "--select",
            "modules/product/app",
        ],
        true,
    );
    assert_eq!(
        fs::read(whole.join("modules/product/app/peer")).unwrap(),
        b"not requested"
    );
    assert!(!whole.join("shared").exists());

    let blob = ravel::object::blob_id(b"pinned library").to_string();
    let physical = root
        .join("lib/.ravel/pool/objects")
        .join(&blob[..2])
        .join(&blob[2..]);
    let good = fs::read(&physical).unwrap();
    let mut bad = good.clone();
    *bad.last_mut().unwrap() ^= 1;
    fs::write(&physical, bad).unwrap();
    let retry = root.join("checked-retry");
    let mut args = vec![
        "project",
        "workspace",
        "materialize",
        "exact",
        "--into",
        retry.to_str().unwrap(),
    ];
    args.extend(selected);
    command(&project_root, &args, false);
    assert!(!retry.exists());
    fs::write(physical, good).unwrap();
    command(&project_root, &args, true);
    assert_eq!(
        fs::read(retry.join("shared/library/data/selected")).unwrap(),
        b"pinned library"
    );
    assert_eq!(project.snapshot_ref(&branch).unwrap(), Some(newer.id));
}
