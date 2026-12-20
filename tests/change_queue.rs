#![cfg(any(target_os = "linux", target_os = "macos", windows))]
use ravel::{
    change_sets::ChangeSelection,
    changes::RevisionCapture,
    format::Identity,
    project::{ComponentSpec, Project},
    repository::Repository,
    selector::Revision,
    snapshots::SnapshotSelector,
};
use std::{collections::BTreeMap, fs};

#[test]
fn ordered_change_queue_exposes_dependency_prefixes_and_keeps_conflict_private() {
    queue_fixture(None);
}
#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires real Docker and a pinned preloaded image"]
fn docker_queue_checks_failed_individual_and_healthy_combined_prefixes() {
    queue_fixture(Some(
        std::env::var("RAVEL_OCI_TEST_IMAGE").expect("preload pinned image"),
    ));
}
fn queue_fixture(image: Option<String>) {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("project");
    fs::create_dir(&root).unwrap();
    let project = Project::initialize(&root, "release-queue").unwrap();
    let main = "main".parse().unwrap();
    let mut repos = BTreeMap::new();
    for name in ["lib", "app"] {
        let path = d.path().join(name);
        fs::create_dir(&path).unwrap();
        let repo = Repository::initialize(&path).unwrap();
        fs::write(path.join("version"), format!("base {name}")).unwrap();
        let mut paths = vec!["version".parse().unwrap()];
        if name == "app" {
            let mut pipeline = String::from(
                r#"schema=1
name='review-queue'
[[tasks]]
name='compatibility'
argv=['/bin/sh','-c','pair="$(cat app/version):$(cat lib/version)"; { test "$pair" = "base app:base lib" || test "$pair" = "app update:lib update"; } && cat app/version lib/version > index.html']
outputs=['index.html']
"#,
            );
            if let Some(image) = &image {
                pipeline.push_str(&format!("image='{image}'\n"));
            }
            fs::write(path.join("pipeline.toml"), pipeline).unwrap();
            paths.push("pipeline.toml".parse().unwrap());
        }
        repo.stage_files(paths).unwrap();
        let head = repo
            .commit_staged(&main, who(), b"initial".to_vec())
            .unwrap();
        project
            .add_component(
                &repo,
                ComponentSpec {
                    name: name.into(),
                    mount: name.into(),
                    role: "source".into(),
                    requires: if name == "app" {
                        vec!["lib".into()]
                    } else {
                        vec![]
                    },
                },
            )
            .unwrap();
        repos.insert(name, (path, repo, head));
    }
    let operation = project
        .prepare_snapshot(&main, None, &BTreeMap::new())
        .unwrap();
    let base = project.resume_snapshot(operation.operation).unwrap().id;
    let label = SnapshotSelector::Id(base);
    let create = |name: &str, component: &str, body: &str| {
        let (path, repo, head) = &repos[component];
        let change = repo
            .create_change(name, "queued native change", &Revision::Commit(*head))
            .unwrap();
        fs::write(path.join("version"), body).unwrap();
        let rev = repo
            .revise_change(
                name,
                RevisionCapture {
                    include: vec!["version".parse().unwrap()],
                    remove: vec![],
                    author: who(),
                    message: format!("capture {name}"),
                    expected: change.current.id,
                },
            )
            .unwrap();
        project
            .create_change_set(
                name,
                "queued exact component",
                &label,
                &BTreeMap::from([(
                    component.to_owned(),
                    ChangeSelection {
                        change: name.into(),
                        revision: Some(rev.id),
                    },
                )]),
            )
            .unwrap()
    };
    create("app-first", "app", "app update");
    create("library", "lib", "lib update");
    create("app-alternate", "app", "unrelated app update");
    create("app-same-bytes", "app", "app update");
    let queue = vec!["app-first".into(), "library".into()];
    let plan = project.plan_change_queue(&label, &queue).unwrap();
    let expected = plan.id.parse().unwrap();
    assert_eq!(plan.prefixes[0].later_dependencies.len(), 1);
    assert_eq!(
        plan.prefixes[0].later_dependencies[0].later_component,
        "lib"
    );
    assert!(plan.prefixes[1].later_dependencies.is_empty());
    let alternate = project
        .plan_change_queue(&label, &["library".into(), "app-first".into()])
        .unwrap();
    assert_ne!(plan.id, alternate.id);
    assert_eq!(plan.prefixes[1].content, alternate.prefixes[1].content);
    let first = d.path().join("first");
    let both = d.path().join("both");
    assert!(
        project
            .materialize_change_queue(&label, &queue, 1, alternate.id.parse().unwrap(), &first)
            .is_err()
    );
    assert!(!first.exists());
    project
        .materialize_change_queue(&label, &queue, 1, expected, &first)
        .unwrap();
    project
        .materialize_change_queue(&label, &queue, 2, expected, &both)
        .unwrap();
    assert_eq!(fs::read(first.join("app/version")).unwrap(), b"app update");
    assert_eq!(fs::read(first.join("lib/version")).unwrap(), b"base lib");
    assert_eq!(fs::read(both.join("app/version")).unwrap(), b"app update");
    assert_eq!(fs::read(both.join("lib/version")).unwrap(), b"lib update");
    assert!(!both.join(".ravel-project").exists());

    #[cfg(unix)]
    {
        use ravel::change_sets::QueueProbe;
        let pipeline = "pipeline.toml".parse().unwrap();
        let test = |ordinal, evidence: &std::path::Path| {
            project
                .test_change_queue(QueueProbe {
                    base: &label,
                    sets: &queue,
                    ordinal,
                    expected,
                    pipeline: &pipeline,
                    component: "app",
                    docker: image.is_some(),
                    evidence,
                })
                .unwrap()
        };
        let first_trial = test(1, &d.path().join("trial-one"));
        let full_trial = test(2, &d.path().join("trial-two"));
        assert_eq!(first_trial.run.state, "failed");
        assert_eq!(full_trial.run.state, "succeeded");
        assert!(!first_trial.run.full_coverage && !full_trial.run.full_coverage);
        assert!(!root.join(".ravel-project/runtime").exists());
        let triage_dir = d.path().join("triage");
        let report = project
            .triage_change_queue(ravel::change_sets::QueueTriage {
                base: &label,
                sets: &queue,
                expected,
                pipeline: &pipeline,
                component: "app",
                task: "compatibility",
                docker: image.is_some(),
                verdict: ravel::project_bisect::VerdictScope::Run,
                budget: 4,
                evidence: &triage_dir,
            })
            .unwrap();
        assert!(
            report.baseline_passed
                && report.observed_non_monotone
                && report.all_combinations_checked
        );
        assert_eq!(report.minimal_observed_failures, vec![2, 3]);
        assert_eq!(report.maximal_observed_passes, vec![1]);
        assert_eq!(report.observations[1].sets, queue);
        assert_eq!(report.observations[1].plan, Some(plan.id.clone()));
        let startup = ravel::run_store::RunStore::open_read_only(&triage_dir).unwrap();
        let results = startup.recent(10).unwrap();
        assert_eq!(results.len(), 4);
        assert!(results.iter().all(|run| !run.full_coverage));
        assert!(triage_dir.join("REPORT.json").is_file());
        let triaged = &report.observations[report.maximal_observed_passes[0]];
        let triaged_trial = ravel::change_sets::QueueTrial {
            plan: triaged.plan.clone().unwrap(),
            ordinal: triaged.sets.len(),
            snapshot: triaged.snapshot.clone().unwrap(),
            run: startup.receipt(triaged.run.unwrap()).unwrap(),
        };
        assert_eq!(project.snapshot_ref(&main).unwrap(), Some(base));
        assert!(!root.join(".ravel-project/runtime").exists());

        use std::{
            io::{BufRead, BufReader, Read, Write},
            net::TcpStream,
            process::{Command, Stdio},
            time::Duration,
        };
        let preview =
            |through: &str, trial: &ravel::change_sets::QueueTrial, ledger: &str, budget: &str| {
                let mut child = Command::new(env!("CARGO_BIN_EXE_ravel"));
                child
                    .arg("--at")
                    .arg(&root)
                    .args([
                        "--json",
                        "project",
                        "change-set",
                        "queue-preview",
                        "--base",
                        &base.to_string(),
                        "--set",
                        "app-first",
                        "--set",
                        "library",
                        "--through",
                        through,
                        "--expect",
                        &expected.to_string(),
                        "--run",
                        &trial.run.id.to_string(),
                        "--task",
                        "compatibility",
                        "--spool-budget",
                        budget,
                        "--requests",
                        "1",
                        "--serve-for",
                        "30",
                        "--evidence",
                    ])
                    .arg(d.path().join(ledger));
                child
            };
        assert!(
            !preview("1", &first_trial, "trial-one", "100")
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(
            !preview("2", &full_trial, "trial-two", "1")
                .output()
                .unwrap()
                .status
                .success()
        );
        let ledger =
            ravel::run_store::RunStore::open_read_only(&d.path().join("trial-two")).unwrap();
        struct PreviewProcess(std::process::Child);
        impl Drop for PreviewProcess {
            fn drop(&mut self) {
                if !matches!(self.0.try_wait(), Ok(Some(_))) {
                    let _ = self.0.kill();
                    let _ = self.0.wait();
                }
            }
        }
        let mut serving = PreviewProcess(
            preview("2", &triaged_trial, "triage", "100")
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let mut line = String::new();
        BufReader::new(serving.0.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let announced: serde_json::Value = serde_json::from_str(&line).unwrap();
        let ready = &announced["queue_preview"];
        assert_eq!(ready["serve_for_seconds"], 30);
        assert_eq!(ready["snapshot"], full_trial.snapshot);
        assert_eq!(ready["run"], triaged_trial.run.id.to_string());
        assert_eq!(ready["full_coverage"], false);
        let address = ready["url"]
            .as_str()
            .unwrap()
            .strip_prefix("http://")
            .unwrap();
        let mut socket = TcpStream::connect(address).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        write!(
            socket,
            "GET /index.html HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut response = String::new();
        socket.read_to_string(&mut response).unwrap();
        assert!(serving.0.wait().unwrap().success());
        assert!(
            response.starts_with("HTTP/1.1 200") && response.ends_with("app updatelib update"),
            "{response}"
        );
        assert_eq!(ledger.recent(10).unwrap().len(), 1);
        assert_eq!(project.snapshot_ref(&main).unwrap(), Some(base));
        assert!(!root.join(".ravel-project/runtime").exists());
    }

    let (app_path, app_repo, _) = &repos["app"];
    let initial = app_repo.change("app-first").unwrap().current.id;
    fs::write(app_path.join("version"), "app extension").unwrap();
    let extended = app_repo
        .revise_change(
            "app-first",
            RevisionCapture {
                include: vec!["version".parse().unwrap()],
                remove: vec![],
                author: who(),
                message: "extend captured update".into(),
                expected: initial,
            },
        )
        .unwrap();
    project
        .create_change_set(
            "app-extension",
            "extends the first exact App Change",
            &label,
            &BTreeMap::from([(
                "app".into(),
                ChangeSelection {
                    change: "app-first".into(),
                    revision: Some(extended.id),
                },
            )]),
        )
        .unwrap();
    let extend = vec!["app-first".into(), "app-extension".into()];
    let sequential = project.plan_change_queue(&label, &extend).unwrap();
    assert_eq!(
        sequential.prefixes[1].actions[0].action,
        "extends_earlier_commit"
    );
    let exact_dir = d.path().join("has-extension");
    project
        .materialize_change_queue(
            &label,
            &extend,
            2,
            sequential.id.parse().unwrap(),
            &exact_dir,
        )
        .unwrap();
    assert_eq!(
        fs::read(exact_dir.join("app/version")).unwrap(),
        b"app extension"
    );
    let equivalent = project
        .plan_change_queue(&label, &["app-first".into(), "app-same-bytes".into()])
        .unwrap();
    assert!(equivalent.prefixes[1].conflicts[0].same_tree);

    let risky = vec!["app-first".into(), "app-alternate".into(), "library".into()];
    let blocked = project.plan_change_queue(&label, &risky).unwrap();
    assert_eq!(blocked.prefixes[1].status, "conflict");
    assert_eq!(blocked.prefixes[1].conflicts[0].component, "app");
    assert_eq!(blocked.prefixes[2].status, "blocked_by_earlier_prefix");
    let absent = d.path().join("must-not-exist");
    assert!(
        project
            .materialize_change_queue(&label, &risky, 3, blocked.id.parse().unwrap(), &absent)
            .is_err()
    );
    assert!(!absent.exists());
    assert_eq!(project.snapshot_ref(&main).unwrap(), Some(base));
    for (_, (_, repo, head)) in repos {
        assert_eq!(repo.inspect_revision(&Revision::Current).unwrap().id, head);
    }
}
fn who() -> Identity {
    Identity {
        name: b"Queue fixture".to_vec(),
        email: b"queue@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    }
}
