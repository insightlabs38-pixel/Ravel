use ravel::{
    format::Identity,
    object::ObjectId,
    project::{ComponentSpec, Project},
    repository::Repository,
    selector::Revision,
    snapshots::SnapshotSelector,
};
use std::{collections::BTreeMap, fs, path::Path, process::Command};

const PIPELINE: &str = r#"
schema=1
name='impact'
[[tasks]]
name='prereq'
argv=['false']
inputs=['tools']
[[tasks]]
name='app'
argv=['false']
inputs=['APP']
needs=['prereq']
[[tasks]]
name='other'
argv=['false']
inputs=['app-extra']
needs=['prereq']
[[tasks]]
name='downstream'
argv=['false']
inputs=['delivery']
needs=['app']
[[tasks]]
name='always'
argv=['false']
"#;

fn commit(repo: &Repository, content: &[(&str, &str)]) -> ObjectId {
    let mut paths = Vec::new();
    for &(name, data) in content {
        let path = repo.info().root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, data).unwrap();
        paths.push(name.parse().unwrap());
    }
    repo.stage_files(paths).unwrap();
    repo.commit_staged(
        &"main".parse().unwrap(),
        Identity {
            name: b"A".to_vec(),
            email: b"a@example.test".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        },
        b"fixture".to_vec(),
    )
    .unwrap()
}
fn child(root: &Path, name: &str) -> std::path::PathBuf {
    let p = root.join(name);
    fs::create_dir(&p).unwrap();
    p
}
fn reasons(impact: &ravel::impact::Impact) -> BTreeMap<&str, (&str, bool)> {
    impact
        .tasks
        .iter()
        .map(|t| (t.name.as_str(), (t.reason, t.selected)))
        .collect()
}

