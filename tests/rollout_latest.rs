#![cfg(unix)]
use ravel::{
    format::Identity,
    project::{ComponentSpec, Project},
    repository::Repository,
};
use std::{
    fs,
    io::{Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    process::{Command, Output},
    time::{Duration, Instant},
};

#[test]
fn latest_rollout_selects_exact_full_run_not_newer_cache_and_reuses_unchanged_plan() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    let root = temp.path().join("project");
    fs::create_dir(&source).unwrap();
    fs::create_dir(&root).unwrap();
    let repo = Repository::initialize(&source).unwrap();
    let project = Project::initialize(&root, "latest").unwrap();
    project
        .add_component(
            &repo,
            ComponentSpec {
                name: "app".into(),
                mount: "app".into(),
                role: "source".into(),
                requires: vec![],
            },
        )
        .unwrap();
    fs::write(source.join("page"), b"identical output").unwrap();
    fs::write(source.join("pipeline.toml"), "schema=1\nname='site'\n[[tasks]]\nname='page'\nargv=['/bin/sh','-c','cat app/page > index.html']\ninputs=['app/page']\noutputs=['index.html']\ndeterministic_host_cache=true\n").unwrap();
    repo.stage_files(vec![
        "pipeline.toml".parse().unwrap(),
        "page".parse().unwrap(),
    ])
    .unwrap();
    let who = Identity {
        name: b"Builder".to_vec(),
        email: b"builder@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    repo.commit_staged(&"main".parse().unwrap(), who, b"site".to_vec())
        .unwrap();
    let call = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(&root)
            .arg("--json")
            .args(args)
            .output()
            .unwrap()
    };
    let reply = |result: Output| {
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        serde_json::from_slice::<serde_json::Value>(&result.stdout).unwrap()
    };
    let first = reply(call(&["project", "snapshot", "create"]))["snapshot"].clone();
    let second = reply(call(&["project", "snapshot", "create"]))["snapshot"].clone();
    let old = first["id"].as_str().unwrap();
    let exact = second["id"].as_str().unwrap();
    assert_ne!(old, exact);
    assert_eq!(first["content"], second["content"]);
    let run = |snapshot: &str, reuse| {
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
        if reuse {
            args.extend(["--host-cache-scope", "exact-latest-fixture"]);
        }
        reply(call(&args))["run"].clone()
    };
    let earlier = run(old, true);
    let replay = run(exact, true);
    assert_eq!(replay["cache_of"], earlier["id"]);
    assert_eq!(replay["full_coverage"], false);
    let pipeline = earlier["pipeline"].as_str().unwrap();

    let spec = temp.path().join("services.toml");
    let release_definition = "schema=1\nmigration='none'\n[[services]]\nname='site'\ntask='page'\n";
    fs::write(&spec, release_definition).unwrap();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    drop(listener);
    reply(call(&[
        "project", "rollout", "init", "site", "--port", &port,
    ]));
    let promote = |pipeline: &str, expect: Option<&str>| {
        let mut args = vec![
            "project",
            "rollout",
            "promote-latest",
            "site",
            spec.to_str().unwrap(),
            "--snapshot",
            exact,
            "--pipeline",
            pipeline,
        ];
        if let Some(expect) = expect {
            args.extend(["--expect", expect]);
        }
        call(&args)
    };
    assert!(!promote(pipeline, None).status.success());
    assert!(project.rollout_status("site").unwrap().desired.is_none());

    let full = run(exact, false);
    run(exact, true);
    assert!(!promote(&"0".repeat(64), None).status.success());
    let first_promotion = reply(promote(pipeline, None));
    assert_eq!(first_promotion["run"], full["id"]);
    let first_generation = first_promotion["generation"]["id"].as_str().unwrap();
    assert_eq!(
        reply(promote(pipeline, Some(first_generation))),
        first_promotion
    );

    let newer = run(exact, false);
    run(exact, true);
    let newer_promotion = reply(promote(pipeline, Some(first_generation)));
    assert_eq!(newer_promotion["run"], newer["id"]);
    assert_ne!(newer_promotion["generation"]["id"], first_generation);
    assert!(!promote(pipeline, Some(first_generation)).status.success());

    let start = newer_promotion["generation"]["id"].as_str().unwrap();
    let follow = reply(call(&[
        "project",
        "rollout",
        "follow",
        "site",
        spec.to_str().unwrap(),
        "--pipeline",
        pipeline,
        "--expect",
        start,
    ]));
    assert_eq!(follow["follow"]["paused"], false);
    project.refresh_rollout_follow("site").unwrap();
    assert_eq!(
        project
            .rollout_status("site")
            .unwrap()
            .desired
            .unwrap()
            .to_string(),
        start
    );
    fs::write(&spec, b"dirty release spec is not consulted").unwrap();
    let third = reply(call(&["project", "snapshot", "create"]));
    let third = third["snapshot"]["id"].as_str().unwrap();
    let cached = run(third, true);
    assert_eq!(cached["full_coverage"], false);
    project.refresh_rollout_follow("site").unwrap();
    assert_eq!(
        project
            .rollout_status("site")
            .unwrap()
            .desired
            .unwrap()
            .to_string(),
        start
    );
    struct Server(std::process::Child);
    impl Drop for Server {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let mut server = Server(
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(&root)
            .args(["project", "rollout", "serve", "site", "--requests", "1"])
            .spawn()
            .unwrap(),
    );
    let ready = Instant::now() + Duration::from_secs(5);
    while project
        .rollout_status("site")
        .unwrap()
        .serving
        .map(|id| id.to_string())
        .as_deref()
        != Some(start)
    {
        assert!(
            Instant::now() < ready,
            "supervisor did not verify the existing exact generation"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let third_run = run(third, false);
    // The supervisor was already idle. The result must arrive over the
    // committed Run event well before the ten-second reconciliation interval.
    let deadline = Instant::now() + Duration::from_secs(3);
    let automatic = loop {
        let current = project.rollout_status("site").unwrap();
        if let Some(id) = current.desired.filter(|id| id.to_string() != start) {
            if current.serving == Some(id) {
                break id;
            }
        }
        assert!(
            Instant::now() < deadline,
            "Project follow never served a new exact candidate: {current:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(
        project
            .rollout_follow_status("site")
            .unwrap()
            .unwrap()
            .last_run
            .unwrap()
            .to_string(),
        third_run["id"].as_str().unwrap()
    );
    let mut socket = TcpStream::connect(format!("127.0.0.1:{port}")).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    socket
        .write_all(b"GET /site/index.html HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .unwrap();
    let mut response = String::new();
    socket.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 200"));
    assert!(response.ends_with("identical output"));
    assert!(server.0.wait().unwrap().success());
    let manual = project
        .rollout_rollback("site", automatic, first_generation.parse().unwrap())
        .unwrap();
    assert!(
        project
            .rollout_follow_status("site")
            .unwrap()
            .unwrap()
            .paused
    );
    let trace = reply(call(&["project", "rollout", "trace", "site", "--deep"]))["trace"].clone();
    assert_eq!(trace["rollout"]["desired"], manual.id.to_string());
    assert_eq!(trace["rollout"]["serving"], automatic.to_string());
    assert_eq!(trace["follow"]["paused"], true);
    assert_eq!(trace["observed_follow_tip"], third);
    let rows = trace["generations"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["previous"], automatic.to_string());
    assert_eq!(rows[0]["snapshot"], exact);
    assert_eq!(rows[0]["run"], full["id"]);
    assert_eq!(rows[1]["snapshot"], third);
    assert_eq!(rows[1]["run"], third_run["id"]);
    assert_eq!(rows[0]["pins"][0]["name"], "app");
    assert_eq!(rows[0]["pins"][0]["commit"], rows[1]["pins"][0]["commit"]);
    assert_eq!(
        rows[0]["services"][0]["artifact"],
        rows[1]["services"][0]["artifact"]
    );
    assert!(
        rows.iter()
            .all(|row| row["services"][0]["payload"] == "verified")
    );
    let artifact = rows[0]["services"][0]["artifact"].as_str().unwrap();
    for name in ["older-site", "live-site"] {
        reply(call(&[
            "pipeline",
            "artifact-pin",
            name,
            artifact,
            "--project",
        ]));
    }
    let query = |extra: &[&str]| {
        let mut args = vec!["project", "artifact-lineage", artifact];
        args.extend_from_slice(extra);
        reply(call(&args))["artifact_lineage"].clone()
    };
    let lineage = query(&[]);
    assert_eq!(lineage["artifact"], artifact);
    assert_eq!(
        lineage["retention_pins"],
        serde_json::json!(["live-site", "older-site"])
    );
    assert_eq!(lineage["more_retention_pins"], false);
    let generation_links = lineage["generations"].as_array().unwrap();
    assert_eq!(generation_links.len(), 2);
    assert!(
        generation_links
            .iter()
            .any(|row| row["desired"] == true && row["generation"] == manual.id.to_string())
    );
    assert!(
        generation_links.iter().any(
            |row| row["recorded_serving"] == true && row["generation"] == automatic.to_string()
        )
    );
    assert!(
        lineage["runs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["run"] == replay["id"]
                && row["reuse"]["producer"] == earlier["id"]
                && row["full_coverage"] == false)
    );
    assert!(
        lineage["sources"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["history"] == third
                && row["recorded_snapshot"] == true
                && row["pins"][0]["component"] == "app")
    );
    let retained = query(&["--history"]);
    assert!(
        retained["generations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["generation"] == first_generation
                && row["desired"] == false
                && row["recorded_serving"] == false)
    );
    let capped = query(&["--limit", "1"]);
    assert_eq!(capped["runs"].as_array().unwrap().len(), 1);
    assert_eq!(capped["generations"].as_array().unwrap().len(), 1);
    assert_eq!(capped["more_run_links"], true);
    assert_eq!(capped["more_retention_pins"], true);
    assert_eq!(capped["more_generation_rows"], true);
    let full_links = lineage["runs"].as_array().unwrap();
    let mut observed = capped["runs"].as_array().unwrap().clone();
    let mut next = capped
        .get("next_runs_after")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);
    while let Some(after) = next {
        let page = query(&["--limit", "1", "--after-run", &after]);
        observed.extend(page["runs"].as_array().unwrap().iter().cloned());
        assert!(
            observed.len() <= full_links.len(),
            "artifact Run cursor repeated a link"
        );
        next = page
            .get("next_runs_after")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
    }
    assert_eq!(&observed, full_links);
    let missing = format!("{}:page:1", uuid::Uuid::new_v4());
    assert!(
        !call(&[
            "project",
            "artifact-lineage",
            artifact,
            "--after-run",
            &missing
        ])
        .status
        .success()
    );

    let historical = || {
        reply(call(&[
            "project",
            "rollout",
            "trace",
            "site",
            "--generation",
            first_generation,
        ]))["trace"]
            .clone()
    };
    assert_eq!(historical()["generations"][0]["id"], first_generation);
    assert_eq!(
        historical()["generations"][0]["services"][0]["payload"],
        "manifest_only"
    );
    assert!(
        !call(&[
            "project",
            "rollout",
            "trace",
            "site",
            "--generation",
            "00000000-0000-0000-0000-000000000000"
        ])
        .status
        .success()
    );

    let fourth = reply(call(&["project", "snapshot", "create"]));
    run(fourth["snapshot"]["id"].as_str().unwrap(), false);
    project.refresh_rollout_follow("site").unwrap();
    assert_eq!(
        project.rollout_status("site").unwrap().desired,
        Some(manual.id)
    );
    fs::write(&spec, release_definition).unwrap();
    let wrong_fence = call(&[
        "project",
        "rollout",
        "follow",
        "site",
        spec.to_str().unwrap(),
        "--pipeline",
        pipeline,
        "--expect",
        &automatic.to_string(),
    ]);
    assert!(!wrong_fence.status.success());
    assert!(
        project
            .rollout_follow_status("site")
            .unwrap()
            .unwrap()
            .paused
    );
    let reset = reply(call(&[
        "project",
        "rollout",
        "follow",
        "site",
        spec.to_str().unwrap(),
        "--pipeline",
        pipeline,
        "--expect",
        &manual.id.to_string(),
    ]));
    assert_eq!(reset["follow"]["paused"], false);
    project.refresh_rollout_follow("site").unwrap();
    let fourth_id = project.rollout_status("site").unwrap().desired.unwrap();
    assert_ne!(fourth_id, manual.id);
    assert!(project.unfollow_rollout("site").unwrap());
    assert!(project.rollout_follow_status("site").unwrap().is_none());
    assert_eq!(
        project.rollout_status("site").unwrap().desired,
        Some(fourth_id)
    );
    let state = reply(call(&["project", "rollout", "status", "site"]));
    let runtime = root.join(".ravel-project/runtime");
    let db_path = runtime.join("state.sqlite");
    let before = fs::read(&db_path).unwrap();
    let store = ravel::run_store::RunStore::open_read_only(&root.join(".ravel-project")).unwrap();
    let artifacts = store
        .run_artifacts(full["id"].as_str().unwrap().parse().unwrap())
        .unwrap();
    let blob = &artifacts[0].1.entries[0].blob;
    let object = runtime
        .join("artifact-pool/objects")
        .join(&blob[..2])
        .join(&blob[2..]);
    let saved = fs::read(&object).unwrap();
    fs::remove_file(&object).unwrap();
    assert_eq!(
        reply(call(&["project", "rollout", "trace", "site", "--deep"]))["trace"]["generations"][0]
            ["services"][0]["payload"],
        "missing"
    );
    fs::write(&object, vec![0; saved.len()]).unwrap();
    assert_eq!(
        reply(call(&["project", "rollout", "trace", "site", "--deep"]))["trace"]["generations"][0]
            ["services"][0]["payload"],
        "unreadable_or_invalid"
    );
    assert_eq!(
        historical()["generations"][0]["services"][0]["payload"],
        "manifest_only"
    );
    assert_eq!(fs::read(&db_path).unwrap(), before);
    assert_eq!(
        reply(call(&["project", "rollout", "status", "site"])),
        state
    );
    fs::write(&object, saved).unwrap();

    // Synthetic metadata mismatch: an unrelated release within the same
    // runtime cannot be matched to a named generation by its artifact alone.
    let db = rusqlite::Connection::open(db_path).unwrap();
    db.execute(
        "UPDATE project_generations SET evidence='{}' WHERE id=?1",
        [first_generation],
    )
    .unwrap();
    assert!(
        !call(&[
            "project",
            "rollout",
            "trace",
            "site",
            "--generation",
            first_generation
        ])
        .status
        .success()
    );
}

#[test]
fn spooled_rollout_exceeds_inline_budget_and_recovers_across_server_restarts() {
    use ravel::project_release::ReleaseSpec;
    const PAYLOAD: usize = 9 << 20;
    let scratch = tempfile::tempdir().unwrap();
    let src = scratch.path().join("src");
    let dst = scratch.path().join("project");
    fs::create_dir(&src).unwrap();
    fs::create_dir(&dst).unwrap();
    let repo = Repository::initialize(&src).unwrap();
    let project = Project::initialize(&dst, "spooled-proof").unwrap();
    project
        .add_component(
            &repo,
            ComponentSpec {
                name: "app".into(),
                mount: "app".into(),
                role: "source".into(),
                requires: vec![],
            },
        )
        .unwrap();
    fs::write(src.join("pipeline.toml"), format!(
        "schema=1\nname='spool'\n[[tasks]]\nname='build'\nargv=['/bin/sh','-c','cat app/page > index.html; dd if=/dev/zero of=a.bin bs=1048576 count={blocks}; cp a.bin b.bin']\ninputs=['app/page']\noutputs=['index.html','a.bin','b.bin']\n", blocks=PAYLOAD / (1<<20)
    )).unwrap();
    let call = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--json")
            .arg("--at")
            .arg(&dst)
            .args(args)
            .output()
            .unwrap()
    };
    let strict = |args: &[&str]| {
        let result = call(args);
        assert!(
            result.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        serde_json::from_slice::<serde_json::Value>(&result.stdout).unwrap()
    };
    let release = ReleaseSpec::parse(
        "schema=1\nmigration='none'\n[[services]]\nname='docs'\ntask='build'\n[[services]]\nname='site'\ntask='build'\n",
    ).unwrap();
    let new_source = |page: &[u8]| {
        fs::write(src.join("page"), page).unwrap();
        repo.stage_files(vec![
            "page".parse().unwrap(),
            "pipeline.toml".parse().unwrap(),
        ])
        .unwrap();
        repo.commit_staged(
            &"main".parse().unwrap(),
            Identity {
                name: b"Builder".to_vec(),
                email: b"builder@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            b"static candidate".to_vec(),
        )
        .unwrap();
        let snapshot = strict(&["project", "snapshot", "create", "--pin", "app=branch:main"])["snapshot"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let report = strict(&[
            "pipeline",
            "run",
            "pipeline.toml",
            "--snapshot",
            &snapshot,
            "--component",
            "app",
            "--trusted-host",
        ]);
        (
            snapshot
                .parse::<ravel::snapshots::SnapshotSelector>()
                .unwrap(),
            report["run"]["id"].as_str().unwrap().parse().unwrap(),
        )
    };
    let reserve = || TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let (inline, small, selected) = (reserve(), reserve(), reserve());
    let (inline_port, small_port, port) = (
        inline.local_addr().unwrap().port(),
        small.local_addr().unwrap().port(),
        selected.local_addr().unwrap().port(),
    );
    let budget = (4 * PAYLOAD + 2 * b"first!".len()) as u64;
    project.rollout_init("inline", inline_port).unwrap();
    project
        .rollout_init_spooled("under", small_port, budget - 1)
        .unwrap();
    assert!(project.rollout_init_spooled("bad", port, 0).is_err());
    let initialized = strict(&[
        "project",
        "rollout",
        "init",
        "wide",
        "--port",
        &port.to_string(),
        "--spool-budget",
        &budget.to_string(),
    ]);
    assert_eq!(initialized["rollout"]["spool_budget"], budget);
    drop((inline, small, selected));

    let (first_snapshot, first_run) = new_source(b"first!");
    for name in ["inline", "under"] {
        assert!(
            project
                .rollout_promote(name, None, &first_snapshot, first_run, &release)
                .is_err()
        );
        assert!(project.rollout_status(name).unwrap().desired.is_none());
    }
    let committed = project
        .rollout_promote("wide", None, &first_snapshot, first_run, &release)
        .unwrap();
    let fetch = |requests: &[(&str, &str)]| {
        let server = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(&dst)
            .args([
                "project",
                "rollout",
                "serve",
                "wide",
                "--requests",
                &requests.len().to_string(),
            ])
            .spawn()
            .unwrap();
        struct Reap(std::process::Child);
        impl Drop for Reap {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let mut server = Reap(server);
        let responses: Vec<_> = requests.iter().map(|(method, route)| {
            let deadline = Instant::now() + Duration::from_secs(8);
            let mut socket = loop {
                match TcpStream::connect((Ipv4Addr::LOCALHOST, port)) {
                    Ok(socket) => break socket,
                    Err(error) if error.kind() == std::io::ErrorKind::ConnectionRefused && Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => panic!("static rollout connection: {error}"),
                }
            };
            socket.set_read_timeout(Some(Duration::from_secs(8))).unwrap();
            write!(socket, "{method} {route} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n").unwrap();
            let mut response = Vec::new();
            socket.read_to_end(&mut response).unwrap();
            let split = response.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
            assert!(response.starts_with(b"HTTP/1.1 200 OK"));
            let header = String::from_utf8(response[..split].to_vec()).unwrap();
            (header, response.split_off(split + 4))
        }).collect();
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if let Some(exit) = server.0.try_wait().unwrap() {
                assert!(exit.success());
                break;
            }
            assert!(
                Instant::now() < deadline,
                "rollout supervisor did not drain"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        responses
    };
    let initial = fetch(&[
        ("HEAD", "/docs/a.bin"),
        ("GET", "/site/index.html"),
        ("GET", "/docs/b.bin"),
    ]);
    assert!(initial[0].0.contains(&format!("Content-Length: {PAYLOAD}")));
    assert!(initial[0].1.is_empty());
    assert_eq!(initial[1].1, b"first!");
    assert_eq!(initial[2].1.len(), PAYLOAD);
    assert!(initial[2].1.iter().all(|&byte| byte == 0));
    assert_eq!(
        project.rollout_status("wide").unwrap().serving,
        Some(committed.id)
    );

    let (next_snapshot, next_run) = new_source(b"second");
    let next = project
        .rollout_promote(
            "wide",
            Some(committed.id),
            &next_snapshot,
            next_run,
            &release,
        )
        .unwrap();
    assert_eq!(fetch(&[("GET", "/docs/index.html")])[0].1, b"second");
    project
        .rollout_rollback("wide", next.id, committed.id)
        .unwrap();
    assert_eq!(fetch(&[("GET", "/site/index.html")])[0].1, b"first!");
}
