#![cfg(unix)]
use ravel::{
    format::Identity, preview::StaticSite, repository::Repository, run_store::RunStore,
    selector::Revision,
};
use std::{
    fs,
    io::{Read, Write},
    net::{SocketAddr, TcpStream},
    thread,
    time::{Duration, Instant},
};

fn get(address: SocketAddr) -> String {
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream
        .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .unwrap();
    let mut bytes = String::new();
    stream.read_to_string(&mut bytes).unwrap();
    bytes
}
#[test]
fn spooled_standalone_deployment_serves_oversized_assets_and_preserves_healthy_route() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let repo = Repository::initialize(root).unwrap();
    let store = RunStore::open(&root.join(".ravel"), true).unwrap();
    let build = |mib: usize, word: &str| {
        fs::write(root.join("pipeline.toml"), format!(
            "schema=1\nname='wide-site'\n[[tasks]]\nname='site'\nargv=['/bin/sh','-ec','printf {word} > index.html; dd if=/dev/zero of=wide.bin bs=1048576 count=0 seek={mib} 2>/dev/null']\noutputs=['index.html','wide.bin']\n"
        )).unwrap();
        repo.stage_files(vec!["pipeline.toml".parse().unwrap()])
            .unwrap();
        let commit = repo
            .commit_staged(
                &"main".parse().unwrap(),
                Identity {
                    name: b"Fixture".to_vec(),
                    email: b"fixture@example.test".to_vec(),
                    seconds: 1,
                    offset_minutes: 0,
                },
                word.as_bytes().to_vec(),
            )
            .unwrap();
        let revision = Revision::Commit(commit);
        let plan = repo
            .pipeline_plan(&revision, &"pipeline.toml".parse().unwrap())
            .unwrap();
        let receipt = store
            .run_trusted_host(&plan, |into| repo.materialize(&revision, into).map(|_| ()))
            .unwrap();
        assert_eq!(receipt.state, "succeeded");
        receipt.id
    };
    let selected_run = build(34, "published");
    let bound = StaticSite::listen(([127, 0, 0, 1], 0).into()).unwrap();
    let address = bound.local_addr().unwrap();
    let normal = StaticSite::listen(([127, 0, 0, 1], 0).into()).unwrap();
    store
        .create_deployment("memory", normal.local_addr().unwrap().port())
        .unwrap();
    assert!(store.promote("memory", None, selected_run, "site").is_err());
    assert!(store.deployment("memory").unwrap().desired.is_none());
    let version = || {
        let db = rusqlite::Connection::open_with_flags(
            store.root().join("state.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        db.query_row("PRAGMA user_version", [], |row| row.get::<_, u32>(0))
            .unwrap()
    };
    assert_eq!(version(), 4);
    let older = rusqlite::Connection::open(store.root().join("state.sqlite")).unwrap();
    let budget = 36 << 20;
    store
        .create_deployment_spooled("spool", address.port(), budget)
        .unwrap();
    assert_eq!(version(), 5);
    assert_eq!(
        store.deployment("spool").unwrap().spool_budget,
        Some(budget)
    );
    assert!(
        store
            .create_deployment_spooled("spool", address.port(), 1)
            .is_err()
    );
    assert_eq!(
        store.deployment("spool").unwrap().spool_budget,
        Some(budget)
    );
    let selected = store.promote("spool", None, selected_run, "site").unwrap();
    // A previously-open writer using the old generation record shape
    // cannot bypass admission merely because its connection predates v5.
    let unfenced = older.execute(
        "INSERT INTO static_generations SELECT ?1,deployment,artifact,id,run,task FROM static_generations WHERE id=?2",
        [uuid::Uuid::new_v4().to_string(), selected.id.to_string()],
    ).unwrap_err();
    assert!(
        unfenced
            .to_string()
            .contains("requires generation admission")
    );
    drop(older);
    let mutator = RunStore::open(&root.join(".ravel"), false).unwrap();
    let server = thread::spawn(move || mutator.supervise("spool", bound, Some(2)).unwrap());
    let deadline = Instant::now() + Duration::from_secs(5);
    while store.deployment("spool").unwrap().serving != Some(selected.id) {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(20));
    }
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let end = (34 << 20) - 1;
    stream
        .write_all(
            format!(
                "GET /wide.bin HTTP/1.1\r\nHost: 127.0.0.1\r\nRange: bytes={}-{end}\r\n\r\n",
                end - 4095
            )
            .as_bytes(),
        )
        .unwrap();
    let mut reply = Vec::new();
    stream.read_to_end(&mut reply).unwrap();
    assert!(reply.starts_with(b"HTTP/1.1 206 "));
    let sep = reply
        .windows(4)
        .position(|bytes| bytes == b"\r\n\r\n")
        .unwrap()
        + 4;
    assert_eq!(&reply[sep..], &[0u8; 4096]);
    let too_wide = build(38, "must-not-publish");
    assert!(
        store
            .promote("spool", Some(selected.id), too_wide, "site")
            .is_err()
    );
    assert_eq!(
        store.deployment("spool").unwrap().desired,
        Some(selected.id)
    );
    assert!(get(address).ends_with("published"));
    server.join().unwrap();
    let reopened = RunStore::open(&root.join(".ravel"), false).unwrap();
    let listener = reopened.bind_deployment("spool").unwrap();
    let restarted = thread::spawn(move || reopened.supervise("spool", listener, Some(1)).unwrap());
    assert!(get(address).ends_with("published"));
    restarted.join().unwrap();

    let initial = store.receipt(selected_run).unwrap();
    let revision = Revision::Commit(initial.history.parse().unwrap());
    let plan = repo
        .pipeline_plan(&revision, &"pipeline.toml".parse().unwrap())
        .unwrap();
    store
        .follow_deployment("spool", plan.pipeline, "site")
        .unwrap();
    let replay = store
        .run_trusted_host(&plan, |into| repo.materialize(&revision, into).map(|_| ()))
        .unwrap();
    assert_eq!(replay.state, "succeeded");
    assert_eq!(
        store.refresh_deployment("spool").unwrap().desired,
        Some(selected.id)
    );
    assert_eq!(
        store.deployment_follow("spool").unwrap().unwrap().last_run,
        Some(replay.id)
    );
}