#[test]
fn impact_follows_changes_forward_and_only_required_prerequisites_back() {
    let t = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(t.path()).unwrap();
    let base = commit(
        &repo,
        &[
            ("pipeline.toml", PIPELINE),
            ("app/nested/f", "before"),
            ("app-extra/f", "other"),
            ("tools/linker", "linker"),
        ],
    );
    let head = commit(&repo, &[("app/nested/f", "after")]);
    fs::write(t.path().join("app-extra/f"), "uncommitted").unwrap();
    let impact = repo
        .pipeline_impact(
            &Revision::Commit(head),
            &Revision::Commit(base),
            &"pipeline.toml".parse().unwrap(),
        )
        .unwrap();
    assert_eq!(impact.changed_regions, ["app/nested/f"]);
    assert!(!impact.full);
    let why = reasons(&impact);
    assert_eq!(why["app"], ("declared input changed", true));
    assert_eq!(why["prereq"], ("prerequisite of selected task", true));
    assert_eq!(why["downstream"], ("impacted dependency", true));
    assert_eq!(why["other"], ("no matched input or dependency", false));
    assert_eq!(why["always"], ("undeclared inputs", true));
    let cli = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .args(["--json", "--at"])
        .arg(t.path())
        .args([
            "pipeline",
            "impact",
            "pipeline.toml",
            "--baseline",
            &base.to_string(),
        ])
        .output()
        .unwrap();
    assert!(
        cli.status.success(),
        "{}",
        String::from_utf8_lossy(&cli.stderr)
    );
    let out: serde_json::Value = serde_json::from_slice(&cli.stdout).unwrap();
    assert_eq!(out["executed"], false);
    assert_eq!(out["impact"]["target"], head.to_string());
    assert!(!t.path().join(".ravel/runtime").exists());

    let moved = commit(&repo, &[("app-extra/deep/file", "new subtree")]);
    let expanded = repo
        .pipeline_impact(
            &Revision::Commit(moved),
            &Revision::Commit(head),
            &"pipeline.toml".parse().unwrap(),
        )
        .unwrap();
    assert_eq!(expanded.changed_regions, ["app-extra/deep"]);
    let why = reasons(&expanded);
    assert!(why["other"].1);
    assert!(!why["app"].1);
    let new_config = commit(
        &repo,
        &[("pipeline.toml", &format!("{PIPELINE}\n# new config\n"))],
    );
    let changed = repo
        .pipeline_impact(
            &Revision::Commit(new_config),
            &Revision::Commit(base),
            &"pipeline.toml".parse().unwrap(),
        )
        .unwrap();
    assert!(changed.full && changed.tasks.iter().all(|t| t.selected));
    assert_eq!(
        changed.fallback,
        Some("pipeline definition changed or is unavailable at baseline")
    );

    let reverse = repo
        .pipeline_impact(
            &Revision::Commit(head),
            &Revision::Commit(new_config),
            &"pipeline.toml".parse().unwrap(),
        )
        .unwrap();
    assert!(reverse.full && reverse.tasks.iter().all(|t| t.selected));
}
#[test]
fn project_impact_uses_mounted_pins_and_falls_back_on_composition_changes() {
    let t = tempfile::tempdir().unwrap();
    let app = Repository::initialize(&child(t.path(), "app")).unwrap();
    let lib = Repository::initialize(&child(t.path(), "lib")).unwrap();
    let definition = PIPELINE.replace("inputs=['APP']", "inputs=['libraries/lib/f']");
    commit(&app, &[("pipeline.toml", &definition)]);
    commit(&lib, &[("f", "old")]);
    let project = Project::initialize(&child(t.path(), "project"), "platform").unwrap();
    for (name, mount, repo) in [("app", "app", &app), ("lib", "libraries/lib", &lib)] {
        project
            .add_component(
                repo,
                ComponentSpec {
                    name: name.into(),
                    mount: mount.into(),
                    role: "source".into(),
                    requires: Vec::new(),
                },
            )
            .unwrap();
    }
    let branch = "main".parse().unwrap();
    let prepared = project
        .prepare_snapshot(&branch, None, &BTreeMap::new())
        .unwrap();
    let base = project.resume_snapshot(prepared.operation).unwrap();
    commit(&lib, &[("f", "new")]);
    let next = project
        .prepare_snapshot(
            &branch,
            Some(base.id),
            &BTreeMap::from([("lib".into(), Revision::Current)]),
        )
        .unwrap();
    let target = project.resume_snapshot(next.operation).unwrap();
    let base_selector = SnapshotSelector::Id(base.id);
    let target_selector = SnapshotSelector::Ref(branch);
    let impact = project
        .pipeline_impact(
            &target_selector,
            &base_selector,
            "app",
            &"pipeline.toml".parse().unwrap(),
        )
        .unwrap();
    assert_eq!(impact.changed_regions, ["libraries/lib/f"]);
    assert!(reasons(&impact)["app"].1);
    assert!(!reasons(&impact)["other"].1);
    project.remove_component("lib").unwrap();
    let branch = "main".parse().unwrap();
    let next = project
        .prepare_snapshot(&branch, Some(target.id), &BTreeMap::new())
        .unwrap();
    project.resume_snapshot(next.operation).unwrap();
    let fallback = project
        .pipeline_impact(
            &target_selector,
            &base_selector,
            "app",
            &"pipeline.toml".parse().unwrap(),
        )
        .unwrap();
    assert_eq!(fallback.fallback, Some("Project composition changed"));
    assert!(fallback.full && fallback.tasks.iter().all(|t| t.selected));
}

#[cfg(unix)]
#[test]
fn focused_cli_runs_only_selected_tasks_and_persists_distinct_coverage() {
    let t = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(t.path()).unwrap();
    let definition = "schema=1\nname='site'\n[[tasks]]\nname='site'\nargv=['cp','page','index.html']\ninputs=['page']\noutputs=['index.html']\n[[tasks]]\nname='other'\nargv=['false']\ninputs=['foreign']\n";
    let base = commit(&repo, &[("pipeline.toml", definition), ("page", "older")]);
    let head = commit(&repo, &[("page", "pinned")]);
    fs::write(t.path().join("page"), "not committed").unwrap();
    let cli = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .args(["--json", "--at"])
            .arg(t.path())
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()
    };
    let v = cli(&[
        "pipeline",
        "run",
        "pipeline.toml",
        "--trusted-host",
        "--focus-from",
        &base.to_string(),
    ]);
    let r = &v["run"];
    let id = r["id"].as_str().unwrap();
    assert_eq!(r["history"], head.to_string());
    assert_eq!(r["impact"]["baseline"], base.to_string());
    assert_eq!(r["state"], "succeeded");
    assert_eq!(r["full_coverage"], false);
    assert_eq!(r["attempts"][0]["task"], "other");
    assert_eq!(r["attempts"][0]["state"], "skipped");
    assert_eq!(r["attempts"][1]["state"], "succeeded");
    assert_eq!(cli(&["pipeline", "status", id]), v);
    let store = ravel::run_store::RunStore::open(&t.path().join(".ravel"), false).unwrap();
    let artifact = store
        .run_artifacts(id.parse().unwrap())
        .unwrap()
        .pop()
        .unwrap()
        .1;
    let output = t.path().join("export");
    store
        .materialize_artifact(artifact.id.parse().unwrap(), &output)
        .unwrap();
    assert_eq!(fs::read(output.join("index.html")).unwrap(), b"pinned");
    assert_eq!(fs::read(t.path().join("page")).unwrap(), b"not committed");

    let clean = cli(&[
        "pipeline",
        "run",
        "pipeline.toml",
        "--trusted-host",
        "--focus-from",
        &head.to_string(),
    ]);
    assert_eq!(clean["run"]["state"], "succeeded");
    assert_eq!(clean["run"]["full_coverage"], false);
    assert!(
        clean["run"]["attempts"]
            .as_array()
            .unwrap()
            .iter()
            .all(|task| task["state"] == "skipped")
    );
    assert!(
        !store
            .root()
            .join(clean["run"]["id"].as_str().unwrap())
            .join("source")
            .exists()
    );
}

