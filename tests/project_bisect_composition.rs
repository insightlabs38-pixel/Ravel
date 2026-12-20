#![cfg(unix)]
use ravel::{
    format::Identity,
    object::ObjectId,
    project::{ComponentSpec, Project},
    repository::Repository,
    run_store::RunStore,
    selector::Revision,
    snapshots::SnapshotSelector,
};
use std::{collections::BTreeMap, fs, process::Command};

#[test]
fn exact_composition_probes_isolate_an_interaction_without_publishing_anything() {
    composition_fixture(None, false, false);
}

#[test]
fn adaptive_bisect_proves_an_interaction_across_eight_native_repositories() {
    composition_fixture(None, true, false);
}

#[test]
fn exhaustive_experiment_handles_five_components_and_three_observations() {
    composition_fixture(None, false, true);
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires real Docker and the preloaded pinned fixture image"]
fn docker_composition_probes_retain_failure_evidence_without_publishing() {
    composition_fixture(
        Some(std::env::var("RAVEL_OCI_TEST_IMAGE").expect("preload pinned image")),
        false,
        false,
    );
}

fn composition_fixture(image: Option<String>, adaptive: bool, wide: bool) {
    let provider = if image.is_some() {
        "docker"
    } else {
        "trusted-host"
    };
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("project");
    fs::create_dir(&root).unwrap();
    let project = Project::initialize(&root, "interaction").unwrap();
    let main = "main".parse().unwrap();
    let mut components = Vec::new();
    let names = [
        "app", "dep", "noise", "docs", "tool", "render", "style", "tests",
    ];
    for &name in &names[..if adaptive {
        8
    } else if wide {
        5
    } else {
        3
    }] {
        let path = d.path().join(name);
        fs::create_dir(&path).unwrap();
        let repo = Repository::initialize(&path).unwrap();
        fs::write(path.join("pin"), b"0").unwrap();
        let mut stage = vec!["pin".parse().unwrap()];
        if name == "app" {
            let condition = if wide {
                r#"test "$(cat noise/pin)$(cat tool/pin)" != 11 && { test "$(cat app/pin)$(cat dep/pin)" != 11 || test "$(cat docs/pin)" = 1; }"#
            } else {
                r#"test "$(cat app/pin)$(cat dep/pin)" != 11"#
            };
            let mut pipeline = format!(
                "schema=1\nname='interaction'\n[[tasks]]\nname='check'\nargv=['/bin/sh','-c','{condition}']\n"
            );
            if let Some(image) = &image {
                pipeline.push_str(&format!("image='{image}'\n"));
            }
            fs::write(path.join("pipeline.toml"), pipeline).unwrap();
            stage.push("pipeline.toml".parse().unwrap());
        }
        repo.stage_files(stage).unwrap();
        repo.commit_staged(&main, identity(), b"initial".to_vec())
            .unwrap();
        project
            .add_component(
                &repo,
                ComponentSpec {
                    name: name.into(),
                    mount: name.into(),
                    role: "source".into(),
                    requires: Vec::new(),
                },
            )
            .unwrap();
        components.push((name, path, repo));
    }
    let create = |base, pins| {
        let change = project.prepare_snapshot(&main, base, &pins).unwrap();
        project.resume_snapshot(change.operation).unwrap().id
    };
    let good = create(None, BTreeMap::new());
    let mut new_pins = BTreeMap::new();
    for (name, root, repo) in &components {
        fs::write(root.join("pin"), b"1").unwrap();
        repo.stage_files(vec!["pin".parse().unwrap()]).unwrap();
        let commit = repo
            .commit_staged(&main, identity(), b"update".to_vec())
            .unwrap();
        new_pins.insert((*name).into(), Revision::Commit(commit));
    }
    let bad = create(Some(good), new_pins);
    let store = RunStore::open(&root.join(".ravel-project"), true).unwrap();
    let anchor = |snapshot| {
        let selector = SnapshotSelector::Id(snapshot);
        let plan = project
            .pipeline_plan(&selector, "app", &"pipeline.toml".parse().unwrap())
            .unwrap();
        let materialize =
            |into: &std::path::Path| project.materialize_snapshot(&selector, into).map(|_| ());
        if image.is_some() {
            store.run_local_docker(&plan, materialize).unwrap()
        } else {
            store.run_trusted_host(&plan, materialize).unwrap()
        }
    };
    let pass = anchor(good);
    let fail = anchor(bad);
    assert_eq!(
        (pass.state.as_str(), fail.state.as_str()),
        ("succeeded", "failed")
    );
    assert!(pass.full_coverage && fail.full_coverage);
    fs::write(components[0].1.join("pin"), b"dirty, uncommitted").unwrap();
    let with_retention =
        |into: &std::path::Path, budget: &str, repeats: &str, resume: bool, compact: bool| {
            Command::new(env!("CARGO_BIN_EXE_ravel"))
                .arg("--at")
                .arg(&root)
                .args([
                    "--json",
                    "project",
                    "bisect-composition",
                    "--good",
                    &good.to_string(),
                    "--bad",
                    &bad.to_string(),
                    "--task",
                    "check",
                    "--run",
                    &pass.id.to_string(),
                    "--run",
                    &fail.id.to_string(),
                    "--pipeline",
                    "pipeline.toml",
                    "--component",
                    "app",
                    "--provider",
                    provider,
                    "--budget",
                    budget,
                    "--repeats",
                    repeats,
                    "--into",
                ])
                .arg(into)
                .args(if adaptive {
                    &["--adaptive"][..]
                } else {
                    &[][..]
                })
                .args(if resume { &["--resume"][..] } else { &[][..] })
                .args(if compact {
                    &["--compact-ledger"][..]
                } else {
                    &[][..]
                })
                .output()
                .unwrap()
        };
    let request = |into: &std::path::Path, budget: &str, repeats: &str, resume: bool| {
        with_retention(into, budget, repeats, resume, false)
    };
    let call = |into: &std::path::Path, budget: &str| {
        request(into, budget, if wide { "3" } else { "2" }, false)
    };
    assert!(!call(&root.join("existing-project"), "12").status.success());
    assert!(!root.join("existing-project").exists());
    let ledger = d.path().join("experiment");
    let result = call(
        &ledger,
        if adaptive {
            "48"
        } else if wide {
            "90"
        } else {
            "12"
        },
    );
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let answer: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    let report = &answer["composition"];
    assert_eq!(report["fully_observed"], !adaptive);
    assert_eq!(
        report["search"],
        if adaptive { "adaptive" } else { "exhaustive" }
    );
    assert_eq!(report["non_monotone"], wide);
    assert_eq!(report["unstable"], false);
    let minima: std::collections::BTreeSet<std::collections::BTreeSet<_>> =
        report["minimal_observed_failures"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| {
                row.as_array()
                    .unwrap()
                    .iter()
                    .map(|name| name.as_str().unwrap())
                    .collect()
            })
            .collect();
    let mut expected = std::collections::BTreeSet::from([["app", "dep"].into_iter().collect()]);
    if wide {
        expected.insert(["noise", "tool"].into_iter().collect());
    }
    assert_eq!(minima, expected);
    let observations = report["observations"].as_array().unwrap().len();
    let probe = RunStore::open_read_only(&ledger).unwrap();
    let records = probe.recent(100).unwrap();
    if adaptive {
        assert!(observations < 30);
        assert!(records.len() <= 48);
        assert_eq!(
            report["single_removal_witnesses"],
            report["minimal_observed_failures"]
        );
        assert_eq!(
            fs::read_dir(&ledger)
                .unwrap()
                .filter(|r| r
                    .as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with("PROBE-"))
                .count(),
            observations - 2
        );
        println!(
            "eight native repositories: {} exact probe Runs; {} candidate compositions plus two anchors",
            records.len(),
            observations - 2
        );
    } else if wide {
        assert_eq!(observations, 32);
        assert_eq!(records.len(), 90);
        for row in report["observations"].as_array().unwrap() {
            let count = ["passes", "failures", "inconclusive"]
                .iter()
                .map(|key| row[key].as_array().unwrap().len())
                .sum::<usize>();
            assert_eq!(
                count,
                if row["selected"].as_array().unwrap().len() % 5 == 0 {
                    1
                } else {
                    3
                }
            );
        }
        let partial = d.path().join("exhaustive-prefix");
        let first = call(&partial, "4");
        assert!(first.status.success(), "{first:?}");
        let first: serde_json::Value = serde_json::from_slice(&first.stdout).unwrap();
        assert_eq!(first["composition"]["fully_observed"], false);
        assert_eq!(
            first["composition"]["observations"]
                .as_array()
                .unwrap()
                .len(),
            4
        );
        assert_eq!(
            RunStore::open_read_only(&partial)
                .unwrap()
                .recent(10)
                .unwrap()
                .len(),
            4
        );
    } else {
        assert_eq!(observations, 8);
        assert_eq!(records.len(), 12);
    }
    for run in &records {
        assert!(!run.full_coverage);
        let synthetic: ObjectId = run.history.parse().unwrap();
        assert!(project.snapshot(synthetic).unwrap().is_none());
        assert_eq!(
            run.impact.as_ref().unwrap()["composition_experiment"],
            run.history
        );
    }
    assert!(ledger.join("PLAN.json").is_file());
    assert!(ledger.join("REPORT.json").is_file());
    assert!(!call(&ledger, "12").status.success());
    assert_eq!(project.snapshot_ref(&main).unwrap(), Some(bad));
    assert_eq!(store.recent(20).unwrap().len(), 2);
    assert_eq!(
        fs::read(components[0].1.join("pin")).unwrap(),
        b"dirty, uncommitted"
    );
    if adaptive {
        let partial = d.path().join("resume");
        let first = call(&partial, "3");
        assert!(
            first.status.success(),
            "{}",
            String::from_utf8_lossy(&first.stderr)
        );
        let first_store = RunStore::open_read_only(&partial).unwrap();
        let initial = first_store.recent(100).unwrap();
        assert_eq!(initial.len(), 3);
        assert!(!request(&partial, "2", "2", true).status.success());
        assert_eq!(first_store.recent(100).unwrap().len(), 3);
        let lease = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(partial.join("experiment.lock"))
            .unwrap();
        fs2::FileExt::try_lock_exclusive(&lease).unwrap();
        let concurrent = request(&partial, "48", "2", true);
        assert!(!concurrent.status.success());
        assert!(
            String::from_utf8_lossy(&concurrent.stderr).contains("ledger already has a writer")
        );
        assert_eq!(first_store.recent(100).unwrap().len(), 3);
        drop(lease);
        let resumed = request(&partial, "48", "2", true);
        assert!(
            resumed.status.success(),
            "{}",
            String::from_utf8_lossy(&resumed.stderr)
        );
        let resumed: serde_json::Value = serde_json::from_slice(&resumed.stdout).unwrap();
        assert_eq!(
            resumed["composition"]["minimal_observed_failures"],
            report["minimal_observed_failures"]
        );
        let now = first_store.recent(100).unwrap();
        assert!(
            initial
                .iter()
                .all(|earlier| now.iter().any(|again| earlier.id == again.id))
        );
        assert_eq!(
            now.len(),
            records.len(),
            "resuming must not repeat verified probes"
        );
        assert!(partial.join("REPORT.json").is_file());
        assert!(partial.join("REPORT-48.json").is_file());
        let unchanged = request(&partial, "48", "2", true);
        assert!(
            unchanged.status.success(),
            "{}",
            String::from_utf8_lossy(&unchanged.stderr)
        );
        let unchanged: serde_json::Value = serde_json::from_slice(&unchanged.stdout).unwrap();
        assert_eq!(resumed, unchanged);
        assert_eq!(first_store.recent(100).unwrap().len(), now.len());

        let longer = d.path().join("resumable-third-observation");
        let first = with_retention(&longer, "1", "3", false, true);
        assert!(first.status.success(), "{first:?}");
        let read = RunStore::open_read_only(&longer).unwrap();
        let before = read.recent(10).unwrap();
        assert_eq!(before.len(), 1);
        let capture = |run: uuid::Uuid| longer.join("runtime").join(run.to_string()).join("source");
        assert!(!capture(before[0].id).exists());
        assert!(!request(&longer, "3", "3", true).status.success());
        assert!(
            !with_retention(&longer, "3", "4", true, true)
                .status
                .success()
        );
        assert_eq!(read.recent(10).unwrap().len(), 1);
        let resumed = with_retention(&longer, "3", "3", true, true);
        assert!(resumed.status.success(), "{resumed:?}");
        let after = read.recent(10).unwrap();
        assert_eq!(after.len(), 3);
        assert!(after.iter().all(|row| row.history == before[0].history));
        assert!(after.iter().any(|row| row.id == before[0].id));
        assert!(after.iter().all(|row| !capture(row.id).exists()));
        assert!(after.iter().all(|row| {
            longer
                .join("runtime")
                .join(row.id.to_string())
                .join("owner.lock")
                .is_file()
        }));
    }
    let bounded = call(&d.path().join("limited"), "1");
    assert!(
        bounded.status.success(),
        "{}",
        String::from_utf8_lossy(&bounded.stderr)
    );
    let response: serde_json::Value = serde_json::from_slice(&bounded.stdout).unwrap();
    assert_eq!(response["composition"]["fully_observed"], false);
    assert_eq!(
        response["composition"]["minimal_observed_failures"],
        serde_json::json!([])
    );
}

fn identity() -> Identity {
    Identity {
        name: b"Fixture".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    }
}
