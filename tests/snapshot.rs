use ravel::{
    format::{Identity, MetadataObject},
    object::ObjectId,
    project::{ComponentSpec, Project},
    repository::Repository,
    selector::Revision,
};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn directory(root: &Path, name: &str) -> PathBuf {
    let path = root.join(name);
    fs::create_dir(&path).unwrap();
    path
}
fn native(repo: &Repository, bytes: &[u8]) -> ObjectId {
    fs::write(repo.info().root.join("f"), bytes).unwrap();
    repo.stage_files(vec!["f".parse().unwrap()]).unwrap();
    repo.commit_staged(
        &"main".parse().unwrap(),
        Identity {
            name: b"A".to_vec(),
            email: b"a@example.test".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        },
        bytes.to_vec(),
    )
    .unwrap()
}
fn add(p: &Project, repo: &Repository, name: &str) {
    p.add_component(
        repo,
        ComponentSpec {
            name: name.into(),
            mount: name.into(),
            role: "source".into(),
            requires: Vec::new(),
        },
    )
    .unwrap();
}
fn cli(root: &Path, args: &[&str]) -> serde_json::Value {
    let out = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--json")
        .arg("--at")
        .arg(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn project_revert_prepares_exact_ancestor_pins_without_moving_component_branches() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let app = Repository::initialize(&directory(root, "app")).unwrap();
    let lib = Repository::initialize(&directory(root, "lib")).unwrap();
    native(&app, b"old app");
    native(&lib, b"old lib");
    let project_path = directory(root, "project");
    let project = Project::initialize(&project_path, "revert").unwrap();
    add(&project, &app, "app");
    add(&project, &lib, "lib");
    let first = cli(&project_path, &["project", "snapshot", "create"])["snapshot"].clone();
    let first_id = first["id"].as_str().unwrap();
    let new_app = native(&app, b"new app");
    let new_lib = native(&lib, b"new lib");
    let current = cli(
        &project_path,
        &[
            "project", "snapshot", "create", "--pin", "app=@", "--pin", "lib=@",
        ],
    )["snapshot"]
        .clone();
    let tip = current["id"].as_str().unwrap();
    let unrelated = cli(
        &project_path,
        &["project", "snapshot", "create", "--ref", "side"],
    )["snapshot"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    fs::write(app.info().root.join("f"), b"dirty app bytes").unwrap();

    let attempt = |target: &str, expect: &str| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(&project_path)
            .args([
                "project",
                "snapshot",
                "prepare-revert",
                target,
                "--expect",
                expect,
            ])
            .output()
            .unwrap()
    };
    assert!(!attempt(first_id, first_id).status.success());
    assert!(!attempt(tip, tip).status.success());
    assert!(!attempt(&unrelated, tip).status.success());
    assert!(project.snapshot_intents(20).unwrap().is_empty());
    let prepared = cli(
        &project_path,
        &[
            "project",
            "snapshot",
            "prepare-revert",
            first_id,
            "--expect",
            tip,
        ],
    );
    let intent = &prepared["intent"];
    let operation = intent["operation"].as_str().unwrap();
    assert_eq!(intent["revert_of"], first_id);
    assert_eq!(intent["snapshot"]["pins"], first["pins"]);
    assert_eq!(intent["snapshot"]["content"], first["content"]);
    assert_ne!(intent["snapshot"]["id"], first["id"]);
    let reopened = Project::open(&project_path).unwrap();
    assert_eq!(
        cli(&project_path, &["project", "snapshot", "show"])["snapshot"]["id"],
        tip
    );
    assert_eq!(
        reopened
            .snapshot_intent(operation.parse().unwrap())
            .unwrap()
            .unwrap()
            .revert_of
            .unwrap()
            .to_string(),
        first_id
    );
    let reverted =
        cli(&project_path, &["project", "snapshot", "resume", operation])["snapshot"].clone();
    assert_eq!(reverted["id"], intent["snapshot"]["id"]);
    assert_eq!(reverted["parents"], serde_json::json!([tip]));
    assert_eq!(reverted["pins"], first["pins"]);
    assert_eq!(
        app.read_branch(&"main".parse().unwrap()).unwrap(),
        Some(new_app)
    );
    assert_eq!(
        lib.read_branch(&"main".parse().unwrap()).unwrap(),
        Some(new_lib)
    );
    assert_eq!(
        fs::read(app.info().root.join("f")).unwrap(),
        b"dirty app bytes"
    );
    let restored = root.join("restored");
    project
        .materialize_snapshot(
            &reverted["id"].as_str().unwrap().parse().unwrap(),
            &restored,
        )
        .unwrap();
    assert_eq!(fs::read(restored.join("app/f")).unwrap(), b"old app");
    assert_eq!(fs::read(restored.join("lib/f")).unwrap(), b"old lib");
    project.remove_component("lib").unwrap();
    assert!(
        !attempt(first_id, reverted["id"].as_str().unwrap())
            .status
            .success()
    );
}

#[test]
fn scoped_snapshot_revert_retains_newer_omitted_pins_with_exact_provenance() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let app = Repository::initialize(&directory(root, "app")).unwrap();
    let lib = Repository::initialize(&directory(root, "lib")).unwrap();
    let docs = Repository::initialize(&directory(root, "docs")).unwrap();
    let app_old = native(&app, b"old app");
    let lib_old = native(&lib, b"old lib");
    native(&docs, b"old docs");
    let project_path = directory(root, "project");
    let project = Project::initialize(&project_path, "scoped-revert").unwrap();
    add(&project, &lib, "lib");
    add(&project, &docs, "docs");
    let lib_id = project
        .manifest()
        .unwrap()
        .manifest
        .components
        .iter()
        .find(|c| c.name == "lib")
        .unwrap()
        .id;
    project
        .add_component(
            &app,
            ComponentSpec {
                name: "app".into(),
                mount: "app".into(),
                role: "source".into(),
                requires: vec!["lib".into()],
            },
        )
        .unwrap();
    let manifest = project.manifest().unwrap();
    let app_id = manifest
        .manifest
        .components
        .iter()
        .find(|c| c.name == "app")
        .unwrap()
        .id;
    let docs_id = manifest
        .manifest
        .components
        .iter()
        .find(|c| c.name == "docs")
        .unwrap()
        .id;
    let main = "main".parse().unwrap();
    let first = project
        .prepare_snapshot(&main, None, &BTreeMap::new())
        .unwrap();
    let old = project.resume_snapshot(first.operation).unwrap();
    let app_new = native(&app, b"new app");
    let lib_new = native(&lib, b"new lib");
    let docs_new = native(&docs, b"new docs");
    let stage = project
        .prepare_snapshot(
            &main,
            Some(old.id),
            &BTreeMap::from([
                ("app".into(), Revision::Commit(app_new)),
                ("lib".into(), Revision::Commit(lib_new)),
                ("docs".into(), Revision::Commit(docs_new)),
            ]),
        )
        .unwrap();
    let current = project.resume_snapshot(stage.operation).unwrap();
    fs::write(app.info().root.join("f"), b"dirty outside published pins").unwrap();
    let invoking = |picks: &[String], dependencies| {
        project.prepare_snapshot_revert_components(
            &main,
            current.id,
            &ravel::snapshots::SnapshotSelector::Id(old.id),
            picks,
            dependencies,
        )
    };
    assert!(invoking(&["app".into(), app_id.to_string()], false).is_err());
    assert!(invoking(&["not-a-component".into()], false).is_err());
    assert!(invoking(&[], false).is_err());

    let old_text = old.id.to_string();
    let current_text = current.id.to_string();
    let single = cli(
        &project_path,
        &[
            "project",
            "snapshot",
            "prepare-revert",
            &old_text,
            "--expect",
            &current_text,
            "--component",
            "app",
        ],
    )["intent"]
        .clone();
    assert_eq!(single["revert_of"], old_text);
    assert_eq!(single["revert_components"], serde_json::json!([app_id]));
    for row in single["snapshot"]["pins"].as_array().unwrap() {
        let component = row["component"].as_str().unwrap();
        let expected = if component == app_id.to_string() {
            app_old
        } else if component == lib_id.to_string() {
            lib_new
        } else {
            docs_new
        };
        assert_eq!(row["commit"], expected.to_string());
    }
    let single_op = single["operation"].as_str().unwrap();
    cli(&project_path, &["project", "snapshot", "abort", single_op]);
    let scope = invoking(&[app_id.to_string()], true).unwrap();
    assert_eq!(scope.revert_of, Some(old.id));
    assert_eq!(
        scope
            .revert_components
            .iter()
            .copied()
            .collect::<std::collections::BTreeSet<_>>(),
        [app_id, lib_id].into_iter().collect()
    );

    let db = rusqlite::Connection::open(project_path.join(".ravel-project/state.sqlite")).unwrap();
    let correct = serde_json::to_string(&scope.revert_components).unwrap();
    db.execute(
        "UPDATE snapshot_revert_scopes SET components=?1 WHERE operation=?2",
        [
            serde_json::to_string(&[docs_id]).unwrap(),
            scope.operation.to_string(),
        ],
    )
    .unwrap();
    assert!(project.snapshot_intent(scope.operation).is_err());
    assert!(project.resume_snapshot(scope.operation).is_err());
    assert_eq!(project.snapshot_ref(&main).unwrap(), Some(current.id));
    db.execute(
        "UPDATE snapshot_revert_scopes SET components=?1 WHERE operation=?2",
        [correct, scope.operation.to_string()],
    )
    .unwrap();
    drop(db);

    let published = Project::open(&project_path)
        .unwrap()
        .resume_snapshot(scope.operation)
        .unwrap();
    assert_eq!(published.parents, [current.id]);
    for pin in &published.pins {
        let expected = if pin.component == app_id {
            app_old
        } else if pin.component == lib_id {
            lib_old
        } else {
            docs_new
        };
        assert_eq!(pin.commit, expected);
    }
    let cloned = root.join("project-output");
    project
        .materialize_snapshot(
            &ravel::snapshots::SnapshotSelector::Id(published.id),
            &cloned,
        )
        .unwrap();
    assert_eq!(fs::read(cloned.join("app/f")).unwrap(), b"old app");
    assert_eq!(fs::read(cloned.join("lib/f")).unwrap(), b"old lib");
    assert_eq!(fs::read(cloned.join("docs/f")).unwrap(), b"new docs");
    assert_eq!(app.read_branch(&main).unwrap(), Some(app_new));
    assert_eq!(lib.read_branch(&main).unwrap(), Some(lib_new));
    assert_eq!(docs.read_branch(&main).unwrap(), Some(docs_new));
    assert_eq!(
        fs::read(app.info().root.join("f")).unwrap(),
        b"dirty outside published pins"
    );
}