#[test]
fn schema_two_runs_reopen_and_migrate_without_reclassifying_old_receipts() {
    let t = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(t.path()).unwrap();
    commit(&repo, &[("pipeline.toml", PIPELINE)]);
    let plan = repo
        .pipeline_plan(&Revision::Current, &"pipeline.toml".parse().unwrap())
        .unwrap();
    let meta = t.path().join(".ravel");
    let runtime = ravel::run_store::RunStore::open(&meta, true).unwrap();
    let id = runtime.record(&plan).unwrap();
    let database = rusqlite::Connection::open(runtime.root().join("state.sqlite")).unwrap();
    database
        .execute_batch(
            "ALTER TABLE runs DROP COLUMN retry_of;
             ALTER TABLE runs DROP COLUMN impact;
             PRAGMA user_version=2;",
        )
        .unwrap();
    drop(database);

    let legacy = ravel::run_store::RunStore::open(&meta, false).unwrap();
    assert!(legacy.receipt(id).unwrap().full_coverage);
    let legacy_second = legacy.record(&plan).unwrap();
    let reopened = ravel::run_store::RunStore::open(&meta, true).unwrap();
    for old in [id, legacy_second] {
        let receipt = reopened.receipt(old).unwrap();
        assert!(receipt.full_coverage);
        assert!(receipt.impact.is_none());
        assert!(receipt.retry_of.is_none());
        assert_eq!(receipt.history, plan.history.to_string());
        assert_eq!(receipt.state, "planned");
    }
}

#[test]
fn very_wide_changed_region_falls_back_instead_of_truncating_the_decision() {
    use ravel::format::{MetadataObject, Mode, TreeEntry};
    let t = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(t.path()).unwrap();
    let base = commit(&repo, &[("pipeline.toml", PIPELINE)]);
    let mut updated = repo
        .inspect_revision(&Revision::Commit(base))
        .unwrap()
        .commit;
    let stable = repo
        .pool()
        .get_metadata(updated.root, ravel::format::Kind::Tree)
        .unwrap();
    let MetadataObject::Tree(mut rows) = stable else {
        panic!("missing fixture tree")
    };
    let content = rows[0].child;
    rows.extend((0..4097).map(|i| TreeEntry {
        name: format!("a{i:04}").into_bytes(),
        mode: Mode::File,
        child: content,
    }));
    rows.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    updated.root = repo
        .pool()
        .put_metadata(&MetadataObject::Tree(rows))
        .unwrap();
    updated.parents = vec![base];
    let after = repo
        .pool()
        .put_metadata(&MetadataObject::Commit(updated))
        .unwrap();
    let impact = repo
        .pipeline_impact(
            &Revision::Commit(after),
            &Revision::Commit(base),
            &"pipeline.toml".parse().unwrap(),
        )
        .unwrap();
    assert!(impact.full);
    assert!(impact.changed_regions.is_empty());
    assert!(impact.tasks.iter().all(|task| task.selected));
    assert_eq!(
        impact.fallback,
        Some("complete path impact could not be proven")
    );
}

