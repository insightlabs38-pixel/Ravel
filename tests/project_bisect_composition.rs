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
    composition_fixture(None, false, false, false, false, false);
}

#[test]
fn adaptive_bisect_proves_an_interaction_across_eight_native_repositories() {
    composition_fixture(None, true, false, false, false, false);
}

#[test]
fn exhaustive_experiment_handles_five_components_and_three_observations() {
    composition_fixture(None, false, true, false, false, false);
}

#[test]
#[ignore = "deliberate 510-Run native composition qualification"]
fn exhaustive_experiment_records_every_intervention_across_nine_repositories() {
    composition_fixture(None, false, true, true, false, false);
}

#[test]
#[ignore = "deliberate 263-Run native adaptive resume qualification"]
fn adaptive_resume_preserves_streamed_evidence_across_the_old_run_ceiling() {
    composition_fixture(None, true, false, true, false, false);
}

#[test]
fn task_verdict_diagnoses_the_selected_task_despite_a_failing_sibling() {
    composition_fixture(None, false, false, false, true, false);
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires real Docker and the preloaded pinned fixture image"]
fn docker_composition_probes_retain_failure_evidence_without_publishing() {
    composition_fixture(
        Some(std::env::var("RAVEL_OCI_TEST_IMAGE").expect("preload pinned image")),
        false,
        false,
        false,
        false,
        false,
    );
}

#[test]
fn recommendation_keeps_an_exact_older_commit_even_when_endpoint_trees_match() {
    composition_fixture(None, false, false, false, false, true);
}

fn composition_fixture(
    image: Option<String>,
    adaptive: bool,
    wide: bool,
    large: bool,
    task_scope: bool,
    same_tree: bool,
) {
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
        "app",
        "dep",
        "noise",
        "docs",
        "tool",
        "render",
        "style",
        "tests",
        "auxiliary",
    ];
    for &name in &names[..if large {
        9
    } else if adaptive {
        8
    } else if wide {
        5
    } else if same_tree {
        4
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
            if task_scope {
                pipeline.push_str(
                    r#"[[tasks]]
name='sibling'
argv=['/bin/sh','-c','test "$(cat noise/pin)" = 0']
needs=['check']
"#,
                );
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
        if same_tree && *name == "docs" {
            let older = repo.inspect_revision(&Revision::Current).unwrap();
            let mut metadata = older.commit;
            metadata.parents = vec![older.id];
            metadata.message = b"no tree change".to_vec();
            let newer = repo
                .pool()
                .put_metadata(&ravel::format::MetadataObject::Commit(metadata))
                .unwrap();
            new_pins.insert((*name).into(), Revision::Commit(newer));
            continue;
        }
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
                    "--recommend",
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
                .args(if task_scope {
                    &["--verdict", "task"][..]
                } else {
                    &[][..]
                })
                .output()
                .unwrap()
        };
    let request = |into: &std::path::Path, budget: &str, repeats: &str, resume: bool| {
        with_retention(into, budget, repeats, resume, large)
    };
    if adaptive && large {
        let ledger = d.path().join("wide-resume");
        let read = |budget: &str, resume| {
            let result = request(&ledger, budget, "255", resume);
            assert!(result.status.success(), "{result:?}");
            let answer: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
            answer["composition"]["observations"]
                .as_array()
                .unwrap()
                .iter()
                .flat_map(|row| {
                    ["passes", "failures", "inconclusive"]
                        .into_iter()
                        .flat_map(|key| row[key].as_array().unwrap())
                })
                .map(|id| id.as_str().unwrap().to_owned())
                .filter(|id| id != &pass.id.to_string() && id != &fail.id.to_string())
                .collect::<std::collections::BTreeSet<_>>()
        };
        let earlier = read("260", false);
        assert_eq!(earlier.len(), 260);
        assert!(!request(&ledger, "259", "255", true).status.success());
        let resumed = read("263", true);
        assert_eq!(resumed.len(), 263);
        assert!(earlier.is_subset(&resumed));
        assert_eq!(resumed, read("263", true));
        assert!(ledger.join("REPORT-263.json").is_file());
        assert_eq!(project.snapshot_ref(&main).unwrap(), Some(bad));
        assert_eq!(store.recent(20).unwrap().len(), 2);
        assert_eq!(
            fs::read(components[0].1.join("pin")).unwrap(),
            b"dirty, uncommitted"
        );
        println!(
            "{}",
            serde_json::json!({
                "independent_components":9,"first_run_budget":260,"resumed_run_budget":263,
                "only_three_additional_runs":true,"all_260_previous_ids_preserved":true,
                "repeat_resume_exactly_equal":true,"lower_budget_refused":true,
                "project_publish_ref_unchanged":true
            })
        );
        return;
    }
    let call = |into: &std::path::Path, budget: &str| {
        request(
            into,
            budget,
            if large {
                "1"
            } else if wide {
                "3"
            } else {
                "2"
            },
            false,
        )
    };
    assert!(!call(&root.join("existing-project"), "12").status.success());
    assert!(!root.join("existing-project").exists());
    let ledger = d.path().join("experiment");
    let result = call(
        &ledger,
        if large {
            "510"
        } else if adaptive {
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
    let suggestion = &answer["observed_passing_candidate"];
    let observed_rows = report["observations"].as_array().unwrap();
    let count = observed_rows
        .iter()
        .filter(|row| row["status"] == "pass" && !row["selected"].as_array().unwrap().is_empty())
        .map(|row| row["selected"].as_array().unwrap().len())
        .max();
    if let Some(count) = count {
        assert_eq!(
            suggestion["selected_newer"].as_array().unwrap().len(),
            count
        );
        assert_eq!(suggestion["base"], bad.to_string());
        assert_eq!(
            suggestion["verdict_scope"],
            if task_scope { "task" } else { "run" }
        );
        let candidate = observed_rows
            .iter()
            .find(|row| row["identity"] == suggestion["hypothesis"])
            .unwrap();
        assert_eq!(
            candidate["effective_content"],
            suggestion["effective_content"]
        );
        assert_eq!(candidate["passes"], suggestion["passing_runs"]);
        let old = project.snapshot(good).unwrap().unwrap();
        let new = project.snapshot(bad).unwrap().unwrap();
        let pins = suggestion["exact_pins"].as_array().unwrap();
        assert_eq!(pins.len(), components.len());
        for (name, _, repo) in &components {
            let pin = pins.iter().find(|pin| pin["component"] == *name).unwrap();
            let before = old
                .pins
                .iter()
                .find(|pin| pin.repository == repo.info().id)
                .unwrap();
            let after = new
                .pins
                .iter()
                .find(|pin| pin.repository == repo.info().id)
                .unwrap();
            let selected = suggestion["selected_newer"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item == *name);
            let expected = if selected { after } else { before };
            assert_eq!(pin["commit"], expected.commit.to_string());
            assert_eq!(pin["tree"], expected.tree.to_string());
            if same_tree && *name == "docs" {
                assert_ne!(before.commit, after.commit);
                assert_eq!(before.tree, after.tree);
                assert!(!selected);
            }
        }
        assert_eq!(project.snapshot_ref(&main).unwrap(), Some(bad));
    } else {
        assert!(suggestion.is_null());
    }
    let persisted: serde_json::Value =
        serde_json::from_slice(&fs::read(ledger.join("REPORT.json")).unwrap()).unwrap();
    assert!(persisted.get("recommendation").is_none());
    if task_scope {
        assert_eq!(report["verdict"], "task");
        let noise = report["observations"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["selected"] == serde_json::json!(["noise"]))
            .unwrap();
        assert_eq!(noise["status"], "pass");
        let ledger = RunStore::open_read_only(&ledger).unwrap();
        for id in noise["passes"].as_array().unwrap() {
            let receipt = ledger
                .receipt(id.as_str().unwrap().parse().unwrap())
                .unwrap();
            assert_eq!(receipt.state, "failed");
            assert!(!receipt.full_coverage);
            assert_eq!(
                receipt
                    .attempts
                    .iter()
                    .find(|a| a.task == "check")
                    .unwrap()
                    .state,
                "succeeded"
            );
            assert_eq!(
                receipt
                    .attempts
                    .iter()
                    .find(|a| a.task == "sibling")
                    .unwrap()
                    .state,
                "failed"
            );
        }
    }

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
    if large {
        assert_eq!(observations, 512);
        let mut identities = std::collections::BTreeSet::new();
        let mut run_ids = std::collections::BTreeSet::new();
        for row in report["observations"].as_array().unwrap() {
            let count = ["passes", "failures", "inconclusive"]
                .iter()
                .map(|key| row[key].as_array().unwrap().len())
                .sum::<usize>();
            assert_eq!(count, 1);
            assert_ne!(row["status"], "inconclusive");
            assert!(identities.insert(row["identity"].as_str().unwrap()));
            for id in row["passes"]
                .as_array()
                .unwrap()
                .iter()
                .chain(row["failures"].as_array().unwrap())
            {
                let id = id.as_str().unwrap().parse::<uuid::Uuid>().unwrap();
                if id == pass.id || id == fail.id {
                    continue;
                }
                assert!(run_ids.insert(id.to_string()));
                let run = probe.receipt(id).unwrap();
                assert!(!run.full_coverage);
                assert_eq!(run.history, row["identity"].as_str().unwrap());
                assert!(
                    project
                        .snapshot(run.history.parse().unwrap())
                        .unwrap()
                        .is_none()
                );
                assert!(
                    !ledger
                        .join("runtime")
                        .join(id.to_string())
                        .join("source")
                        .exists()
                );
            }
        }
        let experiments = fs::read_dir(ledger.join("runtime"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .filter(|leaf| {
                leaf.to_str()
                    .is_some_and(|name| uuid::Uuid::parse_str(name).is_ok())
            })
            .count();
        assert_eq!(experiments, 510);
        let mut paged_ids = std::collections::BTreeSet::new();
        let mut cursor = None::<String>;
        let mut pages = 0;
        loop {
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_ravel"));
            cmd.args(["--json", "pipeline", "list", "--ledger"])
                .arg(&ledger)
                .args(["--page", "--limit", "73"]);
            if let Some(before) = &cursor {
                cmd.args(["--before", before]);
            }
            let listed = cmd.output().unwrap();
            assert!(listed.status.success(), "{listed:?}");
            let page: serde_json::Value = serde_json::from_slice(&listed.stdout).unwrap();
            for run in page["runs"].as_array().unwrap() {
                assert!(paged_ids.insert(run["id"].as_str().unwrap().to_owned()));
                assert_eq!(run["full_coverage"], false);
            }
            pages += 1;
            assert!(pages <= 7);
            cursor = page["next_before"].as_str().map(str::to_owned);
            if cursor.is_none() {
                break;
            }
        }
        assert_eq!(pages, 7);
        assert_eq!(paged_ids, run_ids);
        println!(
            "{}",
            serde_json::json!({
                "independent_components":9,"fresh_exact_runs":experiments,"observations_including_anchors":observations,
                "minimal_observed_failures":report["minimal_observed_failures"],"observed_non_monotonicity":report["non_monotone"],
                "complete_coverage_of_combinations":report["fully_observed"],"all_experimental_checkouts_discarded":true,
            "read_only_page_count":pages,"all_exact_run_ids_read_without_duplicates":true,
                "project_publish_ref_unchanged":project.snapshot_ref(&main).unwrap()==Some(bad),
            })
        );
    } else if adaptive {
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