#[test]
fn project_snapshot_refs_fork_exact_history_and_diverge_without_overwriting() {
    use std::{collections::BTreeMap, sync::Barrier};
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let app = Repository::initialize(&directory(root, "app")).unwrap();
    native(&app, b"base");
    let path = directory(root, "project");
    let project = Project::initialize(&path, "forks").unwrap();
    add(&project, &app, "app");
    assert_eq!(
        cli(&path, &["project", "snapshot", "refs"])["refs"],
        serde_json::json!([])
    );
    let first = cli(&path, &["project", "snapshot", "create"]);
    let first = first["snapshot"]["id"].as_str().unwrap();
    native(&app, b"main line");
    let current = cli(&path, &["project", "snapshot", "create", "--pin", "app=@"]);
    let current = current["snapshot"]["id"].as_str().unwrap();
    let fork = cli(
        &path,
        &["project", "snapshot", "fork", "review", "--from", first],
    );
    assert_eq!(fork["reference"], "review");
    assert_eq!(fork["snapshot"], first);
    assert_eq!(
        project.snapshots(10).unwrap().len(),
        2,
        "fork republished a Snapshot"
    );
    let refs = cli(&path, &["project", "snapshot", "refs"]);
    assert_eq!(
        refs["refs"],
        serde_json::json!([
            {"reference":"main","snapshot":current}, {"reference":"review","snapshot":first}
        ])
    );

    let ready = Barrier::new(3);
    let outcomes = std::thread::scope(|scope| {
        let a = scope.spawn(|| {
            ready.wait();
            project.fork_snapshot(&"raced".parse().unwrap(), &first.parse().unwrap())
        });
        let b = scope.spawn(|| {
            ready.wait();
            project.fork_snapshot(&"raced".parse().unwrap(), &current.parse().unwrap())
        });
        ready.wait();
        [a.join().unwrap(), b.join().unwrap()]
    });
    let won = outcomes
        .iter()
        .find_map(|result| result.as_ref().ok())
        .unwrap();
    assert_eq!(
        project.snapshot_ref(&"raced".parse().unwrap()).unwrap(),
        Some(*won)
    );
    assert_eq!(outcomes.iter().filter(|r| r.is_err()).count(), 1);
    assert_eq!(
        outcomes
            .iter()
            .find_map(|r| r.as_ref().err())
            .unwrap()
            .kind(),
        std::io::ErrorKind::AlreadyExists
    );
    assert_eq!(project.snapshots(10).unwrap().len(), 2);

    let pending_name = "prepared-elsewhere".parse().unwrap();
    let pending = project
        .prepare_snapshot(&pending_name, None, &BTreeMap::new())
        .unwrap();
    project
        .fork_snapshot(&pending_name, &first.parse().unwrap())
        .unwrap();
    assert!(project.resume_snapshot(pending.operation).is_err());
    assert_eq!(
        project.snapshot_ref(&pending_name).unwrap(),
        Some(first.parse().unwrap())
    );

    let review_tip = native(&app, b"third independent view");
    let review = project
        .prepare_snapshot(
            &"review".parse().unwrap(),
            Some(first.parse().unwrap()),
            &BTreeMap::from([("app".into(), Revision::Commit(review_tip))]),
        )
        .unwrap();
    let review = project.resume_snapshot(review.operation).unwrap();
    assert_eq!(review.parents, [first.parse().unwrap()]);
    assert_eq!(review.pins[0].commit, review_tip);
    assert_eq!(
        project.snapshot_ref(&"main".parse().unwrap()).unwrap(),
        Some(current.parse().unwrap())
    );
    assert_eq!(
        project.snapshot_ref(&"review".parse().unwrap()).unwrap(),
        Some(review.id)
    );
    assert_eq!(
        cli(&path, &["project", "snapshot", "refs", "--limit", "1"])["refs"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn cli_snapshot_keeps_unchanged_components_pinned_and_separates_content_from_history() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let app = Repository::initialize(&directory(root, "app")).unwrap();
    let lib = Repository::initialize(&directory(root, "lib")).unwrap();
    let a0 = native(&app, b"app");
    let l0 = native(&lib, b"lib");
    let dir = directory(root, "project");
    let p = Project::initialize(&dir, "multi").unwrap();
    add(&p, &app, "app");
    add(&p, &lib, "lib");
    let proposed = cli(&dir, &["project", "snapshot", "prepare"]);
    let operation = proposed["intent"]["operation"].as_str().unwrap();
    assert_eq!(proposed["intent"]["phase"], "prepared");
    assert!(
        cli(&dir, &["project", "snapshot", "list"])["snapshots"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let l1 = native(&lib, b"lib independent advance");
    let first = cli(&dir, &["project", "snapshot", "resume", operation]);
    let old = first["snapshot"]["id"].as_str().unwrap();

    let mut same_state = app.inspect_revision(&Revision::Commit(a0)).unwrap().commit;
    same_state.parents = vec![a0];
    same_state.message = b"different history; same tree".to_vec();
    let a1 = app
        .pool()
        .put_metadata(&MetadataObject::Commit(same_state))
        .unwrap();
    app.compare_and_set_branch(&"main".parse().unwrap(), Some(a0), a1)
        .unwrap();
    let second = cli(&dir, &["project", "snapshot", "create", "--pin", "app=@"]);
    let new = second["snapshot"]["id"].as_str().unwrap();
    let compare = cli(&dir, &["project", "snapshot", "compare", old, new]);
    assert_eq!(compare["history_equal"], false);
    assert_eq!(compare["content_equal"], true);
    assert_eq!(compare["changes"].as_array().unwrap().len(), 1);
    assert_eq!(compare["changes"][0]["after"], a1.to_string());
    let lib_pin = second["snapshot"]["pins"]
        .as_array()
        .unwrap()
        .iter()
        .find(|pin| pin["repository"] == lib.info().id.to_string())
        .unwrap();
    assert_eq!(lib_pin["commit"], l0.to_string());
    assert_ne!(lib_pin["commit"], l1.to_string());
    assert_eq!(second["snapshot"]["parents"], serde_json::json!([old]));
    assert_eq!(
        p.snapshot(old.parse().unwrap())
            .unwrap()
            .unwrap()
            .pins
            .len(),
        2
    );

    let different = cli(&dir, &["project", "snapshot", "create", "--pin", "lib=@"]);
    let changed = different["snapshot"]["id"].as_str().unwrap();
    assert_eq!(
        cli(&dir, &["project", "snapshot", "compare", new, changed])["content_equal"],
        false
    );
    assert_eq!(lib.read_branch(&"main".parse().unwrap()).unwrap(), Some(l1));
}

#[test]
fn two_projects_share_a_repo_but_keep_distinct_exact_pins_and_retention() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let lib = Repository::initialize(&directory(root, "lib")).unwrap();
    let a = native(&lib, b"one");
    let b = native(&lib, b"two");
    let p = Project::initialize(&directory(root, "one"), "one").unwrap();
    let q = Project::initialize(&directory(root, "two"), "two").unwrap();
    add(&p, &lib, "lib");
    add(&q, &lib, "lib");
    let name = "main".parse().unwrap();
    let chosen = BTreeMap::from([("lib".to_owned(), Revision::Commit(a))]);
    let p_first = p.prepare_snapshot(&name, None, &chosen).unwrap();
    let q_first = q.prepare_snapshot(&name, None, &BTreeMap::new()).unwrap();
    let p_snap = p.resume_snapshot(p_first.operation).unwrap();
    let q_snap = q.resume_snapshot(q_first.operation).unwrap();
    assert_eq!(p_snap.pins[0].commit, a);
    assert_eq!(q_snap.pins[0].commit, b);
    assert_ne!(p_snap.content, q_snap.content);
    p.remove_component("lib").unwrap();
    assert!(p.components().unwrap().is_empty());
    assert_eq!(p.snapshot(p_snap.id).unwrap().unwrap(), p_snap);
    assert_eq!(q.snapshot_ref(&name).unwrap(), Some(q_snap.id));
    assert_eq!(lib.verify(true).unwrap().project_pins, 2);
}

#[test]
fn project_bundle_restores_exact_snapshot_ancestry_from_independent_storage() {
    use ravel::snapshots::SnapshotSelector;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let app_path = directory(root, "source-app");
    let lib_path = directory(root, "source-lib");
    let app = Repository::initialize(&app_path).unwrap();
    let dropped = Repository::initialize(&lib_path).unwrap();
    native(&app, b"old app");
    native(&dropped, b"old library");
    let dir = directory(root, "source-project");
    let p = Project::initialize(&dir, "release").unwrap();
    add(&p, &app, "app");
    add(&p, &dropped, "legacy");
    let first = cli(&dir, &["project", "snapshot", "create"]);
    let first_id = first["snapshot"]["id"].as_str().unwrap();
    native(&app, b"new app");
    p.remove_component("legacy").unwrap();
    p.remove_component("app").unwrap();
    add(&p, &app, "mirror");
    let second = cli(
        &dir,
        &["project", "snapshot", "create", "--pin", "mirror=@"],
    );
    let second_id = second["snapshot"]["id"].as_str().unwrap();
    fs::write(app_path.join("f"), b"working copy only").unwrap();

    let bundle = root.join("release.ravel");
    let receipt = cli(
        &dir,
        &["project", "bundle", "--into", bundle.to_str().unwrap()],
    );
    assert_eq!(receipt["exchange"]["repositories"], 2);
    assert_eq!(receipt["exchange"]["snapshots"], 2);
    assert_eq!(receipt["exchange"]["objects"], 9);
    assert_eq!(receipt["exchange"]["snapshot"], second_id);
    let repeat = root.join("repeat.ravel");
    cli(
        &dir,
        &[
            "project",
            "bundle",
            second_id,
            "--into",
            repeat.to_str().unwrap(),
        ],
    );
    let bytes = fs::read(&bundle).unwrap();
    let original_path = app_path.to_str().unwrap().as_bytes();
    assert!(
        !bytes
            .windows(original_path.len())
            .any(|slice| slice == original_path)
    );
    assert_eq!(bytes, fs::read(repeat).unwrap());
    let blob_id = dropped
        .pool()
        .put_blob(b"old library".as_slice(), 11)
        .unwrap()
        .to_string();
    let blob = lib_path
        .join(".ravel/pool/objects")
        .join(&blob_id[..2])
        .join(&blob_id[2..]);
    let contents = fs::read(&blob).unwrap();
    let mut corrupt = contents.clone();
    *corrupt.last_mut().unwrap() ^= 1;
    fs::write(&blob, corrupt).unwrap();
    let unready = root.join("unready");
    assert!(
        p.write_snapshot_bundle(&SnapshotSelector::Id(second_id.parse().unwrap()), &unready)
            .is_err()
    );
    assert!(!unready.exists());
    fs::write(&blob, contents).unwrap();

    for source in [&app_path, &lib_path, &dir] {
        fs::rename(source, source.with_extension("away")).unwrap();
    }

    let scratch = directory(root, "archive-check");
    let checked = cli(
        root,
        &[
            "project",
            "verify-bundle",
            bundle.to_str().unwrap(),
            "--scratch",
            scratch.to_str().unwrap(),
        ],
    );
    assert_eq!(checked, receipt);
    assert!(fs::read_dir(&scratch).unwrap().next().is_none());
    assert_eq!(fs::read(&bundle).unwrap(), bytes);
    let bad = root.join("bad-dry-run.ravel");
    let mut corrupted = bytes.clone();
    *corrupted.last_mut().unwrap() ^= 1;
    fs::write(&bad, corrupted).unwrap();
    let refused = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(root)
        .args([
            "project",
            "verify-bundle",
            bad.to_str().unwrap(),
            "--scratch",
            scratch.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!refused.status.success());
    assert!(fs::read_dir(&scratch).unwrap().next().is_none());

    let restored = root.join("recovered");
    let made = cli(
        root,
        &[
            "project",
            "restore",
            bundle.to_str().unwrap(),
            "--into",
            restored.to_str().unwrap(),
            "--reference",
            "recovered",
        ],
    );
    assert_eq!(made, receipt);
    let r = Project::open(&restored).unwrap();
    assert_eq!(r.info().id, p.info().id);
    assert_eq!(
        r.resolve_snapshot(&"recovered".parse().unwrap())
            .unwrap()
            .id,
        second_id.parse::<ObjectId>().unwrap()
    );
    assert!(r.snapshot_ref(&"main".parse().unwrap()).unwrap().is_none());
    assert_eq!(r.components().unwrap().len(), 1);
    let replay = root.join("reexport.ravel");
    cli(
        &restored,
        &[
            "project",
            "bundle",
            "recovered",
            "--into",
            replay.to_str().unwrap(),
        ],
    );
    assert_eq!(fs::read(replay).unwrap(), bytes);
    let old = root.join("materialized-old");
    let new = root.join("materialized-new");
    r.materialize_snapshot(&SnapshotSelector::Id(first_id.parse().unwrap()), &old)
        .unwrap();
    r.materialize_snapshot(&SnapshotSelector::Id(second_id.parse().unwrap()), &new)
        .unwrap();
    assert_eq!(fs::read(old.join("legacy/f")).unwrap(), b"old library");
    assert_eq!(fs::read(old.join("app/f")).unwrap(), b"old app");
    assert_eq!(fs::read(new.join("mirror/f")).unwrap(), b"new app");
    assert!(!new.join("app").exists());
    assert!(!new.join("legacy").exists());
    for original in [&app, &dropped] {
        let local = Repository::open(
            &restored
                .join(".ravel-project/repositories")
                .join(original.info().id.to_string()),
        )
        .unwrap();
        assert_eq!(local.info().id, original.info().id);
        assert_ne!(local.info().pool_id, original.info().pool_id);
        assert!(local.verify(true).is_ok());
        assert!(
            local
                .read_branch(&"main".parse().unwrap())
                .unwrap()
                .is_none()
        );
    }

    for (variant, mut corrupt) in [
        ("footer", bytes.clone()),
        ("trailing", bytes.clone()),
        ("short", bytes.clone()),
    ] {
        match variant {
            "footer" => *corrupt.last_mut().unwrap() ^= 1,
            "trailing" => corrupt.push(0),
            _ => {
                corrupt.truncate(corrupt.len() - 40);
            }
        }
        let broken = root.join(format!("{variant}.bundle"));
        let rejected = root.join(format!("rejected-{variant}"));
        fs::write(&broken, corrupt).unwrap();
        assert!(
            ravel::project_exchange::restore_snapshot_bundle(
                &broken,
                &rejected,
                &"main".parse().unwrap()
            )
            .is_err()
        );
        assert!(!rejected.join(".ravel-project/READY").exists());
        assert!(Project::open(&rejected).is_err());
        assert!(Project::initialize(&rejected, "release").is_err());
    }
    assert!(
        ravel::project_exchange::restore_snapshot_bundle(
            &bundle,
            &restored,
            &"main".parse().unwrap()
        )
        .is_err()
    );
    let reread = Project::open(&restored).unwrap();
    assert_eq!(
        reread.snapshot_ref(&"recovered".parse().unwrap()).unwrap(),
        Some(second_id.parse().unwrap())
    );
}

#[test]
fn project_history_distinguishes_exact_pins_from_content_and_composed_paths() {
    use ravel::project_history::ProjectHistoryFilter;

    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let app_dir = directory(root, "app-source");
    let lib_dir = directory(root, "lib-source");
    let app = Repository::initialize(&app_dir).unwrap();
    let lib = Repository::initialize(&lib_dir).unwrap();
    let a0 = native(&app, b"same content");
    native(&lib, b"immutable library");
    let dir = directory(root, "project");
    let project = Project::initialize(&dir, "history").unwrap();
    add(&project, &app, "app");
    add(&project, &lib, "lib");
    let one = cli(&dir, &["project", "snapshot", "create"])["snapshot"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut a1 = app.inspect_revision(&Revision::Commit(a0)).unwrap().commit;
    a1.parents = vec![a0];
    a1.message = b"new history, same tree".to_vec();
    let a1 = app
        .pool()
        .put_metadata(&MetadataObject::Commit(a1))
        .unwrap();
    let two = cli(
        &dir,
        &[
            "project",
            "snapshot",
            "create",
            "--pin",
            &format!("app={a1}"),
        ],
    )["snapshot"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(two, one);
    fs::write(lib_dir.join("f"), b"uncommitted").unwrap();
    project.remove_component("lib").unwrap();
    let three = cli(&dir, &["project", "snapshot", "create"])["snapshot"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let result = cli(
        &dir,
        &[
            "project",
            "snapshot",
            "history",
            "main",
            "--component",
            "app",
            "--since",
            &one,
        ],
    );
    assert_eq!(result["history"]["total"], 1);
    assert_eq!(result["history"]["rows"][0]["snapshot"], two);

    let content = cli(
        &dir,
        &[
            "project",
            "snapshot",
            "history",
            "main",
            "--component",
            "app",
            "--content",
            "--since",
            &one,
        ],
    );
    assert_eq!(content["history"]["total"], 0);

    let paths = cli(
        &dir,
        &["project", "snapshot", "history", "main", "--path", "lib/f"],
    );
    assert_eq!(paths["history"]["total"], 2);
    assert_eq!(paths["history"]["rows"][0]["snapshot"], three);
    assert_eq!(paths["history"]["rows"][1]["snapshot"], one);
    let path_page = |anchor: &str| {
        cli(
            &dir,
            &[
                "project",
                "snapshot",
                "history-page",
                anchor,
                "--path",
                "lib/f",
                "--scan",
                "1",
            ],
        )["history_page"]
            .clone()
    };
    let page = path_page("main");
    assert_eq!(page["anchor"], three);
    assert_eq!(page["examined"], 1);
    assert_eq!(page["rows"][0], paths["history"]["rows"][0]);
    assert_eq!(page["next_anchor"], two);
    let empty = path_page(page["next_anchor"].as_str().unwrap());
    assert_eq!(empty["examined"], 1);
    assert!(empty["rows"].as_array().unwrap().is_empty());
    assert_eq!(empty["next_anchor"], one);
    let end = path_page(empty["next_anchor"].as_str().unwrap());
    assert_eq!(end["rows"][0], paths["history"]["rows"][1]);
    assert!(end["next_anchor"].is_null());

    let effective = cli(
        &dir,
        &[
            "project",
            "snapshot",
            "history",
            "--content",
            "--limit",
            "1",
        ],
    );
    assert_eq!(effective["history"]["total"], 2);
    assert_eq!(effective["history"]["rows"].as_array().unwrap().len(), 1);
    assert_eq!(effective["history"]["rows"][0]["snapshot"], three);

    fs::rename(&lib_dir, root.join("lib-away")).unwrap();
    assert!(
        project
            .query_snapshot_history(
                &"main".parse().unwrap(),
                None,
                ProjectHistoryFilter::Path(&"lib/f".parse().unwrap()),
                10
            )
            .is_err()
    );
    let pins = project
        .query_snapshot_history(
            &"main".parse().unwrap(),
            None,
            ProjectHistoryFilter::Component {
                selector: "lib",
                content_only: false,
            },
            10,
        )
        .unwrap();
    assert_eq!(pins.total, 2); // metadata-only history does not require a live working copy
}

#[cfg(unix)]
#[test]
fn project_release_plan_binds_all_services_to_one_successful_exact_snapshot() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let repo = Repository::initialize(&directory(root, "source")).unwrap();
    let definition = "schema=1
name='site'
[[tasks]]
name='api'
argv=['/bin/sh','-c','cat app/f > api.txt']
inputs=['app/f']
outputs=['api.txt']
[[tasks]]
name='web'
argv=['/bin/sh','-c','cat app/f > index.html']
inputs=['app/f']
outputs=['index.html']
";
    fs::write(repo.info().root.join("pipeline.toml"), definition).unwrap();
    repo.stage_files(vec!["pipeline.toml".parse().unwrap()])
        .unwrap();
    let old = native(&repo, b"exact-source");
    let dir = directory(root, "project");
    let p = Project::initialize(&dir, "site").unwrap();
    add(&p, &repo, "app");
    let first = cli(&dir, &["project", "snapshot", "create"]);
    let exact = first["snapshot"]["id"].as_str().unwrap();
    let built = cli(
        &dir,
        &[
            "pipeline",
            "run",
            "pipeline.toml",
            "--snapshot",
            exact,
            "--component",
            "app",
            "--trusted-host",
        ],
    );
    let run = built["run"]["id"].as_str().unwrap();
    let service_spec = root.join("release.toml");
    let spec = service_spec.to_str().unwrap();

    let api = "[[services]]\nname='api'\ntask='api'\n";
    let web = "[[services]]\nname='web'\ntask='web'\nrequires=['api']\n";
    let header = "schema=1\nmigration='none'\n";
    fs::write(&service_spec, format!("{header}{web}{api}")).unwrap();
    let args = [
        "project",
        "release-plan",
        spec,
        "--snapshot",
        exact,
        "--run",
        run,
    ];
    let plan = cli(&dir, &args);
    let evidence = &plan["plan"]["evidence"];
    assert_eq!(plan["deployed"], false);
    assert_eq!(evidence["snapshot"], exact);
    assert_eq!(evidence["run"], run);
    assert_eq!(evidence["services"][0]["name"], "api");
    assert_eq!(evidence["services"][1]["name"], "web");
    assert_ne!(
        evidence["services"][0]["artifact"],
        evidence["services"][1]["artifact"]
    );
    fs::write(&service_spec, format!("{header}{api}{web}")).unwrap();
    assert_eq!(cli(&dir, &args), plan);

    let refuse = |args: &[&str], expected: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(&dir)
            .args(args)
            .output()
            .unwrap();
        assert!(!out.status.success(), "{args:?}");
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(error.contains(expected), "{error}");
    };
    fs::write(
        &service_spec,
        format!("{header}{api}requires=['web']\n{web}"),
    )
    .unwrap();
    refuse(&args, "dependencies contain a cycle");
    #[cfg(feature = "backend")]
    {
        let backend = format!(
            "[services.backend]\nschema=1\nimage='fixture/app@sha256:{}'\nargv=['serve']\ncontainer_port=8080\nhealth='/ready'\n",
            "a".repeat(64)
        );
        fs::write(&service_spec, format!("{header}{api}{backend}{web}")).unwrap();
        let dynamic = cli(&dir, &args);
        assert_ne!(dynamic["plan"]["id"], plan["plan"]["id"]);
        assert_eq!(dynamic["plan"]["evidence"]["snapshot"], exact);
        assert_eq!(
            dynamic["plan"]["evidence"]["services"][0]["backend"]["health"],
            "/ready"
        );
        assert_eq!(
            dynamic["plan"]["evidence"]["services"][0]["artifact"],
            evidence["services"][0]["artifact"]
        );
        let changed = backend.replace("8080", "8081");
        fs::write(&service_spec, format!("{header}{api}{changed}{web}")).unwrap();
        let replanned = cli(&dir, &args);
        assert_ne!(replanned["plan"]["id"], dynamic["plan"]["id"]);
        let rollout = cli(
            &dir,
            &[
                "project",
                "rollout",
                "init",
                "no-downgrade",
                "--port",
                "49152",
            ],
        );
        assert!(rollout["rollout"]["desired"].is_null());
        refuse(
            &[
                "project",
                "rollout",
                "promote",
                "no-downgrade",
                spec,
                "--snapshot",
                exact,
                "--run",
                run,
            ],
            "static Project rollout cannot activate a backend",
        );
        assert!(
            cli(&dir, &["project", "rollout", "status", "no-downgrade"])["rollout"]["desired"]
                .is_null()
        );
        let backend_site = cli(
            &dir,
            &[
                "project",
                "rollout",
                "init-backend",
                "runtime",
                "--port",
                "49153",
            ],
        );
        assert_eq!(backend_site["rollout"]["backend"], true);
        let promote = [
            "project",
            "rollout",
            "promote",
            "runtime",
            spec,
            "--snapshot",
            exact,
            "--run",
            run,
        ];
        let mixed = cli(&dir, &promote);
        assert_eq!(mixed["generation"]["release"], replanned["plan"]["id"]);
        assert!(mixed["generation"]["previous"].is_null());
        let mixed_id = &mixed["generation"]["id"];
        let staged = cli(&dir, &["project", "rollout", "status", "runtime"]);
        assert_eq!(&staged["rollout"]["desired"], mixed_id);
        assert!(staged["rollout"]["serving"].is_null());

        let mut replace = promote.to_vec();
        replace.extend(["--expect", mixed_id.as_str().unwrap()]);
        fs::write(&service_spec, format!("{header}{api}{web}")).unwrap();
        refuse(&replace, "requires at least one backend service");
        assert_eq!(
            &cli(&dir, &["project", "rollout", "status", "runtime"])["rollout"]["desired"],
            mixed_id
        );
        fs::write(
            &service_spec,
            format!("{header}{api}{backend}{web}{changed}"),
        )
        .unwrap();
        let all_backend = cli(&dir, &args);
        refuse(&promote, "desired generation changed");
        let assigned = cli(&dir, &replace);
        assert_eq!(assigned["generation"]["release"], all_backend["plan"]["id"]);
        assert_eq!(&assigned["generation"]["previous"], mixed_id);
        assert_ne!(&assigned["generation"]["id"], mixed_id);
        let accepted = cli(&dir, &["project", "rollout", "status", "runtime"]);
        assert_eq!(accepted["rollout"]["desired"], assigned["generation"]["id"]);
        assert!(accepted["rollout"]["serving"].is_null());
        refuse(
            &["project", "rollout", "serve", "runtime", "--requests", "0"],
            "explicit trusted Docker",
        );
        refuse(
            &[
                "project",
                "rollout",
                "serve-backend",
                "runtime",
                "--requests",
                "0",
            ],
            "explicit --trusted-docker",
        );
        let invalid = backend.replace("/ready", "//external/");
        fs::write(&service_spec, format!("{header}{api}{invalid}{web}")).unwrap();
        refuse(&args, "portable");
    }
    fs::write(&service_spec, format!("{header}{api}{web}")).unwrap();
    let mut successor = repo
        .inspect_revision(&Revision::Commit(old))
        .unwrap()
        .commit;
    successor.parents = vec![old];
    successor.message = b"equivalent bytes, separate history".to_vec();
    let next = repo
        .pool()
        .put_metadata(&MetadataObject::Commit(successor))
        .unwrap();
    repo.compare_and_set_branch(&"main".parse().unwrap(), Some(old), next)
        .unwrap();
    let second = cli(&dir, &["project", "snapshot", "create", "--pin", "app=@"]);
    let other = second["snapshot"]["id"].as_str().unwrap();
    assert_eq!(second["snapshot"]["content"], first["snapshot"]["content"]);
    assert_ne!(other, exact);
    refuse(
        &[
            "project",
            "release-plan",
            spec,
            "--snapshot",
            other,
            "--run",
            run,
        ],
        "exact published Snapshot",
    );
    assert_eq!(cli(&dir, &args), plan);

    let focused = cli(
        &dir,
        &[
            "pipeline",
            "run",
            "pipeline.toml",
            "--snapshot",
            other,
            "--component",
            "app",
            "--trusted-host",
            "--focus-from",
            exact,
        ],
    );
    let focused_run = focused["run"]["id"].as_str().unwrap();
    assert_eq!(focused["run"]["state"], "succeeded");
    assert_eq!(focused["run"]["full_coverage"], false);
    refuse(
        &[
            "project",
            "release-plan",
            spec,
            "--snapshot",
            other,
            "--run",
            focused_run,
        ],
        "successful full Run",
    );

    let manual_header = "schema=1\nmigration='manual'\n";
    fs::write(&service_spec, format!("{manual_header}{web}{api}")).unwrap();
    let manual = cli(&dir, &args);
    assert_eq!(manual["plan"]["evidence"]["migration"], "manual");
    assert_ne!(manual["plan"]["id"], plan["plan"]["id"]);
    fs::write(&service_spec, format!("{header}{api}{web}")).unwrap();

    let store = ravel::run_store::RunStore::open(&dir.join(".ravel-project"), false).unwrap();
    let artifacts = store.run_artifacts(run.parse().unwrap()).unwrap();
    let native_blob = &artifacts[0].1.entries[0].blob;
    let loose = store
        .root()
        .join("artifact-pool")
        .join("objects")
        .join(&native_blob[..2])
        .join(&native_blob[2..]);
    let mut packed = fs::read(&loose).unwrap();
    *packed.last_mut().unwrap() ^= 1;
    fs::write(loose, packed).unwrap();
    refuse(&args, "object identity");
}

#[test]
fn project_doctor_checks_restored_history_bytes_and_exact_retention() {
    let tmp = tempfile::tempdir().unwrap();
    let source = Repository::initialize(&directory(tmp.path(), "repo")).unwrap();
    let first = native(&source, b"first-v1");
    let dir = directory(tmp.path(), "project");
    let p = Project::initialize(&dir, "diagnostics").unwrap();
    add(&p, &source, "app");
    cli(&dir, &["project", "snapshot", "create"]);
    native(&source, b"second-v2");
    let expected = cli(&dir, &["project", "snapshot", "create", "--pin", "app=@"]);
    let snapshot = expected["snapshot"]["id"].as_str().unwrap();
    let bundle = tmp.path().join("selection.ravel");
    p.write_snapshot_bundle(&"main".parse().unwrap(), &bundle)
        .unwrap();
    fs::rename(&source.info().root, tmp.path().join("original-away")).unwrap();
    let restored = tmp.path().join("restore");
    ravel::project_exchange::restore_snapshot_bundle(
        &bundle,
        &restored,
        &"restored".parse().unwrap(),
    )
    .unwrap();
    let args = ["project", "doctor", "restored"];
    let quick = cli(&restored, &args);
    assert_eq!(quick["verification"]["snapshot"], snapshot);
    assert_eq!(quick["verification"]["snapshots"], 2);
    assert_eq!(quick["verification"]["pins"], 2);
    assert_eq!(quick["verification"]["repositories"], 1);
    assert_eq!(quick["verification"]["objects"]["blobs"], 2);
    let deep = ["project", "doctor", "restored", "--deep"];
    assert_eq!(cli(&restored, &deep)["verification"]["deep"], true);

    let db_path = restored
        .join(".ravel-project")
        .join("repositories")
        .join(source.info().id.to_string())
        .join(".ravel");
    let blob = ravel::object::blob_id(b"first-v1").to_string();
    let stored = db_path
        .join("pool")
        .join("objects")
        .join(&blob[..2])
        .join(&blob[2..]);
    let original = fs::read(&stored).unwrap();
    let mut altered = original.clone();
    *altered.last_mut().unwrap() ^= 1;
    fs::write(&stored, altered).unwrap();
    let refusal = |args: &[&str], text: &str| {
        let output = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(&restored)
            .args(args)
            .output()
            .unwrap();
        assert!(!output.status.success(), "{args:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(text), "{stderr}");
    };
    assert_eq!(cli(&restored, &args), quick);
    refusal(&deep, "object identity");
    fs::write(&stored, original).unwrap();
    let conn = rusqlite::Connection::open(db_path.join("state.sqlite")).unwrap();
    let first_bytes = first.to_string();
    assert_eq!(
        conn.execute(
            "DELETE FROM project_pins WHERE lower(hex(commit_id))=?1",
            [&first_bytes]
        )
        .unwrap(),
        1
    );
    refusal(&args, "missing or different Project pin retention");
}

#[cfg(unix)]
#[test]
fn coherent_project_rollout_restarts_preserves_all_mounts_and_rolls_back() {
    use std::{
        io::{Read, Write},
        net::{TcpListener, TcpStream},
        process::{Child, Stdio},
        time::Duration,
    };
    struct Server(Child);
    impl Drop for Server {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let repo = Repository::initialize(&directory(root, "source")).unwrap();
    // Each artifact must have its own root index. Task output snapshots are
    // independent, so use exact same path with different content in sequence.
    let config = "schema=1\nname='rollout'\n[[tasks]]\nname='api'\nargv=['/bin/sh','-c','printf api: > index.html; cat app/f >> index.html']\noutputs=['index.html']\n[[tasks]]\nname='web'\nneeds=['api']\nargv=['/bin/sh','-c','printf web: > index.html; cat app/f >> index.html']\noutputs=['index.html']\n";
    fs::write(repo.info().root.join("pipeline.toml"), config).unwrap();
    repo.stage_files(vec!["pipeline.toml".parse().unwrap()])
        .unwrap();
    native(&repo, b"generation-one");
    let dir = directory(root, "project");
    let project = Project::initialize(&dir, "rollout").unwrap();
    add(&project, &repo, "app");
    let old = cli(&dir, &["project", "snapshot", "create"]);
    let old = old["snapshot"]["id"].as_str().unwrap();
    let build = |snapshot: &str| {
        let value = cli(
            &dir,
            &[
                "pipeline",
                "run",
                "pipeline.toml",
                "--snapshot",
                snapshot,
                "--component",
                "app",
                "--trusted-host",
            ],
        );
        value["run"]["id"].as_str().unwrap().to_owned()
    };
    let first_run = build(old);
    let specification = root.join("release.toml");
    fs::write(&specification, "schema=1\nmigration='none'\n[[services]]\nname='api'\ntask='api'\n[[services]]\nname='web'\ntask='web'\nrequires=['api']\n").unwrap();
    let specification = specification.to_str().unwrap();
    let socket = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = socket.local_addr().unwrap().port().to_string();
    drop(socket);
    cli(
        &dir,
        &["project", "rollout", "init", "demo", "--port", &port],
    );
    let promote = |snapshot: &str, run: &str, expect: Option<&str>| {
        let mut args = vec![
            "project",
            "rollout",
            "promote",
            "demo",
            specification,
            "--snapshot",
            snapshot,
            "--run",
            run,
        ];
        if let Some(value) = expect {
            args.extend(["--expect", value]);
        }
        let result = cli(&dir, &args);
        result["generation"]["id"].as_str().unwrap().to_owned()
    };
    let first = promote(old, &first_run, None);
    let spawn = || {
        Server(
            Command::new(env!("CARGO_BIN_EXE_ravel"))
                .arg("--at")
                .arg(&dir)
                .args(["project", "rollout", "serve", "demo"])
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
        )
    };
    let wait = |desired: &str, active: &str, problem: bool| {
        for _ in 0..100 {
            let state = cli(&dir, &["project", "rollout", "status", "demo"]);
            let row = &state["rollout"];
            if row["desired"] == desired
                && row["serving"] == active
                && row["problem"].is_string() == problem
            {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!(
            "Project rollout did not reach desired {desired}, serving {active}, problem {problem}"
        );
    };
    let body = |mount: &str| {
        let mut connection = TcpStream::connect(format!("127.0.0.1:{port}")).unwrap();
        connection
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        write!(
            connection,
            "GET /{mount}/index.html HTTP/1.1\r\nHost: localhost\r\n\r\n"
        )
        .unwrap();
        let mut bytes = String::new();
        connection.read_to_string(&mut bytes).unwrap();
        assert!(bytes.starts_with("HTTP/1.1 200"), "{bytes}");
        bytes.split_once("\r\n\r\n").unwrap().1.to_owned()
    };
    let running = spawn();
    wait(&first, &first, false);
    assert_eq!(body("api"), "api:generation-one");
    assert_eq!(body("web"), "web:generation-one");
    drop(running);

    native(&repo, b"generation-two");
    let next = cli(&dir, &["project", "snapshot", "create", "--pin", "app=@"]);
    let next = next["snapshot"]["id"].as_str().unwrap();
    let next_run = build(next);
    let bad = promote(next, &next_run, Some(&first));
    let store = ravel::run_store::RunStore::open(&dir.join(".ravel-project"), false).unwrap();
    let web = store
        .run_artifacts(next_run.parse().unwrap())
        .unwrap()
        .into_iter()
        .find(|(task, _)| task == "web")
        .unwrap()
        .1;
    let blob = &web.entries[0].blob;
    let file = store
        .root()
        .join("artifact-pool")
        .join("objects")
        .join(&blob[..2])
        .join(&blob[2..]);
    let intact = fs::read(&file).unwrap();
    let mut corrupt = intact.clone();
    *corrupt.last_mut().unwrap() ^= 1;
    fs::write(&file, corrupt).unwrap();
    let running = spawn();
    wait(&bad, &first, true);
    assert_eq!(body("api"), "api:generation-one");
    assert_eq!(body("web"), "web:generation-one");
    let stale = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(&dir)
        .args([
            "project", "rollout", "rollback", "demo", "--expect", &first, "--to", &first,
        ])
        .output()
        .unwrap();
    assert!(!stale.status.success());
    assert!(String::from_utf8_lossy(&stale.stderr).contains("desired generation changed"));

    let rejected_retry = |expect: &str| {
        let result = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(&dir)
            .args(["project", "rollout", "retry", "demo", "--expect", expect])
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("exact desired generation"));
    };
    let request_retry = |expect: &str| {
        let state = cli(
            &dir,
            &["project", "rollout", "retry", "demo", "--expect", expect],
        );
        assert_eq!(state["rollout"]["desired"], expect);
        assert_eq!(state["rollout"]["serving"], first.as_str());
        assert!(state["rollout"]["problem"].is_null());
    };
    rejected_retry(&first);
    request_retry(&bad);
    wait(&bad, &first, true);
    assert_eq!(body("api"), "api:generation-one");
    assert_eq!(body("web"), "web:generation-one");

    fs::write(&file, intact).unwrap();
    request_retry(&bad);
    wait(&bad, &bad, false);
    assert_eq!(body("api"), "api:generation-two");
    assert_eq!(body("web"), "web:generation-two");
    rejected_retry(&bad);
    let rollback = cli(
        &dir,
        &[
            "project", "rollout", "rollback", "demo", "--expect", &bad, "--to", &first,
        ],
    );
    let rollback = rollback["generation"]["id"].as_str().unwrap();
    wait(rollback, rollback, false);
    assert_eq!(body("api"), "api:generation-one");
    assert_eq!(body("web"), "web:generation-one");
    drop(running);
}

#[cfg(unix)]
#[test]
fn project_bisect_selects_exact_multirepo_probe_and_preserves_flaky_evidence() {
    let tmp = tempfile::tempdir().unwrap();
    let app = Repository::initialize(&directory(tmp.path(), "app")).unwrap();
    let dep = Repository::initialize(&directory(tmp.path(), "dep")).unwrap();
    let switch = tmp.path().join("fixture-flake");
    let config = format!(
        "schema=1\nname='regression'\n[[tasks]]\nname='check'\nargv=['/bin/sh','-c','test -f \"$TEST_OVERRIDE\" || grep -qx good app/f']\ninputs=['app/f']\n[tasks.environment]\nTEST_OVERRIDE={:?}\n",
        switch.to_str().unwrap()
    );
    fs::write(app.info().root.join("pipeline.toml"), &config).unwrap();
    app.stage_files(vec!["pipeline.toml".parse().unwrap()])
        .unwrap();
    native(&app, b"good\n");
    native(&dep, b"dependency v1");
    let dir = directory(tmp.path(), "project");
    let project = Project::initialize(&dir, "regression").unwrap();
    add(&project, &app, "app");
    add(&project, &dep, "dep");
    let components = cli(&dir, &["project", "component", "list"]);
    let app_component = project
        .manifest()
        .unwrap()
        .manifest
        .components
        .into_iter()
        .find(|p| p.name == "app")
        .unwrap()
        .id
        .to_string();
    assert!(!components.is_null());
    let create = |pin: Option<&str>| {
        let mut args = vec!["project", "snapshot", "create"];
        if let Some(pin) = pin {
            args.extend(["--pin", pin]);
        }
        cli(&dir, &args)["snapshot"]["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let first = create(None);
    native(&dep, b"dependency v2");
    let second = create(Some("dep=@"));
    native(&app, b"regression\n");
    let third = create(Some("app=@"));
    native(&dep, b"dependency v3");
    let fourth = create(Some("dep=@"));
    let run = |snapshot: &str, focus: Option<&str>, success: bool| {
        let mut args = vec![
            "pipeline",
            "run",
            "pipeline.toml",
            "--snapshot",
            snapshot,
            "--component",
            "app",
            "--trusted-host",
        ];
        if let Some(base) = focus {
            args.extend(["--focus-from", base]);
        }
        let out = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--json")
            .arg("--at")
            .arg(&dir)
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.success(), success, "{out:?}");
        let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        json["run"]["id"].as_str().unwrap().to_owned()
    };
    let good = run(&first, None, true);
    let bad = run(&fourth, None, false);
    let report = |cases: &[&str]| {
        let mut args = vec![
            "project", "bisect", "--good", &first, "--bad", &fourth, "--task", "check",
        ];
        for id in cases {
            args.extend(["--run", id]);
        }
        cli(&dir, &args)["bisect"].clone()
    };
    let pending = report(&[&good, &bad]);
    assert_eq!(pending["status"], "probe_needed");
    assert_eq!(pending["next"], second);
    let probe = |provider: &str, prior: &[&str]| {
        let mut args = vec![
            "project",
            "bisect",
            "--good",
            &first,
            "--bad",
            &fourth,
            "--task",
            "check",
            "--probe",
            provider,
            "--component",
            "app",
            "--pipeline",
            "pipeline.toml",
            "--probe-budget",
            "1",
        ];
        for id in prior {
            args.extend(["--run", id]);
        }
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--json")
            .arg("--at")
            .arg(&dir)
            .args(args)
            .output()
            .unwrap()
    };
    let wrong = probe("docker", &[&good, &bad]);
    assert!(!wrong.status.success(), "{wrong:?}");
    assert!(String::from_utf8_lossy(&wrong.stderr).contains("provider must match"));
    let once = probe("trusted-host", &[&good, &bad]);
    assert!(once.status.success(), "{once:?}");
    let once: serde_json::Value = serde_json::from_slice(&once.stdout).unwrap();
    assert_eq!(once["probes"]["stop"], "budget_reached");
    assert_eq!(once["bisect"]["next"], third);
    let middle_good = once["probes"]["runs"][0].as_str().unwrap();
    let resumed = probe("trusted-host", &[&good, &bad, middle_good]);
    assert!(resumed.status.success(), "{resumed:?}");
    let resumed: serde_json::Value = serde_json::from_slice(&resumed.stdout).unwrap();
    let first_bad = resumed["probes"]["runs"][0].as_str().unwrap();
    assert_eq!(resumed["probes"]["stop"], "no_next_probe");
    assert_eq!(resumed["bisect"]["status"], "adjacent_observed_boundary");
    assert_eq!(resumed["bisect"]["latest_good"], second);
    assert_eq!(resumed["bisect"]["earliest_bad"], third);
    assert_eq!(
        project.snapshot_ref(&"main".parse().unwrap()).unwrap(),
        Some(fourth.parse().unwrap())
    );
    let focused = run(&second, Some(&first), true);
    let pending = report(&[&good, &bad, &focused]);
    assert_eq!(pending["status"], "probe_needed");
    assert_eq!(pending["next"], third);
    assert_eq!(pending["observations"][1]["inconclusive"][0], focused);
    let result = report(&[&good, &bad, middle_good, first_bad]);
    assert_eq!(result["status"], "adjacent_observed_boundary");
    assert_eq!(result["latest_good"], second);
    assert_eq!(result["earliest_bad"], third);
    assert_eq!(
        result["changed_components"],
        serde_json::json!([app_component])
    );
    assert!(result.get("manifest_change").is_none());
    // A different committed config at the midpoint must not start a Run even
    // when the original config is restored and used at both endpoints.
    cli(
        &dir,
        &[
            "project",
            "snapshot",
            "fork",
            "config-change",
            "--from",
            &first,
        ],
    );
    for text in [format!("{config}\n# changed fingerprints\n"), config] {
        fs::write(app.info().root.join("pipeline.toml"), text).unwrap();
        app.stage_files(vec!["pipeline.toml".parse().unwrap()])
            .unwrap();
        native(&app, b"regression\n");
        cli(
            &dir,
            &[
                "project",
                "snapshot",
                "create",
                "--ref",
                "config-change",
                "--pin",
                "app=@",
            ],
        );
    }
    let changed_bad = project
        .snapshot_ref(&"config-change".parse().unwrap())
        .unwrap()
        .unwrap()
        .to_string();
    let changed_run = run(&changed_bad, None, false);
    let before = cli(&dir, &["pipeline", "list", "--project"]);
    let mismatch = cli(
        &dir,
        &[
            "project",
            "bisect",
            "--good",
            &first,
            "--bad",
            &changed_bad,
            "--task",
            "check",
            "--run",
            &good,
            "--run",
            &changed_run,
            "--probe",
            "trusted-host",
            "--component",
            "app",
            "--pipeline",
            "pipeline.toml",
        ],
    );
    assert_eq!(mismatch["probes"]["stop"], "pipeline_changed");
    assert_eq!(mismatch["probes"]["runs"], serde_json::json!([]));
    assert_eq!(cli(&dir, &["pipeline", "list", "--project"]), before);
    fs::write(switch, b"alternate local condition").unwrap();
    let passed_again = run(&third, None, true);
    let flaky = report(&[&good, &bad, middle_good, first_bad, &passed_again]);
    assert_eq!(flaky["status"], "flaky");
    assert!(flaky["next"].is_null());
}

#[cfg(windows)]
#[test]
fn project_bisect_refuses_unqualified_probe_execution_on_windows() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    Project::initialize(root, "unsupported-probe").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(root)
        .args([
            "--json",
            "project",
            "bisect",
            "--good",
            "main",
            "--bad",
            "main",
            "--task",
            "check",
            "--run",
            "a9ed078b-2522-4f69-8fe2-b9ac41c7cf31",
            "--probe",
            "trusted-host",
            "--component",
            "app",
            "--pipeline",
            "ci.toml",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success(), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("not qualified on this platform"));
    assert!(!root.join(".ravel-project/runtime").exists());
}

#[test]
fn project_sparse_export_uses_pinned_dependencies_and_never_reads_omitted_bindings() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let app_dir = directory(root, "app");
    let library_dir = directory(root, "library");
    let other_dir = directory(root, "other");
    let app = Repository::initialize(&app_dir).unwrap();
    let library = Repository::initialize(&library_dir).unwrap();
    let other = Repository::initialize(&other_dir).unwrap();
    native(&app, b"pinned app");
    native(&library, b"pinned library");
    native(&other, b"omitted");
    let dir = directory(root, "project");
    let p = Project::initialize(&dir, "sparse").unwrap();
    let include = |repo: &Repository, name: &str, mount: &str, dependencies: Vec<String>| {
        p.add_component(
            repo,
            ComponentSpec {
                name: name.into(),
                mount: mount.into(),
                role: "source".into(),
                requires: dependencies,
            },
        )
        .unwrap()
    };
    let core = include(&library, "core", "libraries/core", vec![]);
    let ui = include(&app, "ui", "apps/ui", vec!["core".into()]);
    include(&other, "omitted", "elsewhere", vec![]);
    let frozen = cli(&dir, &["project", "snapshot", "create"]);
    let snapshot = frozen["snapshot"]["id"].as_str().unwrap();
    cli(
        &dir,
        &[
            "project",
            "workspace",
            "create",
            "selected",
            "--from",
            snapshot,
        ],
    );
    p.remove_component("ui").unwrap();
    p.remove_component("core").unwrap();
    fs::rename(&other_dir, root.join("omitted-away")).unwrap();
    fs::rename(&library_dir, root.join("library-away")).unwrap();
    fs::write(app_dir.join("f"), b"not staged").unwrap();
    let only = root.join("only-ui");
    let selected = cli(
        &dir,
        &[
            "project",
            "workspace",
            "materialize",
            "selected",
            "--into",
            only.to_str().unwrap(),
            "--component",
            "ui",
        ],
    );
    let view = &selected["sparse_export"];
    assert_eq!(view["snapshot"], snapshot);
    assert_eq!(view["source_content"], frozen["snapshot"]["content"]);
    assert_eq!(view["components"][0]["id"], ui.id.to_string());
    assert_eq!(view["files"], 1);
    assert_eq!(fs::read(only.join("apps/ui/f")).unwrap(), b"pinned app");
    assert!(!only.join("libraries").exists());
    assert!(!only.join("elsewhere").exists());

    let with = root.join("with-dependencies");
    let id = ui.id.to_string();
    let args = [
        "project",
        "workspace",
        "materialize",
        "selected",
        "--into",
        with.to_str().unwrap(),
        "--component",
        &id,
        "--include-dependencies",
    ];
    let missing = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(&dir)
        .args(args)
        .output()
        .unwrap();
    assert!(!missing.status.success());
    assert!(!with.exists());
    fs::rename(root.join("library-away"), &library_dir).unwrap();
    let selected = cli(&dir, &args);
    let components = selected["sparse_export"]["components"].as_array().unwrap();
    assert_eq!(components.len(), 2);
    assert_eq!(components[0]["id"], ui.id.to_string());
    assert_eq!(components[1]["id"], core.id.to_string());
    assert_eq!(
        fs::read(with.join("libraries/core/f")).unwrap(),
        b"pinned library"
    );
    assert_eq!(fs::read(with.join("apps/ui/f")).unwrap(), b"pinned app");
    assert!(!with.join("elsewhere").exists());
}

#[test]
fn project_ref_archive_restores_divergent_refs_and_shared_closure_offline() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let app_path = directory(root, "physical-app");
    let lib_path = directory(root, "physical-lib");
    let source = directory(root, "source-project");
    let app = Repository::initialize(&app_path).unwrap();
    let lib = Repository::initialize(&lib_path).unwrap();
    let p = Project::initialize(&source, "branched").unwrap();
    let mut bytes = vec![b'a'; 512 << 10];
    native(&app, &bytes);
    add(&p, &app, "app");
    let first = cli(&source, &["project", "snapshot", "create"])["snapshot"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    for name in ["release/one", "review"] {
        p.fork_snapshot(&name.parse().unwrap(), &first.parse().unwrap())
            .unwrap();
    }
    // Make the snapshots diverge even though their component commits share whole history.
    bytes[0] = b'b';
    native(&app, &bytes);
    let main = cli(
        &source,
        &["project", "snapshot", "create", "--pin", "app=@"],
    )["snapshot"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let main_manifest = p.manifest().unwrap().id;
    let lib_commit = native(&lib, b"review only");
    add(&p, &lib, "lib");
    bytes[0] = b'c';
    native(&app, &bytes);
    let review = cli(
        &source,
        &[
            "project", "snapshot", "create", "--ref", "review", "--pin", "app=@", "--pin", "lib=@",
        ],
    )["snapshot"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    p.prepare_snapshot(&"unpublished".parse().unwrap(), None, &BTreeMap::new())
        .unwrap();
    fs::write(app_path.join("f"), b"discard dirty copy").unwrap();

    let archive = root.join("refs.ravel");
    let result = cli(
        &source,
        &[
            "project",
            "bundle-refs",
            "--into",
            archive.to_str().unwrap(),
        ],
    );
    let report = &result["exchange"];
    assert_eq!(
        report["refs"],
        serde_json::json!({"main":main,"release/one":first,"review":review})
    );
    assert_eq!(report["primary_ref"], "main");
    assert_eq!(report["snapshot"], main);
    assert_eq!(report["snapshots"], 3);
    assert_eq!(report["repositories"], 2);
    assert_eq!(report["objects"], 12);
    let repeat = root.join("refs-repeat.ravel");
    cli(
        &source,
        &["project", "bundle-refs", "--into", repeat.to_str().unwrap()],
    );
    assert_eq!(fs::read(&archive).unwrap(), fs::read(repeat).unwrap());
    let absent = root.join("absent");
    assert!(
        p.write_ref_bundle(&"unpublished".parse().unwrap(), &absent)
            .is_err()
    );
    assert!(!absent.exists());
    let mut individual_bytes = 0;
    for (n, name) in ["main", "release/one", "review"].into_iter().enumerate() {
        let archive = root.join(format!("single-{n}.ravel"));
        p.write_snapshot_bundle(&name.parse().unwrap(), &archive)
            .unwrap();
        individual_bytes += fs::metadata(archive).unwrap().len();
    }
    let combined_bytes = fs::metadata(&archive).unwrap().len();
    eprintln!("three-ref fixture: separate={individual_bytes} union={combined_bytes}");
    assert!(combined_bytes * 4 < individual_bytes * 3);
    for path in [&source, &app_path, &lib_path] {
        fs::rename(path, path.with_extension("offline")).unwrap();
    }
    let scratch = directory(root, "scratch");
    assert_eq!(
        cli(
            root,
            &[
                "project",
                "verify-bundle-refs",
                archive.to_str().unwrap(),
                "--scratch",
                scratch.to_str().unwrap()
            ]
        ),
        result
    );
    assert_eq!(fs::read_dir(&scratch).unwrap().count(), 0);
    assert!(
        ravel::project_exchange::restore_snapshot_bundle(
            &archive,
            &absent,
            &"main".parse().unwrap()
        )
        .is_err()
    );
    assert!(!absent.exists());
    let dest = root.join("recovered");
    assert_eq!(
        cli(
            root,
            &[
                "project",
                "restore-refs",
                archive.to_str().unwrap(),
                "--into",
                dest.to_str().unwrap()
            ]
        ),
        result
    );
    let restored = Project::open(&dest).unwrap();
    assert_eq!(restored.info().id, p.info().id);
    assert_eq!(restored.manifest().unwrap().id, main_manifest);
    assert!(restored.snapshot_intents(10).unwrap().is_empty());
    assert_eq!(
        restored
            .verify_snapshot(&"review".parse().unwrap(), true)
            .unwrap()
            .snapshots,
        2
    );
    let review = restored
        .resolve_snapshot(&"review".parse().unwrap())
        .unwrap();
    assert_eq!(review.parents, vec![first.parse().unwrap()]);
    assert!(review.pins.iter().any(|pin| pin.commit == lib_commit));

    let verified = cli(&dest, &["project", "doctor", "--all-refs", "--deep"]);
    assert_eq!(verified["verification"]["refs"], report["refs"]);
    assert_eq!(verified["verification"]["snapshots"], 3);
    assert_eq!(verified["verification"]["repositories"], 2);
    assert_eq!(verified["verification"]["pins"], 4);
    let lib_blob = ravel::object::blob_id(b"review only").to_string();
    let blob_file = dest
        .join(".ravel-project/repositories")
        .join(lib.info().id.to_string())
        .join(".ravel/pool/objects")
        .join(&lib_blob[..2])
        .join(&lib_blob[2..]);
    let pristine = fs::read(&blob_file).unwrap();
    let mut corrupt = pristine.clone();
    *corrupt.last_mut().unwrap() ^= 1;
    fs::write(&blob_file, corrupt).unwrap();
    let _ = cli(&dest, &["project", "doctor", "main", "--deep"]);
    let _ = cli(&dest, &["project", "doctor", "--all-refs"]);
    let failure = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(&dest)
        .args(["project", "doctor", "--all-refs", "--deep"])
        .output()
        .unwrap();
    assert!(!failure.status.success(), "{failure:?}");
    assert!(String::from_utf8_lossy(&failure.stderr).contains(&lib_blob));
    fs::write(blob_file, pristine).unwrap();
    assert_eq!(
        cli(&dest, &["project", "doctor", "--all-refs", "--deep"]),
        verified
    );

    let verify_archive = root.join("broken.ravel");
    let mut broken = fs::read(&archive).unwrap();
    let last = broken.len() - 1;
    broken[last] ^= 1;
    fs::write(&verify_archive, broken).unwrap();
    assert!(
        ravel::backup_verify::verify_project_ref_archive(&verify_archive, Some(&scratch)).is_err()
    );
    assert_eq!(fs::read_dir(&scratch).unwrap().count(), 0);
    assert!(ravel::project_exchange::restore_ref_bundle(&verify_archive, &absent).is_err());
    assert!(Project::open(&absent).is_err());
    assert!(ravel::project_exchange::restore_ref_bundle(&archive, &dest).is_err());
}

#[test]
fn exact_project_backup_delta_reconstructs_and_restores_new_refs_without_source() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let app_path = directory(root, "large-app");
    let source = directory(root, "delta-project");
    let lib_path = directory(root, "retained-library");
    let app = Repository::initialize(&app_path).unwrap();
    let project = Project::initialize(&source, "delta").unwrap();
    let lib = Repository::initialize(&lib_path).unwrap();
    native(&lib, b"library is unchanged across both backup revisions");
    add(&project, &app, "app");
    add(&project, &lib, "lib");
    let author = Identity {
        name: b"Backup tester".to_vec(),
        email: b"backups@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let mut paths = Vec::new();
    for n in 0..8 {
        let name = format!("stable-{n}");
        fs::write(app_path.join(&name), vec![n; 128 << 10]).unwrap();
        paths.push(name.parse().unwrap());
    }
    fs::write(app_path.join("notes"), b"first").unwrap();
    paths.push("notes".parse().unwrap());
    app.stage_files(paths).unwrap();
    app.commit_staged(
        &"main".parse().unwrap(),
        author.clone(),
        b"first source version".to_vec(),
    )
    .unwrap();
    let first = cli(&source, &["project", "snapshot", "create"])["snapshot"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let main = "main".parse().unwrap();
    let base = root.join("base.ravel");
    let base_compact = root.join("base-compact.ravel");
    let base_receipt = project.write_ref_bundle(&main, &base).unwrap();
    let base_packed = project
        .write_ref_bundle_compact(&main, &base_compact)
        .unwrap();
    assert_eq!(
        serde_json::to_value(base_receipt).unwrap(),
        serde_json::to_value(base_packed).unwrap()
    );
    assert!(fs::metadata(&base_compact).unwrap().len() * 20 < fs::metadata(&base).unwrap().len());
    fs::write(app_path.join("notes"), b"second explicit content").unwrap();
    app.stage_files(vec!["notes".parse().unwrap()]).unwrap();
    app.commit_staged(&main, author, b"small revision".to_vec())
        .unwrap();
    let second = cli(
        &source,
        &["project", "snapshot", "create", "--pin", "app=@"],
    )["snapshot"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    project
        .fork_snapshot(&"kept".parse().unwrap(), &first.parse().unwrap())
        .unwrap();
    let live = root.join("live.delta");
    let live_cli = cli(
        &source,
        &[
            "project",
            "bundle-delta-live",
            base.to_str().unwrap(),
            "--into",
            live.to_str().unwrap(),
        ],
    );
    let live_bytes = fs::metadata(&live).unwrap().len();
    let live_receipt = &live_cli["delta"];
    assert!(live_receipt["reused_bytes"].as_u64().unwrap() >= 1 << 20);
    assert!(!root.join("target.ravel").exists());
    let repeat_live = root.join("repeat-live.delta");
    project.write_ref_delta(&main, &base, &repeat_live).unwrap();
    assert_eq!(fs::read(&live).unwrap(), fs::read(&repeat_live).unwrap());

    let wrong_path = directory(root, "wrong-project");
    let wrong = Project::initialize(&wrong_path, "other").unwrap();
    add(&wrong, &app, "app");
    cli(&wrong_path, &["project", "snapshot", "create"]);
    let wrong_base = root.join("wrong-base.ravel");
    wrong.write_ref_bundle(&main, &wrong_base).unwrap();
    let refused = root.join("refused-live.delta");
    let err = project
        .write_ref_delta(&main, &wrong_base, &refused)
        .unwrap_err();
    assert!(err.to_string().contains("same logical Project"));
    assert!(!refused.exists());

    let corrupt_base = root.join("corrupt-base.ravel");
    let mut base_bytes = fs::read(&base).unwrap();
    *base_bytes.last_mut().unwrap() ^= 1;
    fs::write(&corrupt_base, base_bytes).unwrap();
    assert!(
        project
            .write_ref_delta(&main, &corrupt_base, &refused)
            .is_err()
    );
    assert!(!refused.exists());

    let stable = b"library is unchanged across both backup revisions";
    // A backup footer can be internally consistent while a selected Blob
    // disagrees with its exact live record. Do not borrow any such bytes.
    let mut inconsistent = fs::read(&base).unwrap();
    let pos = inconsistent
        .windows(stable.len())
        .position(|value| value == stable)
        .unwrap();
    inconsistent[pos] ^= 1;
    let end = inconsistent.len() - 32;
    let footer = blake3::hash(&inconsistent[..end]);
    inconsistent[end..].copy_from_slice(footer.as_bytes());
    fs::write(&corrupt_base, inconsistent).unwrap();
    let err = project
        .write_ref_delta(&main, &corrupt_base, &refused)
        .unwrap_err();
    assert!(err.to_string().contains("record disagrees"));
    assert!(!refused.exists());
    let unchanged = lib
        .pool()
        .put_blob(stable.as_slice(), stable.len() as u64)
        .unwrap()
        .to_string();
    let object = lib_path
        .join(".ravel/pool/objects")
        .join(&unchanged[..2])
        .join(&unchanged[2..]);
    let original = fs::read(&object).unwrap();
    let mut corrupt = original.clone();
    *corrupt.last_mut().unwrap() ^= 1;
    fs::write(&object, corrupt).unwrap();
    assert!(project.write_ref_delta(&main, &base, &refused).is_err());
    assert!(!refused.exists());
    fs::write(&object, original).unwrap();
    let target = root.join("target.ravel");
    let expected = project.write_ref_bundle(&main, &target).unwrap();
    let packed = root.join("target-compact.ravel");
    let packed_reply = cli(
        &source,
        &[
            "project",
            "bundle-refs",
            "--compact",
            "--into",
            packed.to_str().unwrap(),
        ],
    );
    assert_eq!(
        packed_reply["exchange"],
        serde_json::to_value(&expected).unwrap()
    );
    let single = root.join("single-compact.ravel");
    let single_raw = root.join("single-raw.ravel");
    let single_reply = cli(
        &source,
        &[
            "project",
            "bundle",
            "--compact",
            "--into",
            single.to_str().unwrap(),
        ],
    );
    let uncompressed = cli(
        &source,
        &["project", "bundle", "--into", single_raw.to_str().unwrap()],
    );
    assert_eq!(single_reply, uncompressed);
    let expected_bytes = fs::read(&target).unwrap();
    assert!(fs::metadata(&packed).unwrap().len() * 20 < expected_bytes.len() as u64);
    let delta = root.join("increment.ravel");
    let receipt = cli(
        root,
        &[
            "project",
            "bundle-delta",
            base.to_str().unwrap(),
            target.to_str().unwrap(),
            "--into",
            delta.to_str().unwrap(),
        ],
    );
    assert_eq!(
        live_receipt["target_digest"],
        receipt["delta"]["target_digest"]
    );
    assert_eq!(
        live_receipt["target_bytes"],
        receipt["delta"]["target_bytes"]
    );
    eprintln!("direct live increment: {live_bytes} bytes");
    assert!(live_bytes * 20 < expected_bytes.len() as u64);
    let delta_bytes = fs::read(&delta).unwrap();
    eprintln!(
        "project backup delta: full={} increment={}",
        expected_bytes.len(),
        delta_bytes.len()
    );
    assert!(delta_bytes.len() * 20 < expected_bytes.len());
    assert!(receipt["delta"]["reused_bytes"].as_u64().unwrap() >= 1 << 20);
    let repeat = root.join("repeat.delta");
    cli(
        root,
        &[
            "project",
            "bundle-delta",
            base.to_str().unwrap(),
            target.to_str().unwrap(),
            "--into",
            repeat.to_str().unwrap(),
        ],
    );
    assert_eq!(fs::read(&repeat).unwrap(), delta_bytes);
    let mixed = root.join("mixed-compact.delta");
    let observations =
        ravel::project_exchange::delta::create(&base_compact, &packed, &mixed).unwrap();
    assert_eq!(
        observations.target_digest,
        receipt["delta"]["target_digest"].as_str().unwrap()
    );
    assert_eq!(fs::read(&mixed).unwrap(), delta_bytes);
    let direct_compact_base = root.join("direct-compact-base.delta");
    project
        .write_ref_delta(&main, &base_compact, &direct_compact_base)
        .unwrap();
    assert_eq!(
        fs::read(&direct_compact_base).unwrap(),
        fs::read(&live).unwrap()
    );

    let absent = root.join("refused.ravel");
    assert!(ravel::project_exchange::delta::expand(&target, &delta, &absent).is_err());
    assert!(!absent.exists());
    let corrupt = root.join("damage.delta");
    let mut malformed = delta_bytes.clone();
    let last = malformed.len() - 1;
    malformed[last] ^= 1;
    fs::write(&corrupt, &malformed).unwrap();
    assert!(ravel::project_exchange::delta::expand(&base, &corrupt, &absent).is_err());
    assert!(!absent.exists());
    let mut malformed = delta_bytes.clone();
    let start = b"RAVEL-PROJECT-DELTA\x01".len() + 64;
    assert_eq!(malformed[start], 1);
    let prefix = u64::from_le_bytes(malformed[start + 1..start + 9].try_into().unwrap()) as usize;
    let mut next = start + 9 + prefix;
    while malformed[next] == 1 {
        let len = u64::from_le_bytes(malformed[next + 1..next + 9].try_into().unwrap()) as usize;
        next += 9 + len;
    }
    assert_eq!(malformed[next], 2);
    malformed[next + 1..next + 9].copy_from_slice(&u64::MAX.to_le_bytes());
    let footer = malformed.len() - 32;
    let sum = blake3::hash(&malformed[..footer]);
    malformed[footer..].copy_from_slice(sum.as_bytes());
    fs::write(&corrupt, malformed).unwrap();
    let err = ravel::project_exchange::delta::expand(&base, &corrupt, &absent).unwrap_err();
    assert!(err.to_string().contains("outside the base"));
    assert!(!absent.exists());

    for path in [&source, &app_path, &lib_path, &target] {
        fs::rename(path, path.with_extension("offline")).unwrap();
    }
    let reconstructed = root.join("expanded.ravel");
    assert_eq!(
        cli(
            root,
            &[
                "project",
                "expand-bundle",
                base.to_str().unwrap(),
                delta.to_str().unwrap(),
                "--into",
                reconstructed.to_str().unwrap()
            ]
        ),
        receipt
    );
    assert_eq!(fs::read(&reconstructed).unwrap(), expected_bytes);
    assert!(ravel::project_exchange::delta::expand(&base, &delta, &reconstructed).is_err());
    assert_eq!(fs::read(&reconstructed).unwrap(), expected_bytes);
    let live_expanded = root.join("live-expanded.ravel");
    ravel::project_exchange::delta::expand(&base, &live, &live_expanded).unwrap();
    assert_eq!(fs::read(&live_expanded).unwrap(), expected_bytes);
    let expanded_from_compact = root.join("expanded-from-compact");
    ravel::project_exchange::delta::expand(&base_compact, &mixed, &expanded_from_compact).unwrap();
    assert_eq!(fs::read(&expanded_from_compact).unwrap(), expected_bytes);
    let mixed_result = root.join("mixed-restored");
    let restored_mixed =
        ravel::project_exchange::restore_ref_delta(&base_compact, &live, &mixed_result).unwrap();
    assert_eq!(restored_mixed.refs, expected.refs);

    let packed_target = root.join("packed-restored");
    let exact_packed =
        ravel::project_exchange::restore_ref_bundle(&packed, &packed_target).unwrap();
    assert_eq!(exact_packed.refs, expected.refs);
    let packed_project = Project::open(&packed_target).unwrap();
    assert_eq!(
        packed_project.verify_published_refs(true).unwrap().refs,
        expected.refs
    );
    let roundtrip = root.join("packed-to-raw.ravel");
    packed_project.write_ref_bundle(&main, &roundtrip).unwrap();
    assert_eq!(fs::read(&roundtrip).unwrap(), expected_bytes);
    let selected = root.join("restored-single");
    cli(
        root,
        &[
            "project",
            "restore",
            single.to_str().unwrap(),
            "--into",
            selected.to_str().unwrap(),
        ],
    );
    assert_eq!(
        Project::open(&selected)
            .unwrap()
            .verify_snapshot(&"main".parse().unwrap(), true)
            .unwrap()
            .snapshots,
        2
    );
    let damaged = root.join("damaged-compact.ravel");
    let mut bytes = fs::read(&packed).unwrap();
    bytes.extend_from_slice(b"trailing bytes");
    fs::write(&damaged, bytes).unwrap();
    assert!(ravel::project_exchange::restore_ref_bundle(&damaged, &absent).is_err());
    assert!(Project::open(&absent).is_err());
    assert!(ravel::project_exchange::restore_ref_bundle(&single, &absent).is_err());
    let direct = root.join("direct-restore");
    let checked = directory(root, "delta-verification");
    let verified = cli(
        root,
        &[
            "project",
            "verify-bundle-refs",
            live.to_str().unwrap(),
            "--base",
            base.to_str().unwrap(),
            "--scratch",
            checked.to_str().unwrap(),
        ],
    );
    assert!(fs::read_dir(&checked).unwrap().next().is_none());
    let restored_direct = cli(
        root,
        &[
            "project",
            "restore-refs",
            live.to_str().unwrap(),
            "--base",
            base.to_str().unwrap(),
            "--into",
            direct.to_str().unwrap(),
        ],
    );
    assert_eq!(verified, restored_direct);
    assert_eq!(
        restored_direct["exchange"]["refs"],
        serde_json::to_value(&expected.refs).unwrap()
    );
    assert_eq!(
        Project::open(&direct)
            .unwrap()
            .verify_published_refs(true)
            .unwrap()
            .refs,
        expected.refs
    );

    let invalid_destination = root.join("invalid-stream-destination");
    assert!(
        ravel::project_exchange::restore_ref_delta(&base, &corrupt, &invalid_destination).is_err()
    );
    assert!(Project::open(&invalid_destination).is_err());
    let late_damage = root.join("late-damage.delta");
    let mut damage = fs::read(&live).unwrap();
    *damage.last_mut().unwrap() ^= 1;
    fs::write(&late_damage, &damage).unwrap();
    let late_destination = root.join("rejected-before-ready");
    assert!(
        ravel::project_exchange::restore_ref_delta(&base, &late_damage, &late_destination).is_err()
    );
    assert!(Project::open(&late_destination).is_err());
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    {
        assert!(!late_destination.exists());
        let retried =
            ravel::project_exchange::restore_ref_delta(&base, &live, &late_destination).unwrap();
        assert_eq!(retried.refs, expected.refs);
        assert_eq!(
            Project::open(&late_destination)
                .unwrap()
                .verify_published_refs(true)
                .unwrap()
                .refs,
            expected.refs
        );
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    assert!(late_destination.is_dir());
    assert!(
        ravel::backup_verify::verify_project_ref_delta(&base, &late_damage, Some(&checked))
            .is_err()
    );
    assert!(fs::read_dir(&checked).unwrap().next().is_none());
    let wrong_destination = root.join("wrong-base-stream");
    assert!(
        ravel::project_exchange::restore_ref_delta(&wrong_base, &live, &wrong_destination).is_err()
    );
    assert!(!wrong_destination.exists());
    assert!(ravel::project_exchange::restore_ref_delta(&base, &live, &direct).is_err());
    assert!(Project::open(&direct).is_ok());

    let dest = root.join("restored");
    let actual = ravel::project_exchange::restore_ref_bundle(&reconstructed, &dest).unwrap();
    assert_eq!(actual.refs, expected.refs);
    assert_eq!(actual.repositories, 2);
    let restored = Project::open(&dest).unwrap();
    assert_eq!(
        restored.snapshot_ref(&main).unwrap(),
        Some(second.parse().unwrap())
    );
    assert_eq!(
        restored.snapshot_ref(&"kept".parse().unwrap()).unwrap(),
        Some(first.parse().unwrap())
    );
    assert_eq!(
        restored
            .verify_snapshot(&"main".parse().unwrap(), true)
            .unwrap()
            .snapshots,
        2
    );
}

#[test]
fn composed_snapshot_diff_reviews_exact_mounts_across_independent_pools() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let app_path = directory(root, "app");
    let lib_path = directory(root, "lib");
    let idle_path = directory(root, "idle");
    let app = Repository::initialize(&app_path).unwrap();
    let lib = Repository::initialize(&lib_path).unwrap();
    let idle = Repository::initialize(&idle_path).unwrap();
    let main = "main".parse().unwrap();
    let who = Identity {
        name: b"Review".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let portable = b"move this unchanged between the two pools\n";
    fs::write(app_path.join("moved"), portable).unwrap();
    app.stage_files(vec!["moved".parse().unwrap()]).unwrap();
    native(&app, b"line one\nold line\n");
    native(&lib, b"unchanged library\n");
    native(&idle, b"missing by review time\n");
    let project_path = directory(root, "project");
    let project = Project::initialize(&project_path, "snapshot-diff").unwrap();
    add(&project, &app, "app");
    add(&project, &idle, "idle");
    project
        .add_component(
            &lib,
            ComponentSpec {
                name: "lib".into(),
                mount: "libraries/lib".into(),
                role: "library".into(),
                requires: vec![],
            },
        )
        .unwrap();
    let old = cli(&project_path, &["project", "snapshot", "create"])["snapshot"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    cli(
        &project_path,
        &["project", "snapshot", "fork", "old", "--from", &old],
    );

    app.stage_removals(&main, vec!["moved".parse().unwrap()])
        .unwrap();
    native(&app, b"line one\nnew line\n");
    fs::write(lib_path.join("renamed"), portable).unwrap();
    lib.stage_files(vec!["renamed".parse().unwrap()]).unwrap();
    lib.commit_staged(&main, who, b"move into library".to_vec())
        .unwrap();
    let newer = cli(
        &project_path,
        &[
            "project", "snapshot", "create", "--pin", "app=@", "--pin", "lib=@",
        ],
    )["snapshot"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    fs::rename(&idle_path, idle_path.with_extension("away")).unwrap();
    fs::write(app_path.join("f"), b"working edit only\n").unwrap();
    fs::write(lib_path.join("random"), b"ignored\n").unwrap();
    let args = ["project", "snapshot", "diff", "old", "main", "--patch"];
    let v = cli(&project_path, &args);
    let change = &v["diff"];
    assert_eq!(change["from"], old);
    assert_eq!(change["to"], newer);
    assert_ne!(change["from_content"], change["to_content"]);
    let rows = change["paths"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(rows[0]["path"], "app/f");
    assert_eq!(rows[0]["kind"], "modify");
    assert_eq!(rows[0]["text"]["edits"][0]["text"], "old line\n");
    assert_eq!(rows[0]["text"]["edits"][1]["text"], "new line\n");
    assert_eq!(rows[1]["kind"], "rename");
    assert_eq!(rows[1]["prior_path"], "app/moved");
    assert_eq!(rows[1]["path"], "libraries/lib/renamed");
    assert_eq!(rows[1]["before"], rows[1]["after"]);

    let reverse = cli(
        &project_path,
        &["project", "snapshot", "diff", &newer, &old],
    );
    assert_eq!(
        reverse["diff"]["paths"][1]["prior_path"],
        "libraries/lib/renamed"
    );
    assert_eq!(reverse["diff"]["paths"][1]["path"], "app/moved");
    let empty = cli(
        &project_path,
        &["project", "snapshot", "diff", &newer, &newer],
    );
    assert_eq!(empty["diff"]["paths"], serde_json::json!([]));
    project.remove_component("lib").unwrap();
    add(&project, &lib, "different");
    assert_eq!(cli(&project_path, &args), v);

    let hex = rows[1]["before"].as_str().unwrap();
    let old_blob = app_path
        .join(".ravel/pool/objects")
        .join(&hex[..2])
        .join(&hex[2..]);
    let original = fs::read(&old_blob).unwrap();
    let mut corrupt = original.clone();
    *corrupt.last_mut().unwrap() ^= 1;
    fs::write(&old_blob, corrupt).unwrap();
    let bad = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(&project_path)
        .args(args)
        .output()
        .unwrap();
    assert!(!bad.status.success());
    assert!(bad.stdout.is_empty());
    fs::write(old_blob, original).unwrap();
    assert_eq!(cli(&project_path, &args), v);
    assert_eq!(
        project.snapshot_ref(&main).unwrap(),
        Some(newer.parse().unwrap())
    );
}

#[test]
fn project_blame_attributes_composed_lines_across_independent_pinned_repositories() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let old_path = directory(root, "independent-a");
    let new_path = directory(root, "independent-b");
    let prior = Repository::initialize(&old_path).unwrap();
    let replacement = Repository::initialize(&new_path).unwrap();
    let project_path = directory(root, "project");
    let project = Project::initialize(&project_path, "snapshot-blame").unwrap();
    native(&prior, b"same first\nbefore\n");
    native(&replacement, b"same first\nafter\n");
    add(&project, &prior, "src");
    let first = cli(&project_path, &["project", "snapshot", "create"])["snapshot"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    native(&prior, b"same first\nafter\n");
    let second = cli(
        &project_path,
        &["project", "snapshot", "create", "--pin", "src=@"],
    )["snapshot"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    project.remove_component("src").unwrap();
    add(&project, &replacement, "src");
    let third = cli(&project_path, &["project", "snapshot", "create"])["snapshot"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    fs::write(new_path.join("f"), b"dirty worktree, not Snapshot\n").unwrap();
    let args = ["project", "snapshot", "blame", "src/f", "--from", &third];
    let body = cli(&project_path, &args);
    let lineage = &body["blame"];
    assert_eq!(lineage["snapshot"], third);
    assert_eq!(lineage["complete"], true);
    assert_eq!(lineage["inspected_snapshots"], 3);
    assert_eq!(
        lineage["lines"][0]["origin"],
        serde_json::json!({"snapshot":first,"line":1})
    );
    assert_eq!(
        lineage["lines"][1]["origin"],
        serde_json::json!({"snapshot":second,"line":2})
    );
    assert_eq!(lineage["lines"][1]["text"], "after\n");

    let id = ravel::object::blob_id(b"same first\nafter\n").to_string();
    let old_blob = old_path
        .join(".ravel/pool/objects")
        .join(&id[..2])
        .join(&id[2..]);
    let payload = fs::read(&old_blob).unwrap();
    let mut corrupt = payload.clone();
    *corrupt.last_mut().unwrap() ^= 1;
    fs::write(&old_blob, corrupt).unwrap();
    let rejected = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(&project_path)
        .args(args)
        .output()
        .unwrap();
    assert!(!rejected.status.success());
    fs::write(old_blob, payload).unwrap();
    assert_eq!(cli(&project_path, &args), body);

    fs::rename(&old_path, old_path.with_extension("away")).unwrap();
    let partial = cli(&project_path, &args)["blame"].clone();
    assert_eq!(partial["complete"], false);
    assert_eq!(
        partial["boundary"],
        "historical repository or tree unavailable"
    );
    assert!(partial["lines"][0]["origin"].is_null());
    assert!(partial["lines"][1]["origin"].is_null());
    assert_eq!(
        project.snapshot_ref(&"main".parse().unwrap()).unwrap(),
        Some(third.parse().unwrap())
    );
}

#[test]
fn project_blame_cache_distinguishes_relative_paths_under_moved_mounts() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let repo_path = directory(root, "component");
    let repo = Repository::initialize(&repo_path).unwrap();
    fs::create_dir(repo_path.join("sub")).unwrap();
    fs::write(repo_path.join("sub/f"), b"same line\nold relative path\n").unwrap();
    repo.stage_files(vec!["sub/f".parse().unwrap()]).unwrap();
    native(&repo, b"same line\nnew relative path\n");
    let project_path = directory(root, "project");
    let project = Project::initialize(&project_path, "blame-moving-mount").unwrap();
    add(&project, &repo, "app");
    let first = cli(&project_path, &["project", "snapshot", "create"])["snapshot"].clone();
    let captured = project.manifest().unwrap();
    let mut next = captured.manifest;
    next.components[0].mount = "app/sub".into();
    project.apply_manifest(captured.id, next).unwrap();
    let moved = cli(&project_path, &["project", "snapshot", "create"])["snapshot"].clone();
    let report = cli(
        &project_path,
        &["project", "snapshot", "blame", "app/sub/f"],
    )["blame"]
        .clone();
    assert_eq!(report["complete"], true);
    assert_eq!(report["lines"][0]["origin"]["snapshot"], first["id"]);
    assert_eq!(report["lines"][1]["origin"]["snapshot"], moved["id"]);
    assert_eq!(report["lines"][1]["text"], "new relative path\n");
}

#[test]
fn typed_snapshot_sets_combine_divergent_refs_exact_pins_and_composed_paths() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let app = Repository::initialize(&directory(root, "application")).unwrap();
    let lib = Repository::initialize(&directory(root, "library")).unwrap();
    let a0 = native(&app, b"app first");
    let l0 = native(&lib, b"lib first");
    let path = directory(root, "project");
    let p = Project::initialize(&path, "sets").unwrap();
    add(&p, &app, "app");
    add(&p, &lib, "lib");
    let main = "main".parse().unwrap();
    let review = "review".parse().unwrap();
    let publish = |reference, expected, pins: BTreeMap<String, Revision>| {
        let intent = p.prepare_snapshot(reference, expected, &pins).unwrap();
        p.resume_snapshot(intent.operation).unwrap()
    };
    let common = publish(&main, None, BTreeMap::new());
    p.fork_snapshot(&review, &"main".parse().unwrap()).unwrap();
    let mut same_bytes = app.inspect_revision(&Revision::Commit(a0)).unwrap().commit;
    same_bytes.parents = vec![a0];
    same_bytes.message = b"new history, same source tree".to_vec();
    let a1 = app
        .pool()
        .put_metadata(&MetadataObject::Commit(same_bytes))
        .unwrap();
    let main_only = publish(
        &main,
        Some(common.id),
        BTreeMap::from([("app".into(), Revision::Commit(a1))]),
    );
    let l1 = native(&lib, b"lib review edit");
    let review_only = publish(
        &review,
        Some(common.id),
        BTreeMap::from([("lib".into(), Revision::Commit(l1))]),
    );
    assert_eq!(main_only.content, common.content);
    assert_ne!(review_only.content, common.content);

    let check = |expression: &str, expected: &[ObjectId]| {
        let output = p.query_snapshot_set(expression, 50).unwrap();
        assert_eq!(output.total, expected.len(), "{expression}");
        let result: Vec<_> = output.snapshots.into_iter().map(|row| row.id).collect();
        let mut desired: Vec<_> = expected.iter().map(ToString::to_string).collect();
        desired.sort_unstable();
        assert_eq!(result, desired, "{expression}");
    };
    check(
        "intersect(ancestors(ref:main),ancestors(ref:review))",
        &[common.id],
    );
    check("parents(union(main,review))", &[common.id]);
    check("range(main,review)", &[review_only.id]);
    check("minus(ancestors(main),review)", &[common.id, main_only.id]);
    check("content(union(main,review))", &[review_only.id]);
    check("component(app,union(main,review))", &[main_only.id]);
    check(
        &format!("pinned(lib,{l0},union(main,review))"),
        &[main_only.id],
    );
    check(
        &format!("pinned(app,{a1},ancestors(main))"),
        &[main_only.id],
    );
    fs::write(lib.info().root.join("f"), b"dirty library worktree").unwrap();
    check("touches(\"lib/f\",union(main,review))", &[review_only.id]);
    check("touches(\"app/f\",ancestors(main))", &[common.id]);
    assert_eq!(
        p.snapshot_refs(10).unwrap(),
        vec![
            (main.clone(), main_only.id),
            (review.clone(), review_only.id)
        ]
    );
    assert_eq!(app.read_branch(&main).unwrap(), Some(a0));
    assert_eq!(lib.read_branch(&main).unwrap(), Some(l1));
    assert_eq!(
        fs::read(lib.info().root.join("f")).unwrap(),
        b"dirty library worktree"
    );

    let json = cli(
        &path,
        &[
            "project",
            "snapshot",
            "query",
            "union(ancestors(main),ancestors(review))",
            "--limit",
            "1",
        ],
    );
    assert_eq!(json["query"]["total"], 3);
    assert_eq!(json["query"]["snapshots"].as_array().unwrap().len(), 1);
    for invalid in [
        "ancestors(main) garbage",
        "union(main)",
        "bases(main,review)",
        "touches(\"../f\",main)",
        "component(../untyped,main)",
        "ref:absent",
    ] {
        assert!(p.query_snapshot_set(invalid, 50).is_err(), "{invalid}");
    }
    let deep = "parents(".repeat(17) + "main" + &")".repeat(17);
    assert!(p.query_snapshot_set(&deep, 50).is_err());
    assert!(p.query_snapshot_set("main", 0).is_err());
    let pending = p
        .prepare_snapshot(&main, Some(main_only.id), &BTreeMap::new())
        .unwrap();
    assert!(
        p.query_snapshot_set(&pending.snapshot.id.to_string(), 50)
            .is_err()
    );
    fs::rename(&lib.info().root, root.join("unavailable-library")).unwrap();
    check(
        &format!("pinned(lib,{l1},ancestors(review))"),
        &[review_only.id],
    );
    check("touches(app/f,ancestors(main))", &[common.id]);
    assert!(
        p.query_snapshot_set("touches(lib/f,ancestors(review))", 50)
            .is_err()
    );
}

#[test]
fn project_path_selection_never_reuses_a_proof_from_a_different_historical_binding() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let old = Repository::initialize(&directory(root, "old")).unwrap();
    let head = native(&old, b"exact shared physical identity");
    let p = Project::initialize(&directory(root, "project"), "aliases").unwrap();
    add(&p, &old, "app");
    let main = "main".parse().unwrap();
    let first = p.prepare_snapshot(&main, None, &BTreeMap::new()).unwrap();
    let first = p.resume_snapshot(first.operation).unwrap();
    let archive = root.join("copy.ravel");
    old.archive_refs(&archive).unwrap();
    let copy = root.join("copy");
    ravel::repository_archive::restore_refs(&archive, &copy).unwrap();
    let copy = Repository::open(&copy).unwrap();
    assert_eq!(old.info().id, copy.info().id);
    assert_ne!(old.info().pool_id, copy.info().pool_id);
    p.remove_component("app").unwrap();
    add(&p, &copy, "app");
    let next = p
        .prepare_snapshot(
            &main,
            Some(first.id),
            &BTreeMap::from([("app".into(), Revision::Commit(head))]),
        )
        .unwrap();
    let next = p.resume_snapshot(next.operation).unwrap();
    assert_eq!(next.parents, vec![first.id]);
    assert_eq!(
        p.query_snapshot_set("touches(app/f,main)", 10)
            .unwrap()
            .total,
        0
    );
    fs::rename(&old.info().root, root.join("old-unavailable")).unwrap();
    assert!(p.query_snapshot_set("touches(app/f,main)", 10).is_err());
    assert!(
        p.query_snapshot_history(
            &"main".parse().unwrap(),
            None,
            ravel::project_history::ProjectHistoryFilter::Path(&"app/f".parse().unwrap()),
            10,
        )
        .is_err()
    );
}

#[test]
fn native_verification_checks_every_repeated_pin_against_its_exact_tree() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let app = Repository::initialize(&directory(root, "repo")).unwrap();
    let first = native(&app, b"retained first");
    let second = native(&app, b"unrelated tree");
    let project = Project::initialize(&directory(root, "project"), "project").unwrap();
    add(&project, &app, "app");
    let main = "main".parse().unwrap();
    let pins = BTreeMap::from([("app".into(), Revision::Commit(first))]);
    let mut head = None;
    for _ in 0..8 {
        let pending = project.prepare_snapshot(&main, head, &pins).unwrap();
        head = Some(project.resume_snapshot(pending.operation).unwrap().id);
    }
    assert_eq!(app.verify(true).unwrap().project_pins, 8);
    let wrong_tree = app
        .inspect_revision(&Revision::Commit(second))
        .unwrap()
        .commit
        .root;
    let db = rusqlite::Connection::open(app.info().root.join(".ravel/state.sqlite")).unwrap();
    assert_eq!(
        db.execute(
            "UPDATE project_pins SET tree_id=unhex(?1) WHERE operation=(SELECT max(operation) FROM project_pins)",
            [wrong_tree.to_string()],
        ).unwrap(),
        1
    );
    for deep in [false, true] {
        let failure = app.verify(deep).unwrap_err();
        assert!(
            failure
                .to_string()
                .contains("a retained Project pin has an inconsistent tree")
        );
    }
    assert_eq!(app.read_branch(&main).unwrap(), Some(second));
}

#[test]
fn exact_history_pages_walk_beyond_4096_without_revisiting_a_moving_ref() {
    use ravel::project_history::ProjectHistoryFilter;
    let temp = tempfile::tempdir().unwrap();
    let source = Repository::initialize(&directory(temp.path(), "source")).unwrap();
    let earlier = native(&source, b"historically contained native change");
    native(&source, b"retained immutable source");
    let at = directory(temp.path(), "project");
    let project = Project::initialize(&at, "deep-history").unwrap();
    add(&project, &source, "app");
    let branch = "main".parse().unwrap();
    let initial = project
        .prepare_snapshot(&branch, None, &BTreeMap::new())
        .unwrap();
    let initial = project.resume_snapshot(initial.operation).unwrap();
    let manifest = project.manifest().unwrap();
    let mut connection =
        rusqlite::Connection::open(at.join(".ravel-project/state.sqlite")).unwrap();
    let tx = connection.transaction().unwrap();
    // Construct stored immutable rows with the production assembler and exact
    // live pins. One transaction keeps fixture setup from measuring fsync.
    let binary = |id: ObjectId| {
        let text = id.to_string();
        (0..64)
            .step_by(2)
            .map(|index| u8::from_str_radix(&text[index..index + 2], 16).unwrap())
            .collect::<Vec<_>>()
    };
    let mut chronological = vec![initial.id];
    let mut parent = initial.id;
    for _ in 0..4202 {
        let next = ravel::snapshot_identity::Snapshot::assemble(
            &manifest,
            vec![parent],
            initial.pins.clone(),
        )
        .unwrap();
        tx.execute("INSERT INTO snapshots(id,manifest,parent,content,pin_count,operation) VALUES(?1,?2,?3,?4,?5,?6)",
            rusqlite::params![binary(next.id), binary(next.manifest), binary(parent), binary(next.content), next.pins.len(), uuid::Uuid::new_v4().to_string()]).unwrap();
        for pin in &next.pins {
            tx.execute(
                "INSERT INTO snapshot_pins VALUES(?1,?2,?3,?4,?5)",
                rusqlite::params![
                    binary(next.id),
                    pin.component.to_string(),
                    pin.repository.to_string(),
                    binary(pin.commit),
                    binary(pin.tree)
                ],
            )
            .unwrap();
        }
        chronological.push(next.id);
        parent = next.id;
    }
    tx.execute(
        "UPDATE snapshot_refs SET id=?1 WHERE name='main'",
        [binary(parent)],
    )
    .unwrap();
    tx.commit().unwrap();
    // The same retained chain is portable, not just pageable. Restore
    // neither the original checkout nor its mutable ref.
    let archive = temp.path().join("wide-project.rvl");
    let (primary, reference) = ("main".parse().unwrap(), parent.to_string().parse().unwrap());
    let receipt = project
        .write_ref_bundle_compact(&primary, &archive)
        .unwrap();
    assert_eq!(receipt.snapshots, 4203);
    let offline_source = temp.path().join("source-unavailable");
    std::fs::rename(&source.info().root, &offline_source).unwrap();
    let restored_root = temp.path().join("wide-project-restored");
    let restored = ravel::project_exchange::restore_ref_bundle(&archive, &restored_root).unwrap();
    assert_eq!(restored.snapshots, 4203);
    assert_eq!(restored.snapshot, parent.to_string());
    assert_eq!(restored.refs.get("main"), Some(&parent.to_string()));
    let restored_project = Project::open(&restored_root).unwrap();
    assert_eq!(
        restored_project.resolve_snapshot(&reference).unwrap().id,
        parent
    );
    assert_eq!(
        restored_project
            .resolve_snapshot(&initial.id.to_string().parse().unwrap())
            .unwrap(),
        initial
    );
    restored_project.verify_snapshot(&reference, true).unwrap();
    std::fs::rename(&offline_source, &source.info().root).unwrap();
    let main = "main".parse().unwrap();
    let bounded_summary = project
        .query_snapshot_history(&main, None, ProjectHistoryFilter::All, 50)
        .unwrap();
    assert_eq!(bounded_summary.total, 4203);
    assert_eq!(bounded_summary.rows.len(), 50);
    assert_eq!(bounded_summary.rows[0].snapshot, parent.to_string());
    let first = project
        .query_snapshot_history_page(&main, ProjectHistoryFilter::All, 97, 111)
        .unwrap();
    assert_eq!(first.anchor, parent.to_string());
    assert_eq!(first.examined, 97);
    let mut next = first.next_anchor;
    let mut seen: Vec<_> = first.rows.into_iter().map(|row| row.snapshot).collect();

    let included = restored_project
        .query_snapshot_contains_page(&main, "app", earlier, 101, 128)
        .unwrap();
    assert_eq!(included.anchor, parent.to_string());
    assert_eq!(included.rows.len(), 101);
    assert!(
        included
            .rows
            .iter()
            .all(|row| row.reason == "component history contains Commit")
    );
    let mut included_next = included.next_anchor;
    let mut contains: Vec<_> = included.rows.into_iter().map(|row| row.snapshot).collect();

    // An independently updated branch name cannot make the fixed continuation
    // revisit new rows, skip old rows or change the queried histories.
    connection
        .execute(
            "UPDATE snapshot_refs SET id=?1 WHERE name='main'",
            [binary(initial.id)],
        )
        .unwrap();
    while let Some(id) = next {
        let page = project
            .query_snapshot_history_page(&id.parse().unwrap(), ProjectHistoryFilter::All, 101, 101)
            .unwrap();
        assert_eq!(page.anchor, id);
        assert_eq!(page.rows.len(), page.examined);
        seen.extend(page.rows.into_iter().map(|row| row.snapshot));
        next = page.next_anchor;
    }
    while let Some(id) = included_next {
        let page = project
            .query_snapshot_contains_page(&id.parse().unwrap(), "app", earlier, 127, 128)
            .unwrap();
        assert_eq!(page.anchor, id);
        contains.extend(page.rows.into_iter().map(|row| row.snapshot));
        included_next = page.next_anchor;
    }
    let middle = chronological[2_100];
    let expected: Vec<_> = chronological
        .into_iter()
        .rev()
        .map(|id| id.to_string())
        .collect();
    assert_eq!(seen, expected);
    assert_eq!(contains, expected);
    assert_eq!(project.snapshot_ref(&branch).unwrap(), Some(initial.id));

    // Start a real compensating change above the whole generated chain.
    // The underlying owner will retain its newer tip and unrelated dirt.
    connection
        .execute(
            "UPDATE snapshot_refs SET id=?1 WHERE name='main'",
            [binary(parent)],
        )
        .unwrap();
    let newer = native(&source, b"new native edit above the deep ancestry");
    let fresh = project
        .prepare_snapshot(
            &branch,
            Some(parent),
            &BTreeMap::from([("app".to_owned(), Revision::Commit(newer))]),
        )
        .unwrap();
    let fresh = project.resume_snapshot(fresh.operation).unwrap();
    fs::write(source.info().root.join("f"), b"untouched owner edit").unwrap();
    let target = initial.id.to_string().parse().unwrap();
    let attempt = || {
        project.prepare_snapshot_revert_components(
            &branch,
            fresh.id,
            &target,
            &["app".to_owned()],
            false,
        )
    };
    let mutate = |tree| {
        connection
            .execute(
                "UPDATE snapshot_pins SET tree_id=?2 WHERE snapshot=?1",
                rusqlite::params![binary(middle), binary(tree)],
            )
            .unwrap()
    };
    assert_eq!(mutate(newer), 1);
    assert!(
        attempt()
            .unwrap_err()
            .to_string()
            .contains("stored Snapshot identity does not match")
    );
    assert_eq!(project.snapshot_ref(&branch).unwrap(), Some(fresh.id));
    assert_eq!(mutate(initial.pins[0].tree), 1);
    let proposal = attempt().unwrap();
    let reverted = project.resume_snapshot(proposal.operation).unwrap();
    assert_eq!(reverted.parents, [fresh.id]);
    assert_eq!(reverted.pins, initial.pins);
    assert_eq!(source.read_branch(&branch).unwrap(), Some(newer));
    assert_eq!(
        fs::read(source.info().root.join("f")).unwrap(),
        b"untouched owner edit"
    );
}

#[test]
fn project_combined_object_budget_refuses_before_the_omitted_blob_is_opened() {
    use ravel::snapshots::SnapshotSelector;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let a = Repository::initialize(&directory(root, "a")).unwrap();
    let b = Repository::initialize(&directory(root, "b")).unwrap();
    let a_bytes = b"independent object A";
    let b_bytes = b"independent object B";
    native(&a, a_bytes);
    native(&b, b_bytes);
    let project = Project::initialize(&directory(root, "project"), "combined-budget").unwrap();
    add(&project, &a, "a");
    add(&project, &b, "b");
    let main = "main".parse().unwrap();
    let pending = project
        .prepare_snapshot(&main, None, &BTreeMap::new())
        .unwrap();
    let verified = project.resume_snapshot(pending.operation).unwrap();
    let selector = SnapshotSelector::Id(verified.id);
    assert_eq!(
        project
            .verify_snapshot_with_object_budget(&selector, true, Some(6))
            .unwrap()
            .objects
            .blobs,
        2
    );

    // Repository IDs determine traversal order. Remove the last Blob
    // from only the later owner's disposable storage after publication.
    let (last, bytes): (&Repository, &[u8]) = if a.info().id < b.info().id {
        (&b, b_bytes)
    } else {
        (&a, a_bytes)
    };
    let hash = ravel::object::blob_id(bytes).to_string();
    let physical = last
        .info()
        .root
        .join(".ravel/pool/objects")
        .join(&hash[..2])
        .join(&hash[2..]);
    let withheld = root.join("withheld-last-body");
    fs::rename(&physical, &withheld).unwrap();
    for error in [
        project
            .verify_snapshot_with_object_budget(&selector, true, Some(5))
            .unwrap_err(),
        project
            .verify_published_refs_with_object_budget(true, Some(5))
            .unwrap_err(),
    ] {
        assert!(
            error.to_string().contains("combined object budget"),
            "{error}"
        );
        assert!(!error.to_string().contains(&hash));
    }
    let admitted = project
        .verify_snapshot_with_object_budget(&selector, true, Some(6))
        .unwrap_err();
    assert!(admitted.to_string().contains(&hash), "{admitted}");
    fs::rename(withheld, physical).unwrap();
    assert_eq!(
        project
            .verify_published_refs_with_object_budget(true, Some(6))
            .unwrap()
            .objects
            .blobs,
        2
    );
}