#[test]
fn supervisor_keeps_stable_address_across_promotion_and_rollback() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let repo = Repository::initialize(root).unwrap();
    fs::write(root.join("pipeline.toml"),"schema=1\nname='site'\n[[tasks]]\nname='web'\nargv=['cp','page','index.html']\noutputs=['index.html']\n").unwrap();
    let who = Identity {
        name: b"A".to_vec(),
        email: b"a@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let store = RunStore::open(&root.join(".ravel"), true).unwrap();
    let main = "main".parse().unwrap();
    let build = |body: &[u8]| {
        fs::write(root.join("page"), body).unwrap();
        repo.stage_files(vec![
            "page".parse().unwrap(),
            "pipeline.toml".parse().unwrap(),
        ])
        .unwrap();
        let commit = repo
            .commit_staged(&main, who.clone(), body.to_vec())
            .unwrap();
        let plan = repo
            .pipeline_plan(&Revision::Commit(commit), &"pipeline.toml".parse().unwrap())
            .unwrap();
        let result = store
            .run_trusted_host(&plan, |into| {
                repo.materialize(&Revision::Commit(commit), into)
                    .map(|_| ())
            })
            .unwrap();
        assert_eq!(result.state, "succeeded");
        result.id
    };
    let one = build(b"<h1>first</h1>");
    let two = build(b"<h1>second</h1>");
    let given = StaticSite::listen(([127, 0, 0, 1], 0).into()).unwrap();
    let address = given.local_addr().unwrap();
    store.create_deployment("demo", address.port()).unwrap();
    let status = || {
        let command = std::process::Command::new(env!("CARGO_BIN_EXE_ravel"))
            .current_dir(root)
            .args(["--json", "deploy", "status", "DEMO"])
            .output()
            .unwrap();
        assert!(command.status.success(), "{command:?}");
        serde_json::from_slice::<serde_json::Value>(&command.stdout).unwrap()
    };
    assert_eq!(status()["supervisor_presence"], "unknown");
    assert!(!store.root().join("supervisor-presence").exists());
    let g1 = store.promote("demo", None, one, "web").unwrap();
    let mutator = RunStore::open(&root.join(".ravel"), false).unwrap();
    let job = thread::spawn(move || mutator.supervise("demo", given, Some(3)).unwrap());
    assert!(get(address).ends_with("<h1>first</h1>"));
    assert_eq!(status()["supervisor_presence"], "observed");
    assert!(store.promote("demo", None, two, "web").is_err());
    let g2 = store.promote("demo", Some(g1.id), two, "web").unwrap();
    let wait = |id| {
        let deadline = Instant::now() + Duration::from_secs(5);
        while store.deployment("demo").unwrap().serving != Some(id) {
            assert!(Instant::now() < deadline, "generation was not observed");
            thread::sleep(Duration::from_millis(20));
        }
    };
    wait(g2.id);
    assert!(get(address).ends_with("<h1>second</h1>"));
    let back = store.rollback("demo", g2.id, g1.id).unwrap();
    assert_ne!(back.id, g1.id);
    assert_eq!(back.artifact, g1.artifact);
    wait(back.id);
    assert!(get(address).ends_with("<h1>first</h1>"));
    job.join().unwrap();
    assert_eq!(status()["supervisor_presence"], "not_observed");
    for keep in [true, false] {
        let mut args = vec!["--json", "pipeline", "artifact-lineage", &g1.artifact];
        if keep {
            args.push("--history");
        }
        let reply = std::process::Command::new(env!("CARGO_BIN_EXE_ravel"))
            .current_dir(root)
            .args(args)
            .output()
            .unwrap();
        assert!(reply.status.success(), "{reply:?}");
        let reply: serde_json::Value = serde_json::from_slice(&reply.stdout).unwrap();
        let report = &reply["artifact_lineage"];
        assert_eq!(report["runs"].as_array().unwrap().len(), 1);
        assert_eq!(report["runs"][0]["run"], one.to_string());
        let generations = report["generations"].as_array().unwrap();
        assert_eq!(generations.len(), if keep { 2 } else { 1 });
        assert!(generations.iter().any(|row| {
            row["kind"] == "static"
                && row["lane"] == "demo"
                && row["generation"] == back.id.to_string()
                && row["desired"] == true
                && row["recorded_serving"] == true
                && row["run"] == one.to_string()
        }));
        assert_eq!(
            generations
                .iter()
                .any(|row| row["generation"] == g1.id.to_string()),
            keep
        );
        assert!(
            !generations
                .iter()
                .any(|row| row["generation"] == g2.id.to_string())
        );
    }
    let observer = RunStore::open_read_only(&root.join(".ravel")).unwrap();
    assert!(
        observer
            .standalone_artifact_lineage(g1.artifact.parse().unwrap(), 1, true)
            .unwrap()
            .more_generation_rows
    );
    let fresh = RunStore::open(&root.join(".ravel"), false).unwrap();
    assert_eq!(fresh.deployment("demo").unwrap().desired, Some(back.id));
    let new_listener = fresh.bind_deployment("demo").unwrap();
    let restart = thread::spawn(move || fresh.supervise("demo", new_listener, Some(1)).unwrap());
    assert!(get(address).ends_with("<h1>first</h1>"));
    restart.join().unwrap();
    let pipeline = repo
        .pipeline_plan(&Revision::Current, &"pipeline.toml".parse().unwrap())
        .unwrap()
        .pipeline;
    store.follow_deployment("demo", pipeline, "web").unwrap();
    assert_eq!(
        store.refresh_deployment("demo").unwrap().desired,
        Some(back.id)
    );
    // A focused Run can emit a real artifact, but cannot publish it via
    // either an explicit promotion or an existing automatic follow rule.
    let focused_plan = repo
        .pipeline_plan(&Revision::Current, &"pipeline.toml".parse().unwrap())
        .unwrap();
    let focused_impact = repo
        .pipeline_impact(
            &Revision::Current,
            &Revision::Current,
            &"pipeline.toml".parse().unwrap(),
        )
        .unwrap();
    let focused = store
        .run_focused(&focused_plan, &focused_impact, false, |into| {
            repo.materialize(&Revision::Commit(focused_plan.history), into)
                .map(|_| ())
        })
        .unwrap();
    assert_eq!(focused.state, "succeeded");
    assert_eq!(focused.attempts[0].state, "succeeded");
    assert!(!focused.full_coverage);
    assert_eq!(store.run_artifacts(focused.id).unwrap().len(), 1);
    assert!(
        store
            .promote("demo", Some(back.id), focused.id, "web")
            .is_err()
    );
    assert_eq!(
        store.refresh_deployment("demo").unwrap().desired,
        Some(back.id)
    );
    assert!(
        store
            .deployment_follow("demo")
            .unwrap()
            .unwrap()
            .last_run
            .is_none()
    );
    let three = build(b"<h1>third</h1>");
    let promoted = store.refresh_deployment("demo").unwrap().desired.unwrap();
    assert_ne!(promoted, back.id);
    assert_eq!(
        store.deployment_follow("demo").unwrap().unwrap().last_run,
        Some(three)
    );
    let same_plan = repo
        .pipeline_plan(&Revision::Current, &"pipeline.toml".parse().unwrap())
        .unwrap();
    let repeated = store
        .run_trusted_host(&same_plan, |into| {
            repo.materialize(&Revision::Commit(same_plan.history), into)
                .map(|_| ())
        })
        .unwrap();
    assert_eq!(
        store.refresh_deployment("demo").unwrap().desired,
        Some(promoted)
    );
    assert_eq!(
        store.deployment_follow("demo").unwrap().unwrap().last_run,
        Some(repeated.id)
    );
    // A queued success and a manual rollback may race. If the refresh wins
    // first, the stale rollback must refuse; a successful rollback wins durably.
    let four = build(b"<h1>queued before rollback</h1>");
    let go = std::sync::Barrier::new(3);
    let (refreshed, rolled) = thread::scope(|scope| {
        let refresher = scope.spawn(|| {
            go.wait();
            store.refresh_deployment("demo")
        });
        let roller = scope.spawn(|| {
            go.wait();
            store.rollback("demo", promoted, g1.id)
        });
        go.wait();
        (refresher.join().unwrap().unwrap(), roller.join().unwrap())
    });
    let manual = match rolled {
        Ok(generation) => generation,
        Err(error) => {
            assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock);
            let current = refreshed.desired.unwrap();
            assert_ne!(current, promoted);
            assert_eq!(
                store.deployment_follow("demo").unwrap().unwrap().last_run,
                Some(four)
            );
            store.rollback("demo", current, g1.id).unwrap()
        }
    };
    assert!(store.deployment_follow("demo").unwrap().is_none());
    assert_eq!(
        store.refresh_deployment("demo").unwrap().desired,
        Some(manual.id)
    );
    let five = build(b"<h1>queued while unfollowed</h1>");
    assert_eq!(
        store.refresh_deployment("demo").unwrap().desired,
        Some(manual.id)
    );
    assert!(
        store
            .follow_deployment_at("demo", Some(promoted), pipeline, "web")
            .is_err()
    );
    assert!(store.deployment_follow("demo").unwrap().is_none());
    let reopened = RunStore::open(&root.join(".ravel"), false).unwrap();
    let listener = reopened.bind_deployment("demo").unwrap();
    let server = thread::spawn(move || reopened.supervise("demo", listener, Some(1)).unwrap());
    assert!(get(address).ends_with("<h1>first</h1>"));
    server.join().unwrap();
    store
        .follow_deployment_at("demo", Some(manual.id), pipeline, "web")
        .unwrap();
    assert_eq!(
        store.refresh_deployment("demo").unwrap().desired,
        Some(manual.id)
    );
    assert!(
        store
            .deployment_follow("demo")
            .unwrap()
            .unwrap()
            .last_run
            .is_none()
    );
    let six = build(b"<h1>new success after rearm</h1>");
    assert_ne!(six, five);
    assert_ne!(
        store.refresh_deployment("demo").unwrap().desired,
        Some(manual.id)
    );
    assert_eq!(
        store.deployment_follow("demo").unwrap().unwrap().last_run,
        Some(six)
    );
    assert!(store.unfollow_deployment("demo").unwrap());
}

