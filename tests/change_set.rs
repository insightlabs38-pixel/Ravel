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
    let set_base = cli(
        &root,
        &["project", "snapshot", "query", "change_set_base(batch)"],
        true,
    );
    assert_eq!(
        set_base["query"]["snapshots"][0]["id"],
        first.snapshot.id.to_string()
    );
    let unpublished = cli(
        &root,
        &["project", "snapshot", "query", "change_set_result(batch)"],
        false,
    );
    assert!(
        unpublished["message"]
            .as_str()
            .unwrap()
            .contains("no published Snapshot")
    );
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
    cli(
        &root,
        &["project", "snapshot", "query", "change_set_result(batch)"],
        false,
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
    let set_id = published["change_set"]["id"].as_str().unwrap();
    let expression = format!("range(change_set_base(batch),change_set_result({set_id}))");
    let query = cli(&root, &["project", "snapshot", "query", &expression], true);
    assert_eq!(query["query"]["total"], 1);
    assert_eq!(query["query"]["snapshots"][0]["id"], snap.to_string());
    let db = rusqlite::Connection::open(root.join(".ravel-project/state.sqlite")).unwrap();
    let replace = |id: ravel::object::ObjectId| {
        db.execute(
            "UPDATE change_sets SET published=(SELECT id FROM snapshots WHERE lower(hex(id))=?1) WHERE id=?2",
            rusqlite::params![id.to_string(), set_id],
        )
        .unwrap();
    };
    // Still points to an existing, verified Snapshot but not the linked result.
    replace(first.snapshot.id);
    let wrong = cli(
        &root,
        &["project", "snapshot", "query", "change_set_result(batch)"],
        false,
    );
    assert!(
        wrong["message"]
            .as_str()
            .unwrap()
            .contains("published operation")
    );
    replace(snap);
    assert_eq!(
        cli(&root, &["project", "snapshot", "query", &expression], true),
        query
    );
    drop(db);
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

#[test]
fn coordinated_restack_prepares_one_exact_proposal_and_retains_original_changes() {
    use ravel::{
        change_sets::{ChangeSelection, SetPhase},
        object::ObjectId,
    };
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let who = Identity {
        name: b"Restack".to_vec(),
        email: b"restack@example.test".to_vec(),
        seconds: 5,
        offset_minutes: 0,
    };
    let main = "main".parse().unwrap();
    let repo_dir = |name: &str| {
        let d = root.join(name);
        fs::create_dir(&d).unwrap();
        Repository::initialize(&d).unwrap()
    };
    let commit = |repo: &Repository, files: &[(&str, &str)]| -> ObjectId {
        let mut paths = Vec::new();
        for (name, value) in files {
            fs::write(repo.info().root.join(name), value).unwrap();
            paths.push(name.parse().unwrap());
        }
        repo.stage_files(paths).unwrap();
        repo.commit_staged(&main, who.clone(), b"exact base development".to_vec())
            .unwrap()
    };
    let app = repo_dir("owner-app");
    let lib = repo_dir("owner-lib");
    let ops = repo_dir("owner-ops");
    let a0 = commit(
        &app,
        &[
            ("f", "initial app"),
            (
                "ci.toml",
                r#"
schema=1
name='restack-fixture'
[[tasks]]
name='compose'
argv=['/bin/sh','-c','cat app/f lib/f ops/f > result']
outputs=['result']
"#,
            ),
        ],
    );
    let l0 = commit(&lib, &[("f", "initial lib")]);
    let o0 = commit(&ops, &[("f", "independent ops")]);
    let dir = root.join("project");
    fs::create_dir(&dir).unwrap();
    let p = Project::initialize(&dir, "restack").unwrap();
    for (name, repo, needs) in [
        ("lib", &lib, vec![]),
        ("app", &app, vec!["lib".to_owned()]),
        ("ops", &ops, vec![]),
    ] {
        p.add_component(
            repo,
            ComponentSpec {
                name: name.into(),
                mount: name.into(),
                role: "source".into(),
                requires: needs,
            },
        )
        .unwrap();
    }
    #[cfg(unix)]
    {
        let cfg = app
            .pipeline_plan(&Revision::Current, &"ci.toml".parse().unwrap())
            .unwrap();
        let m = p.manifest().unwrap();
        let file = root.join("protected.toml");
        fs::write(
            &file,
            format!(
                "required_pipeline = \"{}\"\n{}",
                cfg.pipeline,
                m.manifest.canonical_toml().unwrap()
            ),
        )
        .unwrap();
        cli(
            &dir,
            &[
                "project",
                "apply",
                file.to_str().unwrap(),
                "--expect",
                &m.id.to_string(),
            ],
            true,
        );
    }
    let publish = |operation: uuid::Uuid| {
        #[cfg(unix)]
        {
            let result = cli(
                &dir,
                &[
                    "pipeline",
                    "run",
                    "ci.toml",
                    "--proposal",
                    &operation.to_string(),
                    "--component",
                    "app",
                    "--trusted-host",
                ],
                true,
            );
            assert_eq!(result["run"]["full_coverage"], true);
            cli(
                &dir,
                &[
                    "project",
                    "snapshot",
                    "attest",
                    &operation.to_string(),
                    "--run",
                    result["run"]["id"].as_str().unwrap(),
                ],
                true,
            );
        }
        p.resume_snapshot(operation).unwrap()
    };
    let initial = p.prepare_snapshot(&main, None, &BTreeMap::new()).unwrap();
    let first = publish(initial.operation);
    let edit = |repo: &Repository, data: &str| {
        let change = repo
            .create_change("selected", "frozen contribution", &Revision::Current)
            .unwrap();
        fs::write(repo.info().root.join("f"), data).unwrap();
        repo.revise_change(
            "selected",
            RevisionCapture {
                include: vec!["f".parse().unwrap()],
                remove: vec![],
                author: who.clone(),
                message: "frozen feature edit".into(),
                expected: change.current.id,
            },
        )
        .unwrap()
    };
    let a = edit(&app, "candidate app");
    let l = edit(&lib, "candidate lib");
    let set = p
        .create_change_set(
            "topic",
            "changes crossing components",
            &"main".parse().unwrap(),
            &BTreeMap::from([
                (
                    "app".into(),
                    ChangeSelection {
                        change: "selected".into(),
                        revision: Some(a.id),
                    },
                ),
                (
                    "lib".into(),
                    ChangeSelection {
                        change: "selected".into(),
                        revision: Some(l.id),
                    },
                ),
            ]),
        )
        .unwrap();
    let a1 = commit(
        &app,
        &[("f", "concurrent app"), ("notes", "owner app notes")],
    );
    let l1 = commit(
        &lib,
        &[("f", "concurrent lib"), ("notes", "owner lib notes")],
    );
    let next = p
        .prepare_snapshot(
            &main,
            Some(first.id),
            &BTreeMap::from([
                ("app".into(), Revision::Commit(a1)),
                ("lib".into(), Revision::Commit(l1)),
            ]),
        )
        .unwrap();
    let next = publish(next.operation);
    assert_ne!(a0, a1);
    assert_ne!(l0, l1);
    fs::write(app.info().root.join("f"), "dirty working app").unwrap();
    fs::write(lib.info().root.join("f"), "dirty working lib").unwrap();
    fs::write(lib.info().root.join("staged"), "unrelated staged change").unwrap();
    lib.stage_files(vec!["staged".parse().unwrap()]).unwrap();
    let staged = lib.staged_entries().unwrap();
    let before = p.snapshot_intents(20).unwrap().len();
    let preview = cli(
        &dir,
        &[
            "project",
            "change-set",
            "restack-plan",
            "topic",
            "--onto",
            "main",
        ],
        true,
    );
    assert_eq!(preview["prepared"], false);
    assert_eq!(
        preview["plan"]["source_selection"],
        set.selection.to_string()
    );
    let mut conflicts: Vec<_> = preview["plan"]["members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["conflicts"][0]["composed_path"].as_str().unwrap())
        .collect();
    conflicts.sort_unstable();
    assert_eq!(conflicts, ["app/f", "lib/f"]);
    assert_eq!(p.snapshot_intents(20).unwrap().len(), before);
    assert!(
        p.prepare_change_set_restack("topic", &main, first.id, BTreeMap::new(), who.clone())
            .is_err()
    );
    assert!(
        p.prepare_change_set_restack("topic", &main, next.id, BTreeMap::new(), who.clone())
            .is_err()
    );
    assert_eq!(p.snapshot_intents(20).unwrap().len(), before);
    let absent = root.join("lib-offline");
    fs::rename(&lib.info().root, &absent).unwrap();
    assert!(
        p.plan_change_set_restack("topic", &"main".parse().unwrap())
            .is_err()
    );
    fs::rename(&absent, &lib.info().root).unwrap();

    let build = cli(
        &dir,
        &[
            "project",
            "change-set",
            "prepare-restack",
            "topic",
            "--expect",
            &next.id.to_string(),
            "--committer-name",
            "Owner",
            "--committer-email",
            "owner@example.test",
            "--resolve",
            "app:f=theirs",
            "--resolve",
            "lib:f=base",
        ],
        true,
    );
    assert_eq!(build["published"], false);
    let op: uuid::Uuid = build["operation"].as_str().unwrap().parse().unwrap();
    let reopened = Project::open(&dir).unwrap();
    assert_eq!(reopened.snapshot_ref(&main).unwrap(), Some(next.id));
    assert_eq!(reopened.change_set("topic").unwrap().phase, SetPhase::Draft);
    assert_eq!(
        reopened.change_set("topic").unwrap().selection,
        set.selection
    );
    let status = cli(
        &dir,
        &["project", "change-set", "restack-status", &op.to_string()],
        true,
    );
    assert_eq!(status["restack"], build["restack"]);
    let prepared = p.snapshot_intent(op).unwrap().unwrap();
    assert_eq!(prepared.snapshot.parents, vec![next.id]);
    let mut candidate_roots = BTreeMap::new();
    for (repo, parent, frozen) in [(&app, a1, a.id), (&lib, l1, l.id)] {
        let target = prepared
            .snapshot
            .pins
            .iter()
            .find(|pin| pin.repository == repo.info().id)
            .unwrap();
        let core = repo
            .inspect_revision(&Revision::Commit(target.commit))
            .unwrap()
            .commit;
        assert_eq!(core.parents, vec![parent]);
        assert!(
            String::from_utf8(core.message)
                .unwrap()
                .contains(&frozen.to_string())
        );
        assert_eq!(repo.read_branch(&main).unwrap(), Some(parent));
        assert_eq!(repo.changes(10).unwrap().len(), 1);
        assert_eq!(repo.change("selected").unwrap().current.id, frozen);
        candidate_roots.insert(repo.info().id, target.commit);
    }
    assert_eq!(candidate_roots.len(), 2);
    assert!(
        prepared
            .snapshot
            .pins
            .iter()
            .any(|pin| pin.repository == ops.info().id && pin.commit == o0)
    );
    assert_eq!(lib.staged_entries().unwrap(), staged);
    assert_eq!(
        fs::read(app.info().root.join("f")).unwrap(),
        b"dirty working app"
    );
    assert_eq!(
        fs::read(lib.info().root.join("f")).unwrap(),
        b"dirty working lib"
    );
    #[cfg(unix)]
    {
        assert!(reopened.resume_snapshot(op).is_err());
        assert_eq!(reopened.snapshot_ref(&main).unwrap(), Some(next.id));
    }
    let published = publish(op);
    assert_eq!(published.id, prepared.snapshot.id);
    assert_eq!(
        p.change_set_restack_receipt(op).unwrap().onto,
        next.id.to_string()
    );
    let checkout = root.join("materialized");
    p.materialize_snapshot(&"main".parse().unwrap(), &checkout)
        .unwrap();
    for (name, text) in [
        ("app/f", "candidate app"),
        ("app/notes", "owner app notes"),
        ("lib/f", "initial lib"),
        ("lib/notes", "owner lib notes"),
        ("ops/f", "independent ops"),
    ] {
        assert_eq!(fs::read_to_string(checkout.join(name)).unwrap(), text);
    }
    assert_eq!(p.change_set("topic").unwrap().phase, SetPhase::Draft);
}

#[test]
fn exposure_pages_prepared_candidates_and_inherited_draft_pins_without_mutation() {
    use ravel::{change_sets::ChangeSelection, snapshots::SnapshotSelector};
    let tmp = tempfile::tempdir().unwrap();
    let main = "main".parse().unwrap();
    let who = Identity {
        name: b"A".to_vec(),
        email: b"a@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let make = |name| {
        let root = tmp.path().join(name);
        fs::create_dir(&root).unwrap();
        let repo = Repository::initialize(&root).unwrap();
        fs::write(root.join("file"), b"initial").unwrap();
        repo.stage_files(vec!["file".parse().unwrap()]).unwrap();
        repo.commit_staged(&main, who.clone(), b"initial".to_vec())
            .unwrap();
        repo
    };
    let app = make("app");
    let dep = make("dep");
    let root = tmp.path().join("project");
    fs::create_dir(&root).unwrap();
    let project = Project::initialize(&root, "exposure").unwrap();
    for (name, repo) in [("app", &app), ("dep", &dep)] {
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
    let initial = project
        .prepare_snapshot(&main, None, &BTreeMap::new())
        .unwrap();
    let safe = project.resume_snapshot(initial.operation).unwrap().id;
    let revise = |repo: &Repository, name: &str, bytes: &[u8]| {
        let change = repo
            .create_change(name, "selected change", &Revision::Current)
            .unwrap();
        fs::write(repo.info().root.join("file"), bytes).unwrap();
        repo.revise_change(
            name,
            RevisionCapture {
                expected: change.current.id,
                include: vec!["file".parse().unwrap()],
                remove: vec![],
                author: who.clone(),
                message: "proposal".into(),
            },
        )
        .unwrap()
    };
    let dep_edit = revise(&dep, "edit", b"unrelated edit");
    let set = |set_name: &str, base, component: &str, selector: &str, revision| {
        project
            .create_change_set(
                set_name,
                "exact selection",
                &SnapshotSelector::Id(base),
                &BTreeMap::from([(
                    component.into(),
                    ChangeSelection {
                        change: selector.into(),
                        revision: Some(revision),
                    },
                )]),
            )
            .unwrap()
    };
    let clean = set("clean-draft", safe, "dep", "edit", dep_edit.id);
    fs::write(app.info().root.join("file"), b"fault").unwrap();
    app.stage_files(vec!["file".parse().unwrap()]).unwrap();
    let fault = app
        .commit_staged(&main, who.clone(), b"fault".to_vec())
        .unwrap();
    let updated = project
        .prepare_snapshot(
            &main,
            Some(safe),
            &BTreeMap::from([("app".to_owned(), Revision::Commit(fault))]),
        )
        .unwrap();
    let at_fault = project.resume_snapshot(updated.operation).unwrap().id;
    let inherited = set("inherited-fault", at_fault, "dep", "edit", dep_edit.id);
    let fix = revise(&app, "repair", b"fixed");
    let repair = set("repair-proposal", at_fault, "app", "repair", fix.id);
    let proposal = project
        .prepare_change_set("repair-proposal", &main)
        .unwrap();
    let before_count = project.snapshot_intents(100).unwrap().len();
    let request = |cursor: Option<&str>| {
        let repo = app.info().id.to_string();
        let fault = fault.to_string();
        let fix = fix.proposed.to_string();
        let mut args = vec![
            "project",
            "change-set",
            "exposure",
            &repo,
            "--contains",
            &fault,
            "--fix",
            &fix,
            "--scan",
            "1",
            "--limit",
            "1",
        ];
        if let Some(id) = cursor {
            args.extend(["--before", id]);
        }
        cli(&root, &args, true)["change_set_exposure"].clone()
    };
    let p1 = request(None);
    let repaired = &p1["matches"][0];
    assert_eq!(repaired["id"], repair.id.to_string());
    assert_eq!(
        repaired["prepared_snapshot"],
        proposal.snapshot.id.to_string()
    );
    assert_eq!(repaired["pins"][0]["commit"], fix.proposed.to_string());
    assert_eq!(repaired["pins"][0]["source"], "prepared");
    assert_eq!(repaired["pins"][0]["contains_named_fix"], true);
    assert_eq!(p1["next_before"], repair.id.to_string());
    let p2 = request(Some(p1["next_before"].as_str().unwrap()));
    assert_eq!(p2["matches"][0]["id"], inherited.id.to_string());
    assert_eq!(p2["matches"][0]["pins"][0]["commit"], fault.to_string());
    assert_eq!(p2["matches"][0]["pins"][0]["contains_named_fix"], false);
    assert_eq!(p2["matches"][0]["pins"][0]["source"], "draft_inherited");
    assert_eq!(p2["next_before"], inherited.id.to_string());
    let p3 = request(Some(p2["next_before"].as_str().unwrap()));
    assert_eq!(p3["matches"], serde_json::json!([]));
    assert_eq!(p3["scanned"], 1);
    assert!(p3["next_before"].is_null());
    assert_eq!(
        project.change_set(&clean.id.to_string()).unwrap().phase,
        ravel::change_sets::SetPhase::Draft
    );
    assert_eq!(project.snapshot_ref(&main).unwrap(), Some(at_fault));
    let invalid_fix = "0".repeat(64);
    cli(
        &root,
        &[
            "project",
            "change-set",
            "exposure",
            &app.info().id.to_string(),
            "--contains",
            &fault.to_string(),
            "--fix",
            &invalid_fix,
        ],
        false,
    );
    cli(
        &root,
        &[
            "project",
            "change-set",
            "exposure",
            &app.info().id.to_string(),
            "--contains",
            &fault.to_string(),
            "--before",
            &uuid::Uuid::new_v4().to_string(),
        ],
        false,
    );
    assert_eq!(project.snapshot_intents(100).unwrap().len(), before_count);
}