#[test]
fn prepared_project_impact_uses_the_recorded_parent_and_never_creates_evidence() {
    let t = tempfile::tempdir().unwrap();
    let app = Repository::initialize(&child(t.path(), "app")).unwrap();
    let lib = Repository::initialize(&child(t.path(), "lib")).unwrap();
    let definition = PIPELINE.replace("inputs=['APP']", "inputs=['libraries/lib/f']");
    commit(&app, &[("pipeline.toml", &definition)]);
    commit(&lib, &[("f", "initial")]);
    let dir = child(t.path(), "project");
    let project = Project::initialize(&dir, "proposal-impact").unwrap();
    for (name, mount, repo) in [("app", "app", &app), ("lib", "libraries/lib", &lib)] {
        project
            .add_component(
                repo,
                ComponentSpec {
                    name: name.into(),
                    mount: mount.into(),
                    role: "source".into(),
                    requires: Vec::new(),
                },
            )
            .unwrap();
    }
    let main = "main".parse().unwrap();
    let path = "pipeline.toml".parse().unwrap();
    let prepared = project
        .prepare_snapshot(&main, None, &BTreeMap::new())
        .unwrap();
    let initial = project
        .proposal_pipeline_impact(prepared.operation, "app", &path)
        .unwrap();
    assert!(initial.full);
    assert_eq!(
        initial.fallback,
        Some("initial proposal has no baseline Snapshot")
    );
    let base = project.resume_snapshot(prepared.operation).unwrap();
    assert!(
        project
            .proposal_pipeline_impact(prepared.operation, "app", &path)
            .is_err()
    );

    let lib_pin = commit(&lib, &[("f", "proposal")]);
    let request = project
        .prepare_snapshot(
            &main,
            Some(base.id),
            &BTreeMap::from([("lib".into(), Revision::Commit(lib_pin))]),
        )
        .unwrap();
    let operation = request.operation.to_string();
    let cli = |arguments: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .args(["--json", "--at"])
            .arg(&dir)
            .args([
                "pipeline",
                "impact",
                "pipeline.toml",
                "--proposal",
                &operation,
                "--component",
                "app",
            ])
            .args(arguments)
            .output()
            .unwrap()
    };
    let old = cli(&[]);
    assert!(
        old.status.success(),
        "{}",
        String::from_utf8_lossy(&old.stderr)
    );
    let view: serde_json::Value = serde_json::from_slice(&old.stdout).unwrap();
    assert_eq!(view["executed"], false);
    assert_eq!(view["impact"]["baseline"], base.id.to_string());
    assert_eq!(view["impact"]["target"], request.snapshot.id.to_string());
    assert_eq!(
        view["impact"]["changed_regions"],
        serde_json::json!(["libraries/lib/f"])
    );
    let why = project
        .proposal_pipeline_impact(request.operation, "app", &path)
        .unwrap();
    assert!(reasons(&why)["app"].1);
    assert!(!reasons(&why)["other"].1);
    assert!(!cli(&["--baseline", &base.id.to_string()]).status.success());

    let changed = commit(
        &app,
        &[("pipeline.toml", &format!("{definition}\n# changed\n"))],
    );
    let newer = project
        .prepare_snapshot(
            &main,
            Some(base.id),
            &BTreeMap::from([("app".into(), Revision::Commit(changed))]),
        )
        .unwrap();
    let fallback = project
        .proposal_pipeline_impact(newer.operation, "app", &path)
        .unwrap();
    assert!(fallback.full);
    assert_eq!(
        fallback.fallback,
        Some("pipeline definition changed or is unavailable at baseline")
    );
    let published = project.resume_snapshot(newer.operation).unwrap();
    assert_ne!(published.id, base.id);
    fs::write(lib.info().root.join("f"), "dirty").unwrap();
    assert_eq!(cli(&[]).stdout, old.stdout);
    assert_eq!(project.snapshot_ref(&main).unwrap(), Some(published.id));
    assert!(!dir.join(".ravel-project/runtime").exists());
    assert!(project.abort_snapshot(request.operation).unwrap());
    assert!(!cli(&[]).status.success());
}