#[test]
fn project_snapshot_produces_and_serves_a_multi_repository_artifact() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let create = |name: &str, file: &str, body: &[u8]| {
        let path = root.join(name);
        fs::create_dir(&path).unwrap();
        let repo = Repository::initialize(&path).unwrap();
        fs::write(path.join(file), body).unwrap();
        repo.stage_files(vec![file.parse().unwrap()]).unwrap();
        repo.commit_staged(
            &"main".parse().unwrap(),
            Identity {
                name: b"A".to_vec(),
                email: b"a@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            b"inputs".to_vec(),
        )
        .unwrap();
        repo
    };
    let app=create("app","pipeline.toml",b"schema=1\nname='site'\n[[tasks]]\nname='build'\nargv=['cp','content/page','index.html']\noutputs=['index.html']\n");
    let data = create("content", "page", b"<h1>cross-repository</h1>");
    let path = root.join("proj");
    fs::create_dir(&path).unwrap();
    let project = ravel::project::Project::initialize(&path, "site").unwrap();
    for (name, repo) in [("app", &app), ("content", &data)] {
        project
            .add_component(
                repo,
                ravel::project::ComponentSpec {
                    name: name.into(),
                    mount: name.into(),
                    role: "source".into(),
                    requires: vec![],
                },
            )
            .unwrap();
    }
    let branch = "main".parse().unwrap();
    let draft = project
        .prepare_snapshot(&branch, None, &std::collections::BTreeMap::new())
        .unwrap();
    let snapshot = project.resume_snapshot(draft.operation).unwrap();
    fs::write(data.info().root.join("page"), b"unrelated working edit").unwrap();
    let cli = |args: &[&str]| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(&path)
            .arg("--json")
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
    let run = cli(&[
        "pipeline",
        "run",
        "pipeline.toml",
        "--snapshot",
        "main",
        "--component",
        "app",
        "--trusted-host",
    ]);
    assert_eq!(run["run"]["history"], snapshot.id.to_string());
    let id = run["run"]["id"].as_str().unwrap();
    let listener = StaticSite::listen(([127, 0, 0, 1], 0).into()).unwrap();
    let addr = listener.local_addr().unwrap();
    cli(&[
        "deploy",
        "--project",
        "init",
        "site",
        "--port",
        &addr.port().to_string(),
    ]);
    cli(&[
        "deploy",
        "--project",
        "promote",
        "site",
        "--run",
        id,
        "--task",
        "build",
    ]);
    let store = RunStore::open(&path.join(".ravel-project"), false).unwrap();
    let server = thread::spawn(move || store.supervise("site", listener, Some(1)).unwrap());
    assert!(get(addr).ends_with("<h1>cross-repository</h1>"));
    server.join().unwrap();
    assert_eq!(
        fs::read(data.info().root.join("page")).unwrap(),
        b"unrelated working edit"
    );
}

