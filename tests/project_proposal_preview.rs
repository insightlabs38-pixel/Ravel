#![cfg(any(unix, all(windows, feature = "windows-host")))]
use ravel::{
    change_sets::ChangeSelection,
    changes::RevisionCapture,
    format::Identity,
    project::{ComponentSpec, Project},
    repository::Repository,
    run_store::RunStore,
    selector::Revision,
    snapshots::SnapshotPhase,
};
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

#[test]
fn prepared_change_set_previews_exact_pins_without_giving_qualification() {
    preview_fixture(None, false);
}

#[test]
fn focused_preview_runs_only_declared_prerequisites_and_never_qualifies() {
    preview_fixture(None, true);
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires real Docker and the preloaded pinned fixture image"]
fn docker_previews_exact_prepared_change_set_on_loopback() {
    let image = std::env::var("RAVEL_OCI_TEST_IMAGE").expect("preload pinned image");
    preview_fixture(Some(image.clone()), false);
    preview_fixture(Some(image), true);
}
fn preview_fixture(image: Option<String>, focused: bool) {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("project");
    fs::create_dir(&root).unwrap();
    let project = Project::initialize(&root, "proposal-preview").unwrap();
    let main = "main".parse().unwrap();
    let pipeline_path: ravel::path::RepoPath = "pipeline.toml".parse().unwrap();
    let mut sources = Vec::new();
    #[cfg(windows)]
    let (task, prepare, other) = {
        let exe = d.path().join("preview native task.exe");
        let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/windows-pipeline-task.rs");
        let built = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
            .args([
                "--edition",
                "2024",
                "--crate-name",
                "ravel_preview_native_task",
            ])
            .arg(source)
            .arg("-o")
            .arg(&exe)
            .output()
            .unwrap();
        assert!(
            built.status.success(),
            "{}",
            String::from_utf8_lossy(&built.stderr)
        );
        let program = toml::Value::String(exe.to_str().unwrap().to_owned());
        let mode = if focused {
            "preview-focused"
        } else {
            "preview"
        };
        (
            format!("argv=[{program},'{mode}']"),
            format!("argv=[{program},'preview-prepare']"),
            format!("argv=[{program},'preview-other']"),
        )
    };
    #[cfg(unix)]
    let (task, prepare, other) = (
        if focused {
            "argv=['/bin/sh','-ec','test -s preview-input && cat app/text lib/text > index.html']"
        } else {
            "argv=['/bin/sh','-c','cat app/text lib/text > index.html']"
        },
        "argv=['/bin/sh','-ec','printf exact > preview-input']",
        r#"argv=['/bin/sh','-ec','grep -q "^base app$" app/text']"#,
    );
    for name in ["app", "lib"] {
        let path = d.path().join(name);
        fs::create_dir(&path).unwrap();
        let repo = Repository::initialize(&path).unwrap();
        fs::write(path.join("text"), format!("base {name}\n")).unwrap();
        let mut paths = vec!["text".parse().unwrap()];
        if name == "app" {
            let image_field = image
                .as_ref()
                .map_or_else(String::new, |image| format!("image='{image}'\n"));
            let mut pipeline = String::from("schema=1\nname='preview'\n");
            if focused {
                pipeline.push_str(&format!(
                    "isolated_jobs=2\n[[tasks]]\nname='prepare'\n{prepare}\noutputs=['preview-input']\n{image_field}\n[[tasks]]\nname='independent'\n{other}\n{image_field}"
                ));
            }
            pipeline.push_str(&format!(
                "[[tasks]]\nname='compose'\n{task}\noutputs=['index.html']\n{image_field}"
            ));
            if focused {
                pipeline.push_str("needs=['prepare']\n");
            }
            fs::write(path.join("pipeline.toml"), pipeline).unwrap();
            paths.push(pipeline_path.clone());
        }
        repo.stage_files(paths).unwrap();
        let base = repo
            .commit_staged(&main, identity(), b"base".to_vec())
            .unwrap();
        project
            .add_component(
                &repo,
                ComponentSpec {
                    name: name.into(),
                    mount: name.into(),
                    role: "source".into(),
                    requires: vec![],
                },
            )
            .unwrap();
        sources.push((name, path, repo, base));
    }
    let pipeline = sources[0]
        .2
        .pipeline_plan(&Revision::Current, &pipeline_path)
        .unwrap()
        .pipeline;
    let protect = || {
        let saved = project.manifest().unwrap();
        let mut model = saved.manifest;
        model.required_pipeline = Some(pipeline.to_string());
        project.apply_manifest(saved.id, model).unwrap();
    };
    #[cfg(unix)]
    protect();
    let initial = project
        .prepare_snapshot(&main, None, &BTreeMap::new())
        .unwrap();
    #[cfg(unix)]
    let store = RunStore::open(&root.join(".ravel-project"), true).unwrap();
    #[cfg(unix)]
    {
        let plan = project
            .proposal_pipeline_plan(initial.operation, "app", &pipeline_path)
            .unwrap();
        let materialize = |into: &std::path::Path| {
            project
                .materialize_proposal(initial.operation, into)
                .map(|_| ())
        };
        let receipt = if image.is_some() {
            store.run_local_docker(&plan, materialize)
        } else {
            store.run_trusted_host(&plan, materialize)
        }
        .unwrap();
        project
            .attest_snapshot(initial.operation, receipt.id)
            .unwrap();
    }
    let published = project.resume_snapshot(initial.operation).unwrap().id;
    // An attached Change Set must start from a Snapshot with the current
    // manifest. Windows cannot seed a protected publication by running CI.
    // Keep this base unprotected; exercise the protected preview separately.
    let mut selected = BTreeMap::new();
    for (name, dir, repo, base) in &sources {
        let change = repo
            .create_change("candidate", "change with preview", &Revision::Commit(*base))
            .unwrap();
        fs::write(dir.join("text"), format!("candidate {name}\n")).unwrap();
        let revision = repo
            .revise_change(
                "candidate",
                RevisionCapture {
                    include: vec!["text".parse().unwrap()],
                    remove: vec![],
                    author: identity(),
                    message: "capture only the candidate bytes".into(),
                    expected: change.current.id,
                },
            )
            .unwrap();
        fs::write(dir.join("text"), format!("uncommitted {name}\n")).unwrap();
        selected.insert(
            (*name).to_owned(),
            ChangeSelection {
                change: "candidate".into(),
                revision: Some(revision.id),
            },
        );
    }
    project
        .create_change_set(
            "review",
            "preview both repositories",
            &ravel::snapshots::SnapshotSelector::Id(published),
            &selected,
        )
        .unwrap();
    let draft = project.change_set_evidence("review", 20, true).unwrap();
    assert_eq!(draft.phase, ravel::change_sets::SetPhase::Draft);
    assert!(draft.snapshot.is_none() && draft.operation.is_none());
    let proposal = project.prepare_change_set("review", &main).unwrap();
    let pending = project.change_set_evidence("review", 20, true).unwrap();
    assert_eq!(pending.phase, ravel::change_sets::SetPhase::Prepared);
    assert_eq!(pending.operation, Some(proposal.operation));
    let pending = pending.snapshot.unwrap();
    assert_eq!(pending.snapshot, proposal.snapshot.id.to_string());
    assert!(pending.runs.is_empty() && pending.generations.is_empty());
    let ledger = d.path().join("preview-evidence");
    let command_with_focus =
        |operation: uuid::Uuid, requests: &str, budget: &str, focused: bool| {
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_ravel"));
            cmd.args(["--json", "--at"]).arg(&root).args([
                "project",
                "preview-proposal",
                &operation.to_string(),
                "--pipeline",
                "pipeline.toml",
                "--component",
                "app",
                "--task",
                "compose",
                if image.is_some() {
                    "--docker"
                } else {
                    "--trusted-host"
                },
                "--requests",
                requests,
                "--output-budget",
                "256",
                "--spool-budget",
                budget,
            ]);
            if focused {
                cmd.arg("--focused");
            }
            cmd
        };
    let command =
        |operation, requests, budget| command_with_focus(operation, requests, budget, focused);
    if focused {
        let full = command_with_focus(proposal.operation, "1", "256", false)
            .output()
            .unwrap();
        assert!(
            !full.status.success(),
            "full preview must run independent validator"
        );
        assert!(full.stdout.is_empty());
        assert!(String::from_utf8_lossy(&full.stderr).contains("independent"));
    } else {
        let denied = command_with_focus(proposal.operation, "1", "256", true)
            .output()
            .unwrap();
        assert!(!denied.status.success());
        assert!(String::from_utf8_lossy(&denied.stderr).contains("isolated Pipeline"));
    }
    assert!(
        !command(proposal.operation, "1", "256")
            .arg("--evidence")
            .arg(root.join("unapproved"))
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(!root.join("unapproved").exists());
    let too_small = command(proposal.operation, "1", "1").output().unwrap();
    assert!(!too_small.status.success());
    assert!(
        too_small.stdout.is_empty(),
        "must not announce an unverified site"
    );
    assert!(String::from_utf8_lossy(&too_small.stderr).contains("preview byte budget"));
    struct Guard(Child);
    impl Drop for Guard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let timed = focused && image.is_none();
    let mut launch = command(proposal.operation, if timed { "2" } else { "1" }, "256");
    if timed {
        launch.args(["--serve-for", "2"]);
    }
    let mut child = Guard(
        launch
            .arg("--evidence")
            .arg(&ledger)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut stdout = BufReader::new(child.0.stdout.take().unwrap());
    let (tx, rx) = mpsc::channel();
    let reader = thread::spawn(move || {
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        tx.send(line).unwrap();
    });
    let line = rx.recv_timeout(Duration::from_secs(45)).unwrap();
    reader.join().unwrap();
    let ready: serde_json::Value = serde_json::from_str(&line).unwrap();
    let ready = &ready["proposal_preview"];
    let addr = ready["url"]
        .as_str()
        .unwrap()
        .strip_prefix("http://")
        .unwrap();
    assert!(addr.starts_with("127.0.0.1:"));
    let mut conn = TcpStream::connect(addr).unwrap();
    conn.set_read_timeout(Some(Duration::from_secs(4))).unwrap();
    write!(
        conn,
        "GET /index.html HTTP/1.0\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut reply = String::new();
    conn.read_to_string(&mut reply).unwrap();
    assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
    assert_eq!(
        reply.split_once("\r\n\r\n").unwrap().1,
        "candidate app\ncandidate lib\n"
    );
    assert!(child.0.wait().unwrap().success());
    if timed {
        assert_eq!(ready["serve_for_seconds"], 2);
        assert!(TcpStream::connect(addr).is_err());
    } else {
        assert!(ready.get("serve_for_seconds").is_none());
    }
    assert_eq!(ready["base"], published.to_string());
    assert_eq!(ready["snapshot"], proposal.snapshot.id.to_string());
    assert_eq!(ready["full_coverage"], false);
    let preview_run = ready["run"].as_str().unwrap().parse().unwrap();
    let retained = RunStore::open_read_only(&ledger)
        .unwrap()
        .receipt(preview_run)
        .unwrap();
    let scope = retained.impact.unwrap();
    assert_eq!(scope["proposal_preview"], proposal.operation.to_string());
    if focused {
        assert_eq!(
            ready["selected_tasks"],
            serde_json::json!(["prepare", "compose"])
        );
        assert_eq!(scope["preview_task_selection"]["full"], false);
        for (name, state) in [
            ("prepare", "succeeded"),
            ("compose", "succeeded"),
            ("independent", "skipped"),
        ] {
            assert_eq!(
                retained
                    .attempts
                    .iter()
                    .find(|row| row.task == name)
                    .unwrap()
                    .state,
                state
            );
        }
    } else {
        assert!(ready.get("selected_tasks").is_none());
        assert!(scope.get("preview_task_selection").is_none());
    }
    assert!(!retained.full_coverage);
    assert!(ledger.join("PREVIEW.json").is_file());
    assert!(
        project
            .attest_snapshot(proposal.operation, preview_run)
            .is_err()
    );
    #[cfg(unix)]
    assert!(project.resume_snapshot(proposal.operation).is_err());
    assert_eq!(project.snapshot_ref(&main).unwrap(), Some(published));
    assert_eq!(
        project
            .snapshot_intent(proposal.operation)
            .unwrap()
            .unwrap()
            .phase,
        SnapshotPhase::Prepared
    );
    for (name, dir, repo, base) in sources {
        assert_eq!(repo.inspect_revision(&Revision::Current).unwrap().id, base);
        assert_eq!(
            fs::read_to_string(dir.join("text")).unwrap(),
            format!("uncommitted {name}\n")
        );
    }
    #[cfg(windows)]
    {
        // Use the same exact repository pins with a new protected manifest.
        // The original Change Set remains pinned to its unprotected base, and
        // the new protected proposal can be inspected without ever publishing it.
        protect();
        let model = project.manifest().unwrap().manifest;
        let overrides = model
            .components
            .iter()
            .zip(&proposal.snapshot.pins)
            .map(|(component, pin)| {
                assert_eq!(component.id, pin.component);
                (component.name.clone(), Revision::Commit(pin.commit))
            })
            .collect();
        let protected = project
            .prepare_snapshot(&main, Some(published), &overrides)
            .unwrap();
        assert_ne!(protected.snapshot.id, proposal.snapshot.id);
        assert_eq!(protected.snapshot.content, proposal.snapshot.content);
        let protected_ledger = d.path().join("protected-preview-evidence");
        // Use the shipped executable, which owns the Windows worker
        // handshake. An integration test binary cannot act as that worker.
        let proof = command(protected.operation, "0", "256")
            .arg("--evidence")
            .arg(&protected_ledger)
            .output()
            .unwrap();
        assert!(proof.status.success(), "{proof:?}");
        let proof: serde_json::Value = serde_json::from_slice(&proof.stdout).unwrap();
        let receipt = &proof["proposal_preview"];
        assert_eq!(receipt["snapshot"], protected.snapshot.id.to_string());
        assert_eq!(receipt["pipeline"], pipeline.to_string());
        assert_eq!(receipt["full_coverage"], false);
        let preview_run = receipt["run"].as_str().unwrap().parse().unwrap();
        assert!(
            project
                .attest_snapshot(protected.operation, preview_run)
                .is_err()
        );
        let refusal = project.resume_snapshot(protected.operation).unwrap_err();
        assert!(
            refusal.to_string().contains("requires a successful Run"),
            "{refusal}"
        );
        assert_eq!(project.snapshot_ref(&main).unwrap(), Some(published));
        assert_eq!(
            project
                .snapshot_intent(protected.operation)
                .unwrap()
                .unwrap()
                .phase,
            SnapshotPhase::Prepared,
        );
        if let Ok(runtime) = RunStore::open_read_only(&root.join(".ravel-project")) {
            assert!(runtime.recent(10).unwrap().is_empty());
        }
    }
    #[cfg(unix)]
    {
        assert_eq!(store.recent(10).unwrap().len(), 1);
        if focused {
            return;
        }

        // Only a real fresh full Run enters the Project Runtime. Its artifact
        // traces exactly through the planned and then published Change Set.
        let plan = project
            .proposal_pipeline_plan(proposal.operation, "app", &pipeline_path)
            .unwrap();
        let materialize = |into: &std::path::Path| {
            project
                .materialize_proposal(proposal.operation, into)
                .map(|_| ())
        };
        let validated = if image.is_some() {
            store.run_local_docker(&plan, materialize)
        } else {
            store.run_trusted_host(&plan, materialize)
        }
        .unwrap();
        let artifact = store
            .run_artifacts(validated.id)
            .unwrap()
            .remove(0)
            .1
            .id
            .parse()
            .unwrap();
        let before = project.artifact_lineage(artifact, 20, false).unwrap();
        assert!(!before.sources[0].recorded_snapshot);
        assert_eq!(
            before.sources[0].change_sets[0].phase,
            ravel::change_sets::SetPhase::Prepared
        );
        assert_eq!(before.sources[0].change_sets[0].members.len(), 2);
        let exact = project.change_set_evidence("review", 20, true).unwrap();
        let evidence = exact.snapshot.unwrap();
        assert_eq!(evidence.runs[0].id, validated.id);
        assert_eq!(evidence.runs.len(), 1);
        assert!(evidence.generations.is_empty());
        project
            .attest_snapshot(proposal.operation, validated.id)
            .unwrap();
        project.resume_snapshot(proposal.operation).unwrap();
        let after = project.artifact_lineage(artifact, 20, false).unwrap();
        assert!(after.sources[0].recorded_snapshot);
        assert_eq!(
            after.sources[0].change_sets[0].phase,
            ravel::change_sets::SetPhase::Published
        );
        assert_eq!(after.runs[0].run, validated.id);
        let spec = ravel::project_release::ReleaseSpec::parse(
            "schema=1\nmigration='none'\n[[services]]\nname='site'\ntask='compose'\n",
        )
        .unwrap();
        project.rollout_init("site", 29481).unwrap();
        let generation = project
            .rollout_promote(
                "site",
                None,
                &ravel::snapshots::SnapshotSelector::Id(proposal.snapshot.id),
                validated.id,
                &spec,
            )
            .unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .args(["--json", "--at"])
            .arg(&root)
            .args(["project", "change-set", "evidence", "review", "--retained"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let report = &report["change_set_evidence"];
        assert_eq!(report["selection"], draft.selection);
        assert_eq!(report["phase"], "published");
        assert_eq!(
            report["snapshot"]["runs"][0]["id"],
            validated.id.to_string()
        );
        assert_eq!(
            report["snapshot"]["generations"][0]["id"],
            generation.id.to_string()
        );
        assert_eq!(
            report["snapshot"]["generations"][0]["services"][0]["artifact"],
            artifact.to_string()
        );
        assert_eq!(
            report["snapshot"]["generations"][0]["recorded_serving"],
            false
        );
        let promote = |prior_generation, prior_snapshot, overrides| {
            let pending = project
                .prepare_snapshot(&main, Some(prior_snapshot), &overrides)
                .unwrap();
            let plan = project
                .proposal_pipeline_plan(pending.operation, "app", &pipeline_path)
                .unwrap();
            let materialize = |into: &std::path::Path| {
                project
                    .materialize_proposal(pending.operation, into)
                    .map(|_| ())
            };
            let run = if image.is_some() {
                store.run_local_docker(&plan, materialize)
            } else {
                store.run_trusted_host(&plan, materialize)
            }
            .unwrap();
            project.attest_snapshot(pending.operation, run.id).unwrap();
            let next = project.resume_snapshot(pending.operation).unwrap();
            let rollout = project
                .rollout_promote(
                    "site",
                    Some(prior_generation),
                    &ravel::snapshots::SnapshotSelector::Id(next.id),
                    run.id,
                    &spec,
                )
                .unwrap();
            (next, rollout)
        };
        let (same, carried) = promote(generation.id, proposal.snapshot.id, BTreeMap::new());
        assert_ne!(same.id, proposal.snapshot.id);
        let manifest = project.manifest().unwrap();
        let app = manifest
            .manifest
            .components
            .iter()
            .find(|c| c.name == "app")
            .unwrap();
        let initial = project
            .resolve_snapshot(&ravel::snapshots::SnapshotSelector::Id(published))
            .unwrap();
        let original_app = initial
            .pins
            .iter()
            .find(|pin| pin.component == app.id)
            .unwrap();
        let (_, unrelated) = promote(
            carried.id,
            same.id,
            BTreeMap::from([("app".to_owned(), Revision::Commit(original_app.commit))]),
        );
        assert_ne!(unrelated.id, generation.id);
        let mut query = ravel::project_history::RolloutChangeSetQuery {
            change_set: "review",
            after: None,
            scan: 1,
            limit: 1,
            retained: false,
        };
        let page = project.rollout_change_set_evidence(&query).unwrap();
        assert_eq!(page.scanned, 1);
        assert!(page.matches.is_empty());
        query.retained = true;
        let mut matched = BTreeMap::new();
        loop {
            let page = project.rollout_change_set_evidence(&query).unwrap();
            assert!(page.scanned <= 1);
            for row in page.matches {
                assert!(
                    matched
                        .insert(row.generation.id, row.exact_publication)
                        .is_none()
                );
            }
            let Some(next) = page.next else {
                break;
            };
            query.after = Some(next);
        }
        assert_eq!(
            matched,
            BTreeMap::from([(generation.id, true), (carried.id, false)])
        );
        let cli = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .args(["--json", "--at"])
            .arg(&root)
            .args([
                "project",
                "rollout",
                "trace-change-set",
                "review",
                "--retained",
            ])
            .output()
            .unwrap();
        assert!(cli.status.success(), "{cli:?}");
        let page: serde_json::Value = serde_json::from_slice(&cli.stdout).unwrap();
        assert_eq!(
            page["rollout_change_set_evidence"]["matches"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }
}
fn identity() -> Identity {
    Identity {
        name: b"Fixture".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    }
}
