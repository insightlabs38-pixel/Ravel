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

    let manifest = root.join("selection.txt");
    let exported = root.join("selection-export");
    let files = [
        "shared/library/data/selected",
        "modules/product/app/data/selected",
    ];
    fs::write(&manifest, files.join("\r\n")).unwrap();
    let selection_args = |destination: &Path| {
        vec![
            "project".to_owned(),
            "workspace".into(),
            "materialize".into(),
            "exact".into(),
            "--paths-from".into(),
            manifest.to_str().unwrap().into(),
            "--into".into(),
            destination.to_str().unwrap().into(),
        ]
    };
    let invoke = |words: Vec<String>, ok| {
        command(
            &project_root,
            &words.iter().map(String::as_str).collect::<Vec<_>>(),
            ok,
        )
    };
    let reported = invoke(selection_args(&exported), true)["workspace_export"].clone();
    assert_eq!(reported["snapshot"], original.id.to_string());
    assert_eq!(reported["scope"], "verified_working_path_manifest_export");
    assert_eq!(reported["manifest_selection"]["paths"], 2);
    assert!(reported.get("selected_paths").is_none());
    for name in files {
        assert_eq!(
            fs::read(exported.join(name)).unwrap(),
            fs::read(output.join(name)).unwrap()
        );
    }
    assert!(!exported.join("media").exists());

    let protected = project_root.join(".ravel-project/incorrect-output");
    invoke(selection_args(&protected), false);
    assert!(!protected.exists());
    let protected = root.join("app/.ravel/incorrect-output");
    invoke(selection_args(&protected), false);
    assert!(!protected.exists());
    let missing = root.join("manifest-refused");
    let mut budget = selection_args(&missing);
    budget.extend(["--paths-byte-budget".to_owned(), "1".to_owned()]);
    invoke(budget, false);
    assert!(!missing.exists());
    fs::write(&manifest, [files[0], files[0]].join("\n")).unwrap();
    invoke(selection_args(&missing), false);
    assert!(!missing.exists());
    fs::write(
        &manifest,
        [files[0], "modules/product/app/missing"].join("\n"),
    )
    .unwrap();
    invoke(selection_args(&missing), false);
    assert!(!missing.exists());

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

#[test]
fn project_lfs_checks_one_budget_across_exact_owners_and_publishes_atomically() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let project_root = root.join("project");
    fs::create_dir(&project_root).unwrap();
    let project = Project::initialize(&project_root, "lfs-view").unwrap();
    let branch = "main".parse().unwrap();
    let store = root.join("local-lfs");
    let mut payload_files = Vec::new();
    let mut receipts = BTreeMap::new();
    let identity = Identity {
        name: b"Fixture".to_vec(),
        email: b"test@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let inputs: [(&str, &str, &[u8]); 3] = [
        ("app", "apps/client", b"exact asset bytes"),
        ("model", "packages/model", b"independent model payload"),
        ("omit", "unused", b"never requested"),
    ];
    for (name, mount, bytes) in inputs {
        let source = root.join(name);
        fs::create_dir_all(source.join("data")).unwrap();
        let repo = Repository::initialize(&source).unwrap();
        let mut sha = gix::hash::hasher(gix::hash::Kind::Sha256);
        sha.update(bytes);
        let hash = sha.try_finalize().unwrap().to_string();
        let tail = store.join(&hash[..2]).join(&hash[2..4]);
        fs::create_dir_all(&tail).unwrap();
        let payload = tail.join(&hash);
        fs::write(&payload, bytes).unwrap();
        payload_files.push(payload);
        let pointer = format!(
            "version https://git-lfs.github.com/spec/v1\noid sha256:{hash}\nsize {}\n",
            bytes.len()
        );
        fs::write(source.join("data/pick"), pointer).unwrap();
        fs::write(source.join("data/plain"), b"ordinary bytes").unwrap();
        repo.stage_files(vec![
            "data/pick".parse().unwrap(),
            "data/plain".parse().unwrap(),
        ])
        .unwrap();
        repo.commit_staged(&branch, identity.clone(), b"frozen pointer".to_vec())
            .unwrap();
        receipts.insert(
            name,
            repo.inspect_revision(&ravel::selector::Revision::Current)
                .unwrap()
                .id,
        );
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
    }
    let intent = project
        .prepare_snapshot(&branch, None, &BTreeMap::new())
        .unwrap();
    let original = project.resume_snapshot(intent.operation).unwrap();
    command(
        &project_root,
        &["project", "workspace", "create", "lfs", "--from", "main"],
        true,
    );
    let app = Repository::open(&root.join("app")).unwrap();
    fs::write(root.join("app/data/pick"), b"not the project pin").unwrap();
    app.stage_files(vec!["data/pick".parse().unwrap()]).unwrap();
    app.commit_staged(
        &branch,
        Identity {
            seconds: 2,
            ..identity
        },
        b"later source".to_vec(),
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
    fs::rename(root.join("omit"), root.join("offline")).unwrap();
    let dest = root.join("projection");
    let one = "apps/client/data/pick";
    let two = "packages/model/data/pick";
    let budget = (inputs[0].2.len() + inputs[1].2.len()) as u64;
    let run = |limit: u64, output: &Path, paths: &[&str], good: bool| {
        let n = limit.to_string();
        let mut args = vec![
            "project",
            "workspace",
            "materialize-lfs",
            "lfs",
            "--into",
            output.to_str().unwrap(),
            "--store",
            store.to_str().unwrap(),
            "--byte-budget",
            &n,
        ];
        for path in paths {
            args.extend(["--select", *path]);
        }
        command(&project_root, &args, good)
    };
    run(budget - 1, &dest, &[two, one], false);
    assert!(!dest.exists());
    for bad in [
        "apps/client",
        "apps/client/data",
        "apps/client/data/plain",
        "unused/data/pick",
    ] {
        run(budget, &dest, &[bad], false);
        assert!(!dest.exists(), "{bad}");
    }
    let other = inputs[1].2;
    let mut corrupt = other.to_vec();
    corrupt[0] ^= 1;
    fs::write(&payload_files[1], corrupt).unwrap();
    run(budget, &dest, &[one, two], false);
    assert!(!dest.exists());
    fs::write(&payload_files[1], other).unwrap();
    let report = run(budget, &dest, &[two, one], true);
    let export = &report["project_lfs_export"];
    assert_eq!(export["payload_bytes"], budget);
    assert_eq!(
        export["export"]["scope"],
        "verified_git_lfs_path_projection"
    );
    assert_eq!(export["export"]["snapshot"], original.id.to_string());
    assert_eq!(
        export["export"]["components"][0]["materialized"]["commit"],
        receipts["app"].to_string()
    );
    assert_eq!(
        export["export"]["components"][1]["materialized"]["commit"],
        receipts["model"].to_string()
    );
    assert_eq!(fs::read(dest.join(one)).unwrap(), inputs[0].2);
    assert_eq!(fs::read(dest.join(two)).unwrap(), other);
    assert!(!dest.join("apps/client/data/plain").exists());
    assert!(!dest.join("unused").exists());
    assert_eq!(project.snapshot_ref(&branch).unwrap(), Some(newer.id));
    assert_eq!(
        fs::read(root.join("app/data/pick")).unwrap(),
        b"not the project pin"
    );
    run(budget, &dest, &[one, two], false);
    assert_eq!(fs::read(dest.join(two)).unwrap(), other);
}