#[test]
#[cfg(unix)]
fn project_focus_follows_exact_transitive_component_dependencies_without_authority() {
    let t = tempfile::tempdir().unwrap();
    let headers = Repository::initialize(&child(t.path(), "headers")).unwrap();
    let api = Repository::initialize(&child(t.path(), "api")).unwrap();
    let app = Repository::initialize(&child(t.path(), "app")).unwrap();
    let other = Repository::initialize(&child(t.path(), "other")).unwrap();
    let definition = r#"
schema=1
name='native'
[[tasks]]
name='application'
argv=['cp','libs/headers/f','review.txt']
inputs=['APPS/Application/src']
outputs=['review.txt']
[[tasks]]
name='api'
argv=['true']
inputs=['libs/api']
[[tasks]]
name='headers'
argv=['true']
inputs=['libs/headers/f']
[[tasks]]
name='unrelated'
argv=['false']
inputs=['apps/application-extra']
"#;
    commit(&headers, &[("f", "old")]);
    commit(&api, &[("api", "old")]);
    commit(&app, &[("pipeline.toml", definition), ("src/main", "here")]);
    commit(&other, &[("src/tool", "elsewhere")]);
    let project = Project::initialize(&child(t.path(), "product"), "product").unwrap();
    for (repo, name, mount, requires) in [
        (&headers, "headers", "libs/headers", vec![]),
        (&api, "api", "libs/api", vec!["headers".into()]),
        (&app, "app", "apps/application", vec!["api".into()]),
        (&other, "other", "apps/application-extra", vec![]),
    ] {
        project
            .add_component(
                repo,
                ComponentSpec {
                    name: name.into(),
                    mount: mount.into(),
                    role: "source".into(),
                    requires,
                },
            )
            .unwrap();
    }
    let branch = "main".parse().unwrap();
    let intent = project
        .prepare_snapshot(&branch, None, &BTreeMap::new())
        .unwrap();
    let base = project.resume_snapshot(intent.operation).unwrap();
    commit(&headers, &[("f", "replacement")]);
    let prepared = project
        .prepare_snapshot(
            &branch,
            Some(base.id),
            &BTreeMap::from([("headers".into(), Revision::Current)]),
        )
        .unwrap();
    let prepared_impact = project
        .proposal_pipeline_impact(prepared.operation, "app", &"pipeline.toml".parse().unwrap())
        .unwrap();
    assert!(!prepared_impact.full);
    assert_eq!(prepared_impact.changed_regions, ["libs/headers/f"]);
    let why = reasons(&prepared_impact);
    assert_eq!(
        why["application"],
        ("required Project component changed", true)
    );
    assert_eq!(why["api"], ("required Project component changed", true));
    assert_eq!(why["headers"], ("declared input changed", true));
    assert!(!why["unrelated"].1);
    assert_eq!(
        prepared_impact
            .tasks
            .iter()
            .find(|t| t.name == "application")
            .unwrap()
            .trigger
            .as_deref(),
        Some("libs/headers")
    );
    let after = project.resume_snapshot(prepared.operation).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .args(["--json", "--at"])
        .arg(&project.info().root)
        .args([
            "pipeline",
            "run",
            "pipeline.toml",
            "--snapshot",
            &after.id.to_string(),
            "--component",
            "app",
            "--trusted-host",
            "--focus-from",
            &base.id.to_string(),
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(output["run"]["state"], "succeeded");
    assert_eq!(output["run"]["full_coverage"], false);
    let store =
        ravel::run_store::RunStore::open(&project.info().root.join(".ravel-project"), false)
            .unwrap();
    let id = output["run"]["id"].as_str().unwrap().parse().unwrap();
    let (_, artifact) = store.run_artifacts(id).unwrap().pop().unwrap();
    let artifact_files = t.path().join("review");
    store
        .materialize_artifact(artifact.id.parse().unwrap(), &artifact_files)
        .unwrap();
    assert_eq!(
        fs::read(artifact_files.join("review.txt")).unwrap(),
        b"replacement"
    );
}

#[test]
#[cfg(unix)]
fn retained_c_depfile_expands_exact_project_impact_but_never_grants_coverage() {
    let t = tempfile::tempdir().unwrap();
    let app = Repository::initialize(&child(t.path(), "app")).unwrap();
    let library = Repository::initialize(&child(t.path(), "library")).unwrap();
    let project = Project::initialize(&child(t.path(), "product"), "product").unwrap();
    let definition = r#"
schema=1
name='observed-c'
[[tasks]]
name='prepare'
argv=['true']
inputs=['build-settings']
[[tasks]]
name='compile'
argv=['cc','-MMD','-MP','-MF','found.d','-MT','object.o','-MT','found.d','-Ilib','-c','app/front.c','-o','object.o']
inputs=['app']
outputs=['found.d','object.o']
needs=['prepare']
[[tasks]]
name='review'
argv=['true']
inputs=['review']
needs=['compile']
[[tasks]]
name='unrelated'
argv=['true']
inputs=['other']
needs=['prepare']
"#;
    commit(
        &app,
        &[
            ("pipeline.toml", definition),
            (
                "front.c",
                "#include \"base header.h\"\nint f(void) { return BASE; }\n",
            ),
        ],
    );
    commit(
        &library,
        &[
            ("base header.h", "#define BASE 10\n"),
            ("unused.h", "#define UNUSED 0\n"),
        ],
    );
    for (repo, name) in [(&app, "app"), (&library, "lib")] {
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
    let branch = "main".parse().unwrap();
    let initial = project
        .prepare_snapshot(&branch, None, &BTreeMap::new())
        .unwrap();
    let base = project.resume_snapshot(initial.operation).unwrap();
    let cli = |args: &[&str]| {
        let result = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .args(["--json", "--at"])
            .arg(&project.info().root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        serde_json::from_slice::<serde_json::Value>(&result.stdout).unwrap()
    };
    let compiled = cli(&[
        "pipeline",
        "run",
        "pipeline.toml",
        "--component",
        "app",
        "--snapshot",
        &base.id.to_string(),
        "--trusted-host",
    ]);
    let run = compiled["run"]["id"].as_str().unwrap();
    assert_eq!(compiled["run"]["full_coverage"], true);

    let publish = |before| {
        let prepared = project
            .prepare_snapshot(
                &branch,
                Some(before),
                &BTreeMap::from([("lib".into(), Revision::Current)]),
            )
            .unwrap();
        project.resume_snapshot(prepared.operation).unwrap()
    };
    commit(&library, &[("unused.h", "#define UNUSED 1\n")]);
    let control = publish(base.id);
    commit(&library, &[("base header.h", "#define BASE 34\n")]);
    let next = publish(control.id);

    let impact = |base: ObjectId, next: ObjectId, observed: bool| {
        let a = base.to_string();
        let b = next.to_string();
        let mut args = vec![
            "pipeline",
            "impact",
            "pipeline.toml",
            "--component",
            "app",
            "--snapshot",
            &b,
            "--baseline",
            &a,
        ];
        if observed {
            args.extend(["--observed-from", run, "--depfile", "compile=found.d"]);
        }
        cli(&args)
    };
    let explanation = |report: &serde_json::Value, task: &str| {
        report["impact"]["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|value| value["name"] == task)
            .unwrap()
            .clone()
    };
    let without = impact(base.id, next.id, false);
    assert_eq!(explanation(&without, "compile")["selected"], false);
    let disjoint = impact(base.id, control.id, true);
    assert_eq!(explanation(&disjoint, "compile")["selected"], false);
    assert_eq!(disjoint["observed"][0]["inputs"], 2);
    let with = impact(base.id, next.id, true);
    assert_eq!(with["executed"], false);
    assert_eq!(with["observed"][0]["run"], run);
    assert_eq!(
        explanation(&with, "compile")["reason"],
        "observed compiler input changed"
    );
    assert_eq!(
        explanation(&with, "compile")["trigger"],
        "lib/base header.h"
    );
    assert_eq!(
        explanation(&with, "prepare")["reason"],
        "prerequisite of selected task"
    );
    assert_eq!(
        explanation(&with, "review")["reason"],
        "impacted dependency"
    );
    assert_eq!(explanation(&with, "unrelated")["selected"], false);
    assert_eq!(impact(control.id, next.id, true)["impact"]["full"], true);

    let store =
        ravel::run_store::RunStore::open(&project.info().root.join(".ravel-project"), false)
            .unwrap();
    assert_eq!(store.recent(10).unwrap().len(), 1);
    let run_focused = |from: ObjectId, target: ObjectId| {
        cli(&[
            "pipeline",
            "run",
            "pipeline.toml",
            "--component",
            "app",
            "--snapshot",
            &target.to_string(),
            "--trusted-host",
            "--focus-from",
            &from.to_string(),
            "--observed-from",
            run,
            "--depfile",
            "compile=found.d",
        ])
    };
    let selected = run_focused(base.id, next.id);
    let selection = &selected["run"];
    assert_eq!(selection["full_coverage"], false);
    assert_eq!(selection["impact"]["full"], false);
    assert_eq!(selection["impact"]["observed"], with["observed"]);
    let attempts: BTreeMap<_, _> = selection["attempts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| (a["task"].as_str().unwrap(), a["state"].as_str().unwrap()))
        .collect();
    assert_eq!(
        attempts,
        BTreeMap::from([
            ("compile", "succeeded"),
            ("prepare", "succeeded"),
            ("review", "succeeded"),
            ("unrelated", "skipped"),
        ])
    );
    let id = selection["id"].as_str().unwrap();
    let status = cli(&["pipeline", "status", id, "--project"]);
    assert_eq!(
        &status["run"], selection,
        "the observation must remain exact after reopening"
    );
    let fallback = run_focused(control.id, next.id);
    assert_eq!(fallback["run"]["impact"]["full"], true);
    assert_eq!(fallback["run"]["full_coverage"], false);
    assert!(
        fallback["run"]["attempts"]
            .as_array()
            .unwrap()
            .iter()
            .all(|t| t["state"] == "succeeded")
    );
    let empty = run_focused(base.id, control.id);
    assert_eq!(empty["run"]["full_coverage"], false);
    assert!(
        empty["run"]["attempts"]
            .as_array()
            .unwrap()
            .iter()
            .all(|t| t["state"] == "skipped")
    );
    commit(&library, &[("unused.h", "#define UNUSED 2\n")]);
    let later = publish(next.id);
    let non_authoritative = cli(&[
        "pipeline",
        "impact",
        "pipeline.toml",
        "--component",
        "app",
        "--snapshot",
        &later.id.to_string(),
        "--baseline",
        &next.id.to_string(),
        "--observed-from",
        id,
        "--depfile",
        "compile=found.d",
    ]);
    assert_eq!(non_authoritative["impact"]["full"], true);
    assert!(non_authoritative["observed"].is_null());
    let outputs = store.run_artifacts(run.parse().unwrap()).unwrap();
    let dep = &outputs
        .iter()
        .find(|(task, _)| task == "compile")
        .unwrap()
        .1
        .entries
        .iter()
        .find(|entry| entry.path == "found.d")
        .unwrap()
        .blob;
    fs::write(
        store
            .root()
            .join("artifact-pool/objects")
            .join(&dep[..2])
            .join(&dep[2..]),
        b"corrupt",
    )
    .unwrap();
    let unavailable = impact(base.id, next.id, true);
    assert_eq!(unavailable["impact"]["full"], true);
    assert_eq!(unavailable["executed"], false);
}

#[cfg(unix)]
#[test]
fn focused_project_run_can_omit_an_offline_unaffected_owner() {
    focused_project_projection(1, 1);
}

#[cfg(unix)]
#[test]
fn focused_project_run_projects_more_than_a_thousand_declared_paths() {
    focused_project_projection(9, 120);
}

#[cfg(unix)]
fn focused_project_projection(tasks: usize, input_count: usize) {
    use ravel::{
        format::Identity,
        project::{ComponentSpec, Project},
        repository::Repository,
        run_store::RunStore,
        selector::Revision,
    };
    use std::{collections::BTreeMap, fmt::Write as _, fs, process::Command};

    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("project");
    fs::create_dir(&project_root).unwrap();
    let project = Project::initialize(&project_root, "focused").unwrap();
    let branch = "main".parse().unwrap();
    let id = Identity {
        name: b"Example".to_vec(),
        email: b"e@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let files: Vec<Vec<_>> = (0..tasks)
        .map(|i| {
            (0..input_count)
                .map(|j| format!("group-{i:02}/input-{j:03}.txt"))
                .collect()
        })
        .collect();
    let mut definition = r#"schema=1
name="focused"
isolated_jobs=2
[[tasks]]
name="docs"
argv=["/bin/sh","-ec","cp deps/offline/input.txt manual"]
inputs=["deps/offline/input.txt"]
outputs=["manual"]
deterministic_host_cache=true
"#
    .to_owned();
    for (i, inputs) in files.iter().enumerate() {
        let mut script = "test ! -e deps/offline; test ! -e apps/site/unrelated; ".to_owned();
        if tasks > 1 {
            let other = &files[(i + 1) % tasks][0];
            write!(script, "test ! -e apps/site/{other}; ").unwrap();
        }
        for path in inputs {
            write!(script, "test -f apps/site/{path}; ").unwrap();
        }
        write!(script, "cp apps/site/{} out", inputs[0]).unwrap();
        let selected: Vec<_> = inputs
            .iter()
            .map(|path| format!("apps/site/{path}"))
            .collect();
        writeln!(
            definition,
            r#"[[tasks]]
name="site-{i:02}"
argv={}
inputs={}
outputs=["out"]
deterministic_host_cache=true"#,
            serde_json::json!(["/bin/sh", "-ec", script]),
            serde_json::json!(selected),
        )
        .unwrap();
    }
    let mut keep = None;
    for (name, mount) in [("site", "apps/site"), ("docs", "deps/offline")] {
        let path = temp.path().join(name);
        fs::create_dir(&path).unwrap();
        let repo = Repository::initialize(&path).unwrap();
        let stage = if name == "site" {
            fs::write(path.join("pipeline.toml"), &definition).unwrap();
            fs::write(path.join("unrelated"), b"not an input").unwrap();
            let mut stage = vec![
                "pipeline.toml".parse().unwrap(),
                "unrelated".parse().unwrap(),
            ];
            for file in files.iter().flatten() {
                let target = path.join(file);
                fs::create_dir_all(target.parent().unwrap()).unwrap();
                fs::write(target, b"baseline").unwrap();
                stage.push(file.parse().unwrap());
            }
            stage
        } else {
            fs::write(path.join("input.txt"), b"baseline").unwrap();
            vec!["input.txt".parse().unwrap()]
        };
        repo.stage_files(stage).unwrap();
        repo.commit_staged(&branch, id.clone(), b"start".to_vec())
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
        if name == "site" {
            keep = Some((path, repo));
        }
    }
    let snapshot = |old, overrides: &BTreeMap<String, Revision>| {
        let proposal = project.prepare_snapshot(&branch, old, overrides).unwrap();
        project.resume_snapshot(proposal.operation).unwrap().id
    };
    let initial = snapshot(None, &BTreeMap::new());
    let (site, repo) = keep.unwrap();
    let mut edits = Vec::new();
    for (i, inputs) in files.iter().enumerate() {
        let first = &inputs[0];
        fs::write(site.join(first), format!("new bytes {i:02}")).unwrap();
        edits.push(first.parse().unwrap());
    }
    repo.stage_files(edits).unwrap();
    let commit = repo
        .commit_staged(&branch, id, b"site only".to_vec())
        .unwrap();
    let target = snapshot(
        Some(initial),
        &BTreeMap::from([("site".into(), Revision::Commit(commit))]),
    );
    fs::rename(temp.path().join("docs"), temp.path().join("docs-offline")).unwrap();
    let run = |focused| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ravel"));
        command.arg("--at").arg(&project_root).args([
            "--json",
            "pipeline",
            "run",
            "pipeline.toml",
            "--snapshot",
            &target.to_string(),
            "--component",
            "site",
            "--trusted-host",
        ]);
        if focused {
            command.args(["--focus-from", &initial.to_string()]);
        }
        command.output().unwrap()
    };
    let focused = run(true);
    assert!(focused.status.success(), "{focused:?}");
    let receipt: serde_json::Value = serde_json::from_slice(&focused.stdout).unwrap();
    let receipt = &receipt["run"];
    assert_eq!(receipt["history"], target.to_string());
    assert_eq!(receipt["full_coverage"], false);
    let proof = &receipt["impact"]["source_projection"];
    assert_eq!(
        proof["declared_paths"],
        serde_json::json!(
            files
                .iter()
                .flatten()
                .map(|path| format!("apps/site/{path}"))
                .collect::<Vec<_>>()
        )
    );
    assert_eq!(proof["source_bytes"], tasks * (12 + 8 * (input_count - 1)));
    assert_eq!(proof["input_view"].as_str().unwrap().len(), 64);
    assert_eq!(receipt["impact"]["full"], false);
    let store = RunStore::open_read_only(&project_root.join(".ravel-project")).unwrap();
    let id = receipt["id"].as_str().unwrap().parse().unwrap();
    let artifacts = store.run_artifacts(id).unwrap();
    assert_eq!(artifacts.len(), tasks);
    for (i, (task, artifact)) in artifacts.iter().enumerate() {
        assert_eq!(task, &format!("site-{i:02}"));
        let output = temp.path().join(format!("checked-output-{i:02}"));
        store
            .materialize_artifact(artifact.id.parse().unwrap(), &output)
            .unwrap();
        assert_eq!(
            fs::read(output.join("out")).unwrap(),
            format!("new bytes {i:02}").as_bytes()
        );
    }
    let unavailable = run(false);
    assert!(!unavailable.status.success());
    assert_eq!(project.snapshot_ref(&branch).unwrap(), Some(target));
}