#[test]
fn protected_publication_requires_exact_proposal_run_not_content_equivalence() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let source = root.join("source");
    fs::create_dir(&source).unwrap();
    let repo = Repository::initialize(&source).unwrap();
    fs::write(
        source.join("pipeline.toml"),
        b"schema=1\nname='proof'\n[[tasks]]\nname='check'\nargv=['true']\n",
    )
    .unwrap();
    repo.stage_files(vec!["pipeline.toml".parse().unwrap()])
        .unwrap();
    repo.commit_staged(
        &"main".parse().unwrap(),
        Identity {
            name: b"A".to_vec(),
            email: b"a@example.test".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        },
        b"proof".to_vec(),
    )
    .unwrap();
    let p = root.join("project");
    fs::create_dir(&p).unwrap();
    let project = ravel::project::Project::initialize(&p, "gated").unwrap();
    project
        .add_component(
            &repo,
            ravel::project::ComponentSpec {
                name: "app".into(),
                mount: "app".into(),
                role: "source".into(),
                requires: vec![],
            },
        )
        .unwrap();
    let identity = repo
        .pipeline_plan(&Revision::Current, &"pipeline.toml".parse().unwrap())
        .unwrap()
        .pipeline;
    let current = project.manifest().unwrap();
    let mut desired = current.manifest;
    desired.required_pipeline = Some(identity.to_string());
    project.apply_manifest(current.id, desired).unwrap();
    let main = "main".parse().unwrap();
    let first = project
        .prepare_snapshot(&main, None, &std::collections::BTreeMap::new())
        .unwrap();
    assert!(project.resume_snapshot(first.operation).is_err());
    let cli = |args: &[&str]| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(&p)
            .arg("--json")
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
    let frozen = project
        .proposal_pipeline_plan(first.operation, "app", &"pipeline.toml".parse().unwrap())
        .unwrap();
    let runtime = RunStore::open(&p.join(".ravel-project"), true).unwrap();
    let focus = ravel::impact::Impact {
        baseline: None,
        target: frozen.history.to_string(),
        pipeline: frozen.pipeline.to_string(),
        full: true,
        fallback: Some("baseline unavailable"),
        changed_regions: vec![],
        tasks: vec![ravel::impact::ImpactTask {
            name: "check".into(),
            selected: true,
            reason: "full fallback",
            trigger: None,
        }],
    };
    let provisional = runtime
        .run_focused(&frozen, &focus, false, |into| {
            project
                .materialize_proposal(first.operation, into)
                .map(|_| ())
        })
        .unwrap();
    assert_eq!(provisional.state, "succeeded");
    assert_eq!(provisional.attempts[0].state, "succeeded");
    assert!(!provisional.full_coverage);
    assert!(
        project
            .attest_snapshot(first.operation, provisional.id)
            .is_err()
    );
    let op = first.operation.to_string();
    let run_for = |operation: &str| {
        cli(&[
            "pipeline",
            "run",
            "pipeline.toml",
            "--proposal",
            operation,
            "--component",
            "app",
            "--trusted-host",
        ])
    };
    let run = run_for(&op);
    let run_id = run["run"]["id"].as_str().unwrap();
    cli(&["project", "snapshot", "attest", &op, "--run", run_id]);
    assert_eq!(
        project.resume_snapshot(first.operation).unwrap(),
        first.snapshot
    );
    let second = project
        .prepare_snapshot(
            &main,
            Some(first.snapshot.id),
            &std::collections::BTreeMap::new(),
        )
        .unwrap();
    assert_eq!(second.snapshot.content, first.snapshot.content);
    assert_ne!(second.snapshot.id, first.snapshot.id);
    assert!(
        project
            .attest_snapshot(second.operation, run_id.parse().unwrap())
            .is_err()
    );
    assert!(project.resume_snapshot(second.operation).is_err());
    assert_eq!(
        project.snapshot_ref(&main).unwrap(),
        Some(first.snapshot.id)
    );
    let second_run = run_for(&second.operation.to_string());
    let second_run = second_run["run"]["id"].as_str().unwrap().parse().unwrap();
    project
        .attest_snapshot(second.operation, second_run)
        .unwrap();
    project.resume_snapshot(second.operation).unwrap();
    let revert = project
        .prepare_snapshot_revert(
            &main,
            second.snapshot.id,
            &ravel::snapshots::SnapshotSelector::Id(first.snapshot.id),
        )
        .unwrap();
    assert_eq!(revert.snapshot.content, first.snapshot.content);
    assert_eq!(revert.revert_of, Some(first.snapshot.id));
    assert!(
        project
            .attest_snapshot(revert.operation, run_id.parse().unwrap())
            .is_err()
    );
    assert!(
        project
            .attest_snapshot(revert.operation, second_run)
            .is_err()
    );
    assert!(project.resume_snapshot(revert.operation).is_err());
    assert_eq!(
        project.snapshot_ref(&main).unwrap(),
        Some(second.snapshot.id)
    );
    let exact_run = run_for(&revert.operation.to_string());
    project
        .attest_snapshot(
            revert.operation,
            exact_run["run"]["id"].as_str().unwrap().parse().unwrap(),
        )
        .unwrap();
    assert_eq!(
        project.resume_snapshot(revert.operation).unwrap(),
        revert.snapshot
    );
}

