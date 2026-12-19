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
}
