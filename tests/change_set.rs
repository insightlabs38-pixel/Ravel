use ravel::{
    changes::RevisionCapture,
    format::Identity,
    project::{ComponentSpec, Project},
    repository::Repository,
    selector::Revision,
};
use std::{collections::BTreeMap, fs, path::Path, process::Command};

fn cli(root: &Path, args: &[&str], ok: bool) -> serde_json::Value {
    let o = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(root)
        .arg("--json")
        .args(args)
        .output()
        .unwrap();
    assert_eq!(
        o.status.success(),
        ok,
        "{args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    serde_json::from_slice(if ok { &o.stdout } else { &o.stderr }).unwrap()
}
#[test]
fn coordinated_publication_preserves_selected_revisions_and_untouched_component() {
    let tmp = tempfile::tempdir().unwrap();
    let who = Identity {
        name: b"A".to_vec(),
        email: b"a@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let make = |name: &str| {
        let path = tmp.path().join(name);
        fs::create_dir(&path).unwrap();
        let repo = Repository::initialize(&path).unwrap();
        fs::write(path.join("f"), b"original").unwrap();
        let mut files = vec!["f".parse().unwrap()];
        if name == "app" {
            fs::write(
                path.join("ci.toml"),
                "schema=1
name='change-review'
[[tasks]]
name='app'
argv=['false']
inputs=['app/f']
[[tasks]]
name='library'
argv=['false']
inputs=['lib/f']
[[tasks]]
name='ops'
argv=['false']
inputs=['ops/f']
",
            )
            .unwrap();
            files.push("ci.toml".parse().unwrap());
        }
        repo.stage_files(files).unwrap();
        let tip = repo
            .commit_staged(&"main".parse().unwrap(), who.clone(), b"base".to_vec())
            .unwrap();
        (repo, tip)
    };
    let (app, a0) = make("app");
    let (lib, l0) = make("lib");
    let (ops, o0) = make("ops");
    let root = tmp.path().join("project");
    fs::create_dir(&root).unwrap();
    let project = Project::initialize(&root, "release").unwrap();
    for (name, repo) in [("app", &app), ("lib", &lib), ("ops", &ops)] {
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
    let main = "main".parse().unwrap();
    let first = project
        .prepare_snapshot(&main, None, &BTreeMap::new())
        .unwrap();
    project.resume_snapshot(first.operation).unwrap();
    let capture = |repo: &Repository, expected, data: &str| {
        fs::write(repo.info().root.join("f"), data).unwrap();
        repo.revise_change(
            "upgrade",
            RevisionCapture {
                include: vec!["f".parse().unwrap()],
                remove: vec![],
                author: who.clone(),
                message: data.into(),
                expected,
            },
        )
        .unwrap()
    };
    let ca = app
        .create_change("upgrade", "app change", &Revision::Current)
        .unwrap();
    let cl = lib
        .create_change("upgrade", "library change", &Revision::Current)
        .unwrap();
    let aa = capture(&app, ca.current.id, "app v1");
    let ll = capture(&lib, cl.current.id, "lib v1");
    let create = [
        "project",
        "change-set",
        "create",
        "batch",
        "--description",
        "coordinated change",
        "--select",
        "app=upgrade",
        "--select",
        "lib=upgrade",
    ];
    cli(&root, &create, true);
    let next = capture(&app, aa.id, "app later revision");
    assert_ne!(next.proposed, aa.proposed);
    assert_eq!(
        cli(&root, &["project", "change-set", "validate", "batch"], true)["structural_validation"],
        "passed"
    );
    fs::write(
        lib.info().root.join("f"),
        b"library dirty, never in frozen review",
    )
    .unwrap();
    let pending_before = project.snapshot_intents(10).unwrap().len();
    let review = cli(
        &root,
        &["project", "change-set", "diff", "batch", "--patch"],
        true,
    )["review"]
        .clone();
    assert_eq!(review["project"], project.info().id.to_string());
    assert_eq!(review["phase"], "draft");
    assert_eq!(review["paths"], 2);
    assert_eq!(review["base"], first.snapshot.id.to_string());
    assert_eq!(review["components"].as_array().unwrap().len(), 2);
    for (index, (mount, revision, proposed, base, text)) in [
        ("app", aa.id, aa.proposed, a0, "app v1"),
        ("lib", ll.id, ll.proposed, l0, "lib v1"),
    ]
    .into_iter()
    .enumerate()
    {
        let component = &review["components"][index];
        assert_eq!(component["revision"], revision.to_string());
        assert_eq!(component["old_commit"], base.to_string());
        assert_eq!(component["proposed_commit"], proposed.to_string());
        assert_eq!(component["paths"][0]["path"], format!("{mount}/f"));
        let edits = &component["paths"][0]["text"]["edits"];
        assert_eq!(edits[0]["text"], "original");
        assert_eq!(edits[1]["text"], text);
    }
    let stats = cli(&root, &["project", "change-set", "diff", "batch"], true);
    assert_eq!(
        stats["review"]["components"][0]["paths"][0]["text"]["edits"],
        serde_json::json!([])
    );
    assert_eq!(project.snapshot_intents(10).unwrap().len(), pending_before);
    assert_eq!(
        project.snapshot_ref(&main).unwrap(),
        Some(first.snapshot.id)
    );
    let heat = [
        "project",
        "change-set",
        "impact",
        "batch",
        "ci.toml",
        "--component",
        "app",
    ];
    let draft_impact = cli(&root, &heat, true);
    assert_eq!(draft_impact["phase"], "draft");
    assert_eq!(draft_impact["selection"], review["selection"]);
    assert_eq!(draft_impact["executed"], false);
    assert_eq!(
        draft_impact["impact"]["baseline"],
        first.snapshot.id.to_string()
    );
    assert_eq!(
        draft_impact["impact"]["changed_regions"],
        serde_json::json!(["app/f", "lib/f"])
    );
    let tasks: BTreeMap<_, _> = draft_impact["impact"]["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| {
            (
                item["name"].as_str().unwrap(),
                item["selected"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        tasks,
        BTreeMap::from([("app", true), ("library", true), ("ops", false)])
    );
    assert_eq!(project.snapshot_intents(10).unwrap().len(), pending_before);
    assert!(!root.join(".ravel-project/runtime").exists());
    let prepared = cli(&root, &["project", "change-set", "prepare", "batch"], true);
    assert_eq!(prepared["change_set"]["phase"], "prepared");
    assert_eq!(
        project.snapshot_ref(&main).unwrap(),
        Some(first.snapshot.id)
    );
    let operation = prepared["change_set"]["operation"].as_str().unwrap();
    let prepared_impact = cli(
        &root,
        &[
            "pipeline",
            "impact",
            "ci.toml",
            "--proposal",
            operation,
            "--component",
            "app",
        ],
        true,
    );
    assert_eq!(prepared_impact["impact"], draft_impact["impact"]);
    assert_eq!(cli(&root, &heat, true)["impact"], draft_impact["impact"]);
    cli(&root, &["project", "snapshot", "resume", operation], true);
    let published = cli(&root, &["project", "change-set", "publish", "batch"], true);
    assert_eq!(published["change_set"]["phase"], "published");
    let snap = project.snapshot_ref(&main).unwrap().unwrap();
    assert_eq!(published["change_set"]["published"], snap.to_string());
    assert_eq!(draft_impact["impact"]["target"], snap.to_string());
    let snapshot = project.snapshot(snap).unwrap().unwrap();
    for (repo, expected, branch) in [
        (&app, aa.proposed, a0),
        (&lib, ll.proposed, l0),
        (&ops, o0, o0),
    ] {
        assert_eq!(
            snapshot
                .pins
                .iter()
                .find(|p| p.repository == repo.info().id)
                .unwrap()
                .commit,
            expected
        );
        assert_eq!(repo.read_branch(&main).unwrap(), Some(branch));
    }
    cli(&root, &["project", "change-set", "abort", "batch"], false);
    let original = first.snapshot.id.to_string();
    cli(
        &root,
        &[
            "project",
            "workspace",
            "create",
            "historical",
            "--from",
            &original,
        ],
        true,
    );
    cli(&root, &["project", "workspace", "create", "latest"], true);
    cli(&root, &["project", "workspace", "open", "historical"], true);
    let status = cli(&root, &["project", "workspace", "status"], true);
    assert_eq!(status["workspace"]["snapshot"], original);
    assert_eq!(status["components"].as_array().unwrap().len(), 3);
    assert_eq!(status["components"][0]["paths"][0]["path"], "f");
    let output = tmp.path().join("output");
    cli(
        &root,
        &[
            "project",
            "workspace",
            "materialize",
            "--into",
            output.to_str().unwrap(),
        ],
        true,
    );
    assert_eq!(fs::read(output.join("app/f")).unwrap(), b"original");
    assert_eq!(
        fs::read(app.info().root.join("f")).unwrap(),
        b"app later revision"
    );
    let published_output = tmp.path().join("published");
    cli(
        &root,
        &[
            "project",
            "workspace",
            "materialize",
            "latest",
            "--into",
            published_output.to_str().unwrap(),
        ],
        true,
    );
    assert_eq!(fs::read(published_output.join("app/f")).unwrap(), b"app v1");
    assert_eq!(fs::read(published_output.join("lib/f")).unwrap(), b"lib v1");
    assert_eq!(
        fs::read(published_output.join("ops/f")).unwrap(),
        b"original"
    );
    assert_eq!(
        cli(&root, &["project", "smartlog"], true)["change_sets"][0]["phase"],
        "published"
    );
    cli(
        &root,
        &["project", "workspace", "close", "historical"],
        true,
    );
    assert!(output.join("app/f").exists());
    assert_eq!(project.snapshots(10).unwrap().len(), 2);
    project.remove_component("app").unwrap();
    project
        .add_component(
            &app,
            ComponentSpec {
                name: "replacement".into(),
                mount: "another/path".into(),
                role: "source".into(),
                requires: vec![],
            },
        )
        .unwrap();
    let old_mounts = cli(
        &root,
        &["project", "change-set", "diff", "batch", "--patch"],
        true,
    );
    assert_eq!(old_mounts["review"]["phase"], "published");
    assert_eq!(old_mounts["review"]["components"], review["components"]);
    assert_eq!(old_mounts["review"]["selection"], review["selection"]);
    let historical_impact = cli(&root, &heat, true);
    assert_eq!(historical_impact["phase"], "published");
    assert_eq!(historical_impact["impact"], draft_impact["impact"]);
    assert_eq!(project.snapshot_ref(&main).unwrap(), Some(snap));
}