#[test]
fn follow_publishes_after_commit_while_http_is_busy_and_failed_runs_keep_healthy_bytes() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let repo = Repository::initialize(root).unwrap();
    fs::write(root.join("pipeline.toml"),
        b"schema=1\nname='site'\n[[tasks]]\nname='web'\nargv=['/bin/sh','-c','test ! -e fail && cp page index.html']\noutputs=['index.html']\n").unwrap();
    let cli = |args: &[&str]| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(root)
            .arg("--json")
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
    let stage = |body: &[u8], fail: bool| {
        fs::write(root.join("page"), body).unwrap();
        let mut paths = vec!["page".parse().unwrap(), "pipeline.toml".parse().unwrap()];
        if fail {
            fs::write(root.join("fail"), b"break the build").unwrap();
            paths.push("fail".parse().unwrap());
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
            body.to_vec(),
        )
        .unwrap();
    };
    let store = RunStore::open(&root.join(".ravel"), true).unwrap();
    stage(b"healthy first", false);
    let initial = cli(&["pipeline", "run", "pipeline.toml", "--trusted-host"]);
    assert_eq!(initial["run"]["state"], "succeeded");
    let pipeline = initial["run"]["pipeline"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let run = initial["run"]["id"].as_str().unwrap().parse().unwrap();
    let listener = StaticSite::listen(([127, 0, 0, 1], 0).into()).unwrap();
    let addr = listener.local_addr().unwrap();
    store.create_deployment("demo", addr.port()).unwrap();
    let generation = store.promote("demo", None, run, "web").unwrap();
    store.follow_deployment("demo", pipeline, "web").unwrap();
    let supervisor = RunStore::open(&root.join(".ravel"), false).unwrap();
    let server = thread::spawn(move || supervisor.supervise("DEMO", listener, Some(4)));
    assert!(get(addr).ends_with("healthy first"));

    // This accepted request is deliberately waiting for the rest of its HTTP
    // request. Publication must not wait for the one-second read deadline.
    let mut slow = TcpStream::connect(addr).unwrap();
    slow.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n")
        .unwrap();
    thread::sleep(Duration::from_millis(70));
    stage(b"healthy second", false);
    let second = cli(&["pipeline", "run", "pipeline.toml", "--trusted-host"]);
    assert_eq!(second["run"]["state"], "succeeded");
    let started = Instant::now();
    let serving = loop {
        let status = store.deployment("demo").unwrap();
        if let Some(serving) = status.serving.filter(|id| *id != generation.id) {
            break serving;
        }
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "no local completion wake"
        );
        thread::sleep(Duration::from_millis(5));
    };
    assert!(
        started.elapsed() < Duration::from_millis(650),
        "waiting HTTP request blocked lifecycle"
    );
    slow.write_all(b"\r\n").unwrap();
    let mut read = String::new();
    slow.read_to_string(&mut read).unwrap();
    assert!(read.ends_with("healthy first"));
    assert!(get(addr).ends_with("healthy second"));

    stage(b"must not replace", true);
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(root)
        .arg("--json")
        .args(["pipeline", "run", "pipeline.toml", "--trusted-host"])
        .output()
        .unwrap();
    let failed: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(failed["run"]["state"], "failed");
    assert_eq!(store.deployment("demo").unwrap().desired, Some(serving));
    assert!(get(addr).ends_with("healthy second"));
    server.join().unwrap().unwrap();
}
