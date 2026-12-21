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

fn cli(at: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(at)
        .arg("--json")
        .args(args)
        .output()
        .unwrap()
}

fn json(output: Output) -> Value {
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn pinned_project_edit_slice_captures_atomically_without_any_component_owners() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let folder = |name: &str| {
        let dir = root.join(name);
        fs::create_dir(&dir).unwrap();
        dir
    };
    let project_dir = folder("project");
    let project = Project::initialize(&project_dir, "exact-offline-work").unwrap();
    let main = "main".parse().unwrap();
    let identity = Identity {
        name: b"Fixture".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 2026,
        offset_minutes: 0,
    };
    let mut owners = Vec::new();
    for name in ["app", "lib", "quiet"] {
        let location = folder(name);
        let repo = Repository::initialize(&location).unwrap();
        fs::create_dir(location.join("src")).unwrap();
        fs::write(
            location.join("src/selected"),
            format!("{name} retained baseline"),
        )
        .unwrap();
        fs::write(location.join("src/obsolete"), b"ordinary initial bytes").unwrap();
        fs::write(location.join("untouched"), b"independent committed file").unwrap();
        repo.stage_files(
            ["src/selected", "src/obsolete", "untouched"]
                .into_iter()
                .map(|s| s.parse().unwrap())
                .collect(),
        )
        .unwrap();
        let base = repo
            .commit_staged(
                &main,
                identity.clone(),
                format!("start {name}").into_bytes(),
            )
            .unwrap();
        let component = project
            .add_component(
                &repo,
                ComponentSpec {
                    name: name.into(),
                    mount: format!("work/{name}"),
                    role: "source".into(),
                    requires: vec![],
                },
            )
            .unwrap();
        owners.push((name, location, repo, base, component.id.to_string()));
    }
    let publish = || {
        let old = project.snapshot_ref(&main).unwrap();
        let plan = project
            .prepare_snapshot(&main, old, &BTreeMap::new())
            .unwrap();
        project.resume_snapshot(plan.operation).unwrap()
    };
    let base = publish();
    fs::write(owners[0].1.join("untouched"), b"independent newer commit").unwrap();
    owners[0]
        .2
        .stage_files(vec!["untouched".parse().unwrap()])
        .unwrap();
    let advanced = owners[0]
        .2
        .commit_staged(&main, identity.clone(), b"separate newer change".to_vec())
        .unwrap();
    let newer_plan = project
        .prepare_snapshot(
            &main,
            Some(base.id),
            &BTreeMap::from([("app".to_owned(), Revision::Commit(advanced))]),
        )
        .unwrap();
    let newer = project.resume_snapshot(newer_plan.operation).unwrap();
    assert_ne!(newer.id, base.id);

    let slice = root.join("slice");
    let report = json(cli(
        &project_dir,
        &[
            "patch",
            "project-slice",
            "--snapshot",
            &base.id.to_string(),
            "--scope",
            "app:src",
            "--scope",
            "lib:src",
            "--scope",
            "quiet:src/selected",
            "--into",
            slice.to_str().unwrap(),
        ],
    ));
    let selection = &report["project_edit_slice"];
    let id = selection["id"].as_str().unwrap();
    assert_eq!(selection["snapshot"], base.id.to_string());
    assert_eq!(selection["components"].as_array().unwrap().len(), 3);
    for (name, _, _, old, component) in &owners {
        let row = selection["components"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["name"] == *name)
            .unwrap();
        assert_eq!(row["base"], old.to_string());
        assert!(!slice.join(component).join("files/untouched").exists());
        assert_eq!(
            fs::read(slice.join(component).join("files/src/selected")).unwrap(),
            format!("{name} retained baseline").into_bytes()
        );
    }
    let app_slice = slice.join(&owners[0].4);
    let lib_slice = slice.join(&owners[1].4);
    fs::write(
        app_slice.join("files/src/selected"),
        b"app edited away from the project",
    )
    .unwrap();
    fs::write(lib_slice.join("files/src/new"), b"library addition").unwrap();
    fs::remove_file(lib_slice.join("files/src/obsolete")).unwrap();
    fs::create_dir(lib_slice.join("files/src/obsolete")).unwrap();
    fs::write(
        lib_slice.join("files/src/obsolete/replacement"),
        b"expanded formerly ordinary path",
    )
    .unwrap();

    for (name, location, _, _, _) in &owners {
        fs::rename(location, root.join(format!("off-{name}"))).unwrap();
    }
    drop(project);
    fs::rename(&project_dir, root.join("off-project")).unwrap();
    let absolute = folder("no-repository");
    let output = root.join("patches");
    let capture = |expect: &str, removals: bool| {
        let mut flags = vec![
            "patch",
            "capture-project-slice",
            slice.to_str().unwrap(),
            "--expect-slice",
            expect,
            "--into",
            output.to_str().unwrap(),
            "--compact",
            "--topology",
        ];
        if removals {
            flags.push("--include-removals");
        }
        cli(&absolute, &flags)
    };
    assert!(!capture(id, false).status.success() && !output.exists());
    let marker = lib_slice.join("selection.json");
    let meta = fs::read(&marker).unwrap();
    let mut corrupt = meta.clone();
    corrupt.push(b' ');
    fs::write(&marker, corrupt).unwrap();
    assert!(!capture(id, true).status.success() && !output.exists());
    fs::write(marker, meta).unwrap();
    assert!(!capture(&"0".repeat(64), true).status.success() && !output.exists());
    let done = json(capture(id, true))["project_patches"].clone();
    assert_eq!(done["project"], selection["project"]);
    assert_eq!(done["snapshot"], selection["snapshot"]);
    assert_eq!(done["unchanged_components"], 1);
    assert_eq!(done["patches"].as_array().unwrap().len(), 2);
    let receipt: Value =
        serde_json::from_slice(&fs::read(output.join("patches.json")).unwrap()).unwrap();
    let mut payload = done.clone();
    let set = payload.as_object_mut().unwrap().remove("id").unwrap();
    let set = set.as_str().unwrap();
    assert_eq!(receipt, payload);
    assert!(fs::read_dir(&absolute).unwrap().next().is_none());
    assert!(!capture(id, true).status.success());
    for (name, path, _, _, _) in &owners {
        fs::rename(root.join(format!("off-{name}")), path).unwrap();
    }
    fs::rename(root.join("off-project"), &project_dir).unwrap();
    let project = Project::open(&project_dir).unwrap();
    assert_eq!(project.snapshot_ref(&main).unwrap(), Some(newer.id));
    let verify = |expected: &str| {
        cli(
            &project_dir,
            &[
                "patch",
                "check-project-set",
                output.to_str().unwrap(),
                "--expect-set",
                expected,
                "--snapshot",
                &newer.id.to_string(),
            ],
        )
    };
    let proof = json(verify(set));
    assert_eq!(
        proof["project_patch_preflight"]["source_snapshot"],
        base.id.to_string()
    );
    assert_eq!(
        proof["project_patch_preflight"]["target_snapshot"],
        newer.id.to_string()
    );
    assert_eq!(
        proof["project_patch_preflight"]["components"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(!verify(&"f".repeat(64)).status.success());
    let disk = output.join("patches.json");
    let bytes = fs::read(&disk).unwrap();
    let mut changed = bytes.clone();
    changed.push(b' ');
    fs::write(&disk, changed).unwrap();
    assert!(!verify(set).status.success());
    fs::write(&disk, bytes).unwrap();
    let alternate = root.join("alternate");
    fs::write(
        app_slice.join("files/src/selected"),
        b"different exact edits",
    )
    .unwrap();
    json(cli(
        &absolute,
        &[
            "patch",
            "capture-project-slice",
            slice.to_str().unwrap(),
            "--expect-slice",
            id,
            "--into",
            alternate.to_str().unwrap(),
            "--include-removals",
            "--compact",
            "--topology",
        ],
    ));
    let replacement_name = format!("{}.rvp", owners[0].4);
    let member = output.join(&replacement_name);
    let original = fs::read(&member).unwrap();
    fs::copy(alternate.join(replacement_name), &member).unwrap();
    let failure = verify(set);
    assert!(!failure.status.success());
    assert!(String::from_utf8_lossy(&failure.stderr).contains("expected logical ID"));
    fs::write(&member, &original).unwrap();

    // Importing a patch set received while offline prepares one new exact
    // composition without checking out or staging any component owner.
    let review = "review".parse().unwrap();
    project
        .fork_snapshot(&review, &ravel::snapshots::SnapshotSelector::Id(base.id))
        .unwrap();
    let base_id = base.id.to_string();
    let args = [
        "patch",
        "prepare-project-set",
        output.to_str().unwrap(),
        "--expect-set",
        set,
        "--ref",
        "review",
        "--expect",
        &base_id,
        "--message",
        "Adopt an independently received edit slice",
        "--author-name",
        "Fixture",
        "--author-email",
        "fixture@example.test",
    ];
    let refused_current = cli(
        &project_dir,
        &[
            "patch",
            "prepare-project-set",
            output.to_str().unwrap(),
            "--expect-set",
            set,
            "--expect",
            &newer.id.to_string(),
            "--message",
            "No implicit rebase",
            "--author-name",
            "Fixture",
            "--author-email",
            "fixture@example.test",
        ],
    );
    assert!(!refused_current.status.success());
    let bytes: u64 = done["patches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["patch"]["payload_bytes"].as_u64().unwrap())
        .sum();
    let low = (bytes - 1).to_string();
    let mut options = args.to_vec();
    options.extend(["--payload-byte-budget", &low]);
    assert!(!cli(&project_dir, &options).status.success());
    let incomplete = &done["patches"][1]["file"];
    let incomplete = output.join(incomplete.as_str().unwrap());
    let preserved = fs::read(&incomplete).unwrap();
    fs::write(&incomplete, &preserved[..preserved.len() - 1]).unwrap();
    assert!(!cli(&project_dir, &args).status.success());
    fs::write(&incomplete, preserved).unwrap();
    assert_eq!(project.snapshot_ref(&review).unwrap(), Some(base.id));
    assert_eq!(project.snapshot_ref(&main).unwrap(), Some(newer.id));
    assert!(
        !project
            .snapshot_intents(100)
            .unwrap()
            .iter()
            .any(|p| p.patch_set.is_some())
    );
    let exact = bytes.to_string();
    let mut args = args.to_vec();
    args.extend(["--payload-byte-budget", &exact]);
    let accepted = json(cli(&project_dir, &args))["intent"].clone();
    let op = accepted["operation"].as_str().unwrap();
    let prepared: uuid::Uuid = op.parse().unwrap();
    assert_eq!(accepted["patch_set"], set);
    assert_eq!(accepted["expected"], base_id);
    assert_eq!(project.snapshot_ref(&review).unwrap(), Some(base.id));
    for (_, _, owner, _, _) in &owners {
        assert!(owner.staged_entries().unwrap().is_empty());
    }
    let db = rusqlite::Connection::open(project_dir.join(".ravel-project/state.sqlite")).unwrap();
    let proof: Vec<u8> = db
        .query_row(
            "SELECT binding FROM snapshot_patch_sources WHERE operation=?1",
            [op],
            |row| row.get(0),
        )
        .unwrap();
    db.execute(
        "UPDATE snapshot_patch_sources SET binding=zeroblob(32) WHERE operation=?1",
        [op],
    )
    .unwrap();
    assert!(
        !cli(&project_dir, &["project", "snapshot", "resume", op])
            .status
            .success()
    );
    assert_eq!(project.snapshot_ref(&review).unwrap(), Some(base.id));
    db.execute(
        "UPDATE snapshot_patch_sources SET binding=?2 WHERE operation=?1",
        rusqlite::params![op, proof],
    )
    .unwrap();
    let restored = project.resume_snapshot(prepared).unwrap();
    assert_eq!(restored.parents, [base.id]);
    assert_eq!(restored.manifest, base.manifest);
    assert_eq!(restored.id.to_string(), accepted["snapshot"]["id"]);
    let output_root = root.join("adopted-edit-set");
    project
        .materialize_snapshot(
            &ravel::snapshots::SnapshotSelector::Id(restored.id),
            &output_root,
        )
        .unwrap();
    assert_eq!(
        fs::read(output_root.join("work/app/src/selected")).unwrap(),
        b"app edited away from the project"
    );
    assert_eq!(
        fs::read(output_root.join("work/lib/src/obsolete/replacement")).unwrap(),
        b"expanded formerly ordinary path"
    );
    assert_eq!(
        fs::read(output_root.join("work/quiet/src/selected")).unwrap(),
        b"quiet retained baseline"
    );
    assert_eq!(project.snapshot_ref(&main).unwrap(), Some(newer.id));

    let recipient = "retarget".parse().unwrap();
    project
        .fork_snapshot(
            &recipient,
            &ravel::snapshots::SnapshotSelector::Id(newer.id),
        )
        .unwrap();
    let newer_id = newer.id.to_string();
    let mut retarget = vec![
        "patch",
        "prepare-project-set",
        output.to_str().unwrap(),
        "--expect-set",
        set,
        "--ref",
        "retarget",
        "--expect",
        &newer_id,
        "--message",
        "Carry the exact edits without reverting unrelated history",
        "--author-name",
        "Fixture",
        "--author-email",
        "fixture@example.test",
    ];
    assert!(!cli(&project_dir, &retarget).status.success());
    retarget.push("--retarget");
    let merged = json(cli(&project_dir, &retarget))["intent"].clone();
    assert_eq!(merged["patch_source_snapshot"], base_id);
    assert_eq!(merged["expected"], newer_id);
    assert_eq!(merged["snapshot"]["parents"], serde_json::json!([newer_id]));
    let operation = merged["operation"].as_str().unwrap();
    let stored_base: Vec<u8> = db
        .query_row(
            "SELECT source FROM snapshot_patch_bases WHERE operation=?1",
            [operation],
            |row| row.get(0),
        )
        .unwrap();
    db.execute(
        "DELETE FROM snapshot_patch_bases WHERE operation=?1",
        [operation],
    )
    .unwrap();
    assert!(
        !cli(&project_dir, &["project", "snapshot", "resume", operation])
            .status
            .success()
    );
    assert_eq!(project.snapshot_ref(&recipient).unwrap(), Some(newer.id));
    db.execute(
        "INSERT INTO snapshot_patch_bases VALUES(?1,?2)",
        rusqlite::params![operation, stored_base],
    )
    .unwrap();
    let merged = project.resume_snapshot(operation.parse().unwrap()).unwrap();
    let combined = root.join("rebased-edit-set");
    project
        .materialize_snapshot(
            &ravel::snapshots::SnapshotSelector::Id(merged.id),
            &combined,
        )
        .unwrap();
    assert_eq!(
        fs::read(combined.join("work/app/untouched")).unwrap(),
        b"independent newer commit"
    );
    assert_eq!(
        fs::read(combined.join("work/app/src/selected")).unwrap(),
        b"app edited away from the project"
    );
    assert_eq!(
        fs::read(combined.join("work/lib/src/obsolete/replacement")).unwrap(),
        b"expanded formerly ordinary path"
    );

    let unrelated = "unrelated".parse().unwrap();
    let unrelated_draft = project
        .prepare_snapshot(&unrelated, None, &BTreeMap::new())
        .unwrap();
    let unrelated_tip = project.resume_snapshot(unrelated_draft.operation).unwrap();
    assert!(unrelated_tip.parents.is_empty());
    let unrelated_id = unrelated_tip.id.to_string();
    let mut no_ancestry = retarget.clone();
    no_ancestry[6] = "unrelated";
    no_ancestry[8] = &unrelated_id;
    let absence = cli(&project_dir, &no_ancestry);
    assert!(!absence.status.success());
    assert!(String::from_utf8_lossy(&absence.stderr).contains("not an ancestor"));
    assert_eq!(project.snapshot_ref(&main).unwrap(), Some(newer.id));
    for (ordinal, (name, location, owner, old, _)) in owners.iter().enumerate() {
        let head = if ordinal == 0 { advanced } else { *old };
        assert_eq!(owner.read_branch(&main).unwrap(), Some(head));
        assert!(owner.staged_entries().unwrap().is_empty());
        if ordinal == 2 {
            break;
        }
        fs::write(
            location.join("untouched"),
            b"independent dirty recipient bytes",
        )
        .unwrap();
        let item = done["patches"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["name"] == *name)
            .unwrap();
        let patch = output.join(item["file"].as_str().unwrap());
        owner
            .stage_patch_selected(&patch, &Revision::Commit(head), false)
            .unwrap();
        let after = owner
            .commit_staged(
                &main,
                identity.clone(),
                b"adopt tested scoped patch".to_vec(),
            )
            .unwrap();
        let into = root.join(format!("checked-{name}"));
        owner
            .materialize_paths(&Revision::Commit(after), &into, &["src".parse().unwrap()])
            .unwrap();
        if ordinal == 0 {
            assert_eq!(
                fs::read(into.join("src/selected")).unwrap(),
                b"app edited away from the project"
            );
            assert!(into.join("src/obsolete").exists());
        } else {
            assert_eq!(fs::read(into.join("src/new")).unwrap(), b"library addition");
            assert_eq!(
                fs::read(into.join("src/obsolete/replacement")).unwrap(),
                b"expanded formerly ordinary path"
            );
        }
        assert_eq!(
            fs::read(location.join("untouched")).unwrap(),
            b"independent dirty recipient bytes"
        );
    }
    let conflict = "conflict".parse().unwrap();
    project
        .fork_snapshot(&conflict, &ravel::snapshots::SnapshotSelector::Id(newer.id))
        .unwrap();
    let competing = project
        .prepare_snapshot(
            &conflict,
            Some(newer.id),
            &BTreeMap::from([("app".to_owned(), Revision::Current)]),
        )
        .unwrap();
    let competing = project.resume_snapshot(competing.operation).unwrap();
    let competing_id = competing.id.to_string();
    let mut chosen = retarget;
    chosen[6] = "conflict";
    chosen[8] = &competing_id;
    let refused = cli(&project_dir, &chosen);
    assert!(
        !refused.status.success(),
        "a changed selected preimage was unexpectedly reapplied"
    );
    assert_eq!(project.snapshot_ref(&conflict).unwrap(), Some(competing.id));
    assert_eq!(project.snapshot_ref(&main).unwrap(), Some(newer.id));
}

#[test]
fn wide_project_edit_manifest_keeps_exact_absence_boundaries_when_captured_offline() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let owner_at = root.join("owner");
    let project_at = root.join("project");
    let detached = root.join("detached");
    let patches = root.join("patches");
    fs::create_dir(&owner_at).unwrap();
    fs::create_dir(&project_at).unwrap();
    let owner = Repository::initialize(&owner_at).unwrap();
    let branch = "main".parse().unwrap();
    let mut paths = Vec::new();
    for n in 0..70 {
        let path = format!("leaf-{n:02}.txt");
        fs::write(owner_at.join(&path), format!("old {n}\n")).unwrap();
        paths.push(path);
    }
    owner
        .stage_files(paths.iter().map(|x| x.parse().unwrap()).collect())
        .unwrap();
    owner
        .commit_staged(
            &branch,
            Identity {
                name: b"Fixture".to_vec(),
                email: b"fixture@example.test".to_vec(),
                seconds: 150,
                offset_minutes: 0,
            },
            b"Baseline for wide offline authoring".to_vec(),
        )
        .unwrap();
    let project = Project::initialize(&project_at, "wide-authoring").unwrap();
    let component = project
        .add_component(
            &owner,
            ComponentSpec {
                name: "app".into(),
                mount: "owners/app".into(),
                role: "source".into(),
                requires: Vec::new(),
            },
        )
        .unwrap();
    let original = project
        .prepare_snapshot(&branch, None, &BTreeMap::new())
        .unwrap();
    let baseline = project.resume_snapshot(original.operation).unwrap();
    let input = root.join("paths.txt");
    let mut input_paths = String::new();
    for path in &paths[..68] {
        input_paths.push_str("owners/app/");
        input_paths.push_str(path);
        input_paths.push_str("\r\n");
    }
    let paths = input_paths;
    fs::write(&input, &paths).unwrap();
    let id = baseline.id.to_string();
    let begin = [
        "patch",
        "project-slice",
        "--snapshot",
        &id,
        "--paths-from",
        input.to_str().unwrap(),
        "--into",
        detached.to_str().unwrap(),
        "--paths-byte-budget",
    ];
    let execute = |allowed: usize| {
        let mut args = begin.to_vec();
        let allowance = allowed.to_string();
        args.push(&allowance);
        cli(&project_at, &args)
    };
    assert!(!execute(paths.len() - 1).status.success() && !detached.exists());
    let selection = json(execute(paths.len()))["project_edit_slice"].clone();
    assert_eq!(
        selection["components"][0]["paths"]
            .as_array()
            .unwrap()
            .len(),
        68
    );
    let files = detached.join(component.id.to_string()).join("files");
    assert!(!files.join("leaf-68.txt").exists());
    fs::write(files.join("leaf-15.txt"), b"new, exact text").unwrap();
    let edit = selection["id"].as_str().unwrap();
    let capture = || {
        cli(
            root,
            &[
                "patch",
                "capture-project-slice",
                detached.to_str().unwrap(),
                "--expect-slice",
                edit,
                "--compact",
                "--into",
                patches.to_str().unwrap(),
            ],
        )
    };
    fs::rename(&owner_at, root.join("inactive-owner")).unwrap();
    fs::rename(&project_at, root.join("inactive-project")).unwrap();
    fs::write(files.join("leaf-68.txt"), b"unselected input").unwrap();
    assert!(!capture().status.success() && !patches.exists());
    fs::remove_file(files.join("leaf-68.txt")).unwrap();
    let got = json(capture());
    let changes = &got["project_patches"]["patches"][0]["patch"];
    assert_eq!(changes["paths"], 1);
    assert_eq!(changes["source_from"], baseline.pins[0].commit.to_string());
    assert!(patches.join("patches.json").is_file());
}
