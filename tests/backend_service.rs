#![cfg(all(unix, feature = "backend"))]
use ravel::{
    backend_config::{BackendGeneration, BackendSpec, BackendState},
    format::Identity,
    repository::Repository,
    run_store::RunStore,
    selector::Revision,
};
use std::{
    fs,
    net::{Ipv4Addr, TcpListener},
    path::Path,
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

fn profile(image: &str, cmd: &str) -> BackendSpec {
    BackendSpec::parse(&format!(
        "schema=1\nimage='{image}'\ncontainer_port=8080\nhealth='/'\nargv={cmd}\n"
    ))
    .unwrap()
}
fn build(repo: &Repository, store: &RunStore, body: &str) -> Uuid {
    let root = &repo.info().root;
    fs::write(root.join("site"), body).unwrap();
    fs::write(root.join("pipeline.toml"),"schema=1\nname='site'\n[[tasks]]\nname='web'\nargv=['cp','site','index.html']\noutputs=['index.html']\n").unwrap();
    repo.stage_files(vec![
        "site".parse().unwrap(),
        "pipeline.toml".parse().unwrap(),
    ])
    .unwrap();
    let head = repo
        .commit_staged(
            &"main".parse().unwrap(),
            Identity {
                name: b"A".to_vec(),
                email: b"a@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            body.as_bytes().to_vec(),
        )
        .unwrap();
    let plan = repo
        .pipeline_plan(&Revision::Commit(head), &"pipeline.toml".parse().unwrap())
        .unwrap();
    let run = store
        .run_trusted_host(&plan, |into| {
            repo.materialize(&Revision::Commit(head), into).map(|_| ())
        })
        .unwrap();
    assert_eq!(run.state, "succeeded");
    run.id
}
fn port() -> u16 {
    TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

#[test]
fn backend_promotion_retains_exact_provenance_and_enforces_expected_generation() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let repo = Repository::initialize(root).unwrap();
    let store = RunStore::open(&root.join(".ravel"), true).unwrap();
    store.create_backend("web", port()).unwrap();
    let image = format!("busybox@sha256:{}", "a".repeat(64));
    let spec = profile(&image, "['/bin/sleep','15']");
    let first = build(&repo, &store, "one");
    let a = store
        .publish_backend("web", None, first, "web", &spec)
        .unwrap();
    assert_eq!(a.source, store.receipt(first).unwrap().history);
    assert!(
        store
            .publish_backend("web", None, first, "web", &spec)
            .is_err()
    );
    let next = build(&repo, &store, "two");
    let b = store
        .publish_backend("web", Some(a.id), next, "web", &spec)
        .unwrap();
    assert_ne!(a.artifact, b.artifact);
    assert_ne!(a.runtime, b.runtime);
    let rollback = store.select_backend("web", Some(b.id), Some(a.id)).unwrap();
    assert_eq!(rollback.desired, Some(a.id));
    assert_eq!(rollback.serving, None);
    store.create_backend("other", port()).unwrap();
    assert!(store.select_backend("other", None, Some(a.id)).is_err());
    assert!(
        BackendSpec::parse(
            "schema=1\nimage='busybox:latest'\ncontainer_port=8080\nhealth='/'\nargv=['true']\n"
        )
        .is_err()
    );
}

#[test]
fn mixed_rollout_promotion_verifies_static_files_before_changing_desired_state() {
    use ravel::{
        project::{ComponentSpec, Project},
        project_release::ReleaseSpec,
        snapshots::SnapshotSelector,
    };
    use std::collections::BTreeMap;
    let temp = tempfile::tempdir().unwrap();
    let app = temp.path().join("app");
    let home = temp.path().join("project");
    fs::create_dir(&app).unwrap();
    fs::create_dir(&home).unwrap();
    let repo = Repository::initialize(&app).unwrap();
    let main = "main".parse().unwrap();
    fs::write(
        app.join("pipeline.toml"),
        r#"
schema=1
name='mixed-local'
[[tasks]]
name='page'
argv=['/bin/sh','-c','printf "verified page" > index.html']
outputs=['index.html']
[[tasks]]
name='missing'
argv=['/bin/sh','-c','printf "no root file" > leaf.txt']
outputs=['leaf.txt']
[[tasks]]
name='oversized'
argv=['/bin/sh','-c','head -c 4194305 /dev/zero > index.html']
outputs=['index.html']
"#,
    )
    .unwrap();
    repo.stage_files(vec!["pipeline.toml".parse().unwrap()])
        .unwrap();
    repo.commit_staged(
        &main,
        Identity {
            name: b"Fixture".to_vec(),
            email: b"fixture@example.test".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        },
        b"mixed release outputs".to_vec(),
    )
    .unwrap();
    let project = Project::initialize(&home, "local-mixed").unwrap();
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
    let prepare = project
        .prepare_snapshot(&main, None, &BTreeMap::new())
        .unwrap();
    let exact = SnapshotSelector::Id(project.resume_snapshot(prepare.operation).unwrap().id);
    let plan = project
        .pipeline_plan(&exact, "app", &"pipeline.toml".parse().unwrap())
        .unwrap();
    let store = RunStore::open(&home.join(".ravel-project"), true).unwrap();
    let run = store
        .run_trusted_host(&plan, |into| {
            project.materialize_snapshot(&exact, into).map(|_| ())
        })
        .unwrap();
    assert!(run.full_coverage);
    let image = format!("busybox@sha256:{}", "a".repeat(64));
    let release = |task| {
        ReleaseSpec::parse(&format!(
        "schema=1\nmigration='none'\n[[services]]\nname='api'\ntask='page'\n[services.backend]\nschema=1\nimage='{image}'\ncontainer_port=8080\nhealth='/'\nargv=['true']\n[[services]]\nname='web'\ntask='{task}'\nrequires=['api']\n"
    )).unwrap()
    };
    project.rollout_init_backend("mixed", port()).unwrap();
    let accepted = project
        .rollout_promote("mixed", None, &exact, run.id, &release("page"))
        .unwrap();
    for (task, diagnostic) in [
        ("missing", "no index.html"),
        ("oversized", "4 MiB proxy response budget"),
    ] {
        let error = project
            .rollout_promote("mixed", Some(accepted.id), &exact, run.id, &release(task))
            .unwrap_err();
        assert!(error.to_string().contains(diagnostic), "{error}");
        let current = project.rollout_status("mixed").unwrap();
        assert_eq!(current.desired, Some(accepted.id));
        assert_eq!(current.serving, None); // This test never starts a provider.
    }
}

#[cfg(target_os = "linux")]
mod hosted {
    use super::*;
    use std::{
        io::{Read, Write},
        net::{SocketAddr, TcpStream},
        process::{Child, Command, Stdio},
    };
    struct Supervisor {
        child: Child,
        owner: Uuid,
    }
    impl Supervisor {
        fn start(root: &Path, owner: Uuid, number: usize) -> Self {
            let child = Command::new(env!("CARGO_BIN_EXE_ravel"))
                .arg("--at")
                .arg(root)
                .args([
                    "backend",
                    "serve",
                    "web",
                    "--trusted-docker",
                    "--requests",
                    &number.to_string(),
                ])
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            Self { child, owner }
        }
        fn start_project(root: &Path, owner: Uuid, number: usize) -> Self {
            Self::start_project_with_fallback(root, owner, number, None, false)
        }
        fn start_project_with_fallback(
            root: &Path,
            owner: Uuid,
            number: usize,
            fallback: Option<&str>,
            prewarm: bool,
        ) -> Self {
            let mut command = Command::new(env!("CARGO_BIN_EXE_ravel"));
            command.arg("--at").arg(root).args([
                "project",
                "rollout",
                "serve-backend",
                "group",
                "--trusted-docker",
                "--requests",
                &number.to_string(),
            ]);
            if let Some(pair) = fallback {
                command.args(["--health-fallback", pair]);
            }
            if prewarm {
                command.arg("--prewarm-recovery");
            }
            let child = command.stdout(Stdio::null()).spawn().unwrap();
            Self { child, owner }
        }
        fn finished(&mut self) {
            let deadline = Instant::now() + Duration::from_secs(7);
            loop {
                if let Some(status) = self.child.try_wait().unwrap() {
                    assert!(status.success());
                    return;
                }
                assert!(
                    Instant::now() < deadline,
                    "supervisor did not finish draining"
                );
                thread::sleep(Duration::from_millis(50));
            }
        }
    }
    impl Drop for Supervisor {
        fn drop(&mut self) {
            if self.child.try_wait().ok().flatten().is_none() {
                self.child.kill().ok();
                self.child.wait().ok();
            }
            let label = format!("label=org.ravel.backend={}", self.owner);
            if let Ok(out) = Command::new("docker")
                .args(["container", "ls", "-aq", "--filter", &label])
                .output()
            {
                for id in String::from_utf8_lossy(&out.stdout).lines() {
                    if id.bytes().all(|b| b.is_ascii_hexdigit()) {
                        let _ = Command::new("docker")
                            .args(["container", "rm", "-fv", id])
                            .output();
                    }
                }
            }
        }
    }
    fn until(store: &RunStore, predicate: impl Fn(&BackendState) -> bool) -> BackendState {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let state = store.backend("web").unwrap();
            if predicate(&state) {
                return state;
            }
            assert!(
                Instant::now() < deadline,
                "backend did not reconcile: {state:?}"
            );
            thread::sleep(Duration::from_millis(40));
        }
    }
    fn body(port: u16) -> String {
        body_at(port, "/")
    }
    fn body_at(port: u16, path: &str) -> String {
        let data = response_at(port, path);
        assert!(
            data.starts_with("HTTP/1.0 200") || data.starts_with("HTTP/1.1 200"),
            "{data}"
        );
        data.split_once("\r\n\r\n").unwrap().1.to_owned()
    }
    fn response_at(port: u16, path: &str) -> String {
        let addr: SocketAddr = (Ipv4Addr::LOCALHOST, port).into();
        for _ in 0..20 {
            if let Ok(mut conn) = TcpStream::connect_timeout(&addr, Duration::from_secs(2)) {
                conn.set_read_timeout(Some(Duration::from_secs(4))).unwrap();
                write!(
                    conn,
                    "GET {path} HTTP/1.0\r\nHost: localhost:{port}\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
                let mut data = String::new();
                conn.read_to_string(&mut data).unwrap();
                return data;
            }
            thread::sleep(Duration::from_millis(40));
        }
        panic!("could not connect to stable local listener");
    }

    #[test]
    #[ignore = "requires a preloaded Docker fixture"]
    fn project_backend_rollout_switches_only_complete_healthy_generations() {
        use ravel::{
            object::ObjectId,
            project::{ComponentSpec, Project},
            project_release::ReleaseSpec,
            snapshots::SnapshotSelector,
        };
        use std::collections::BTreeMap;
        let t = tempfile::tempdir().unwrap();
        let app = t.path().join("app");
        let root = t.path().join("project");
        fs::create_dir(&app).unwrap();
        fs::create_dir(&root).unwrap();
        let repo = Repository::initialize(&app).unwrap();
        let project = Project::initialize(&root, "coherent").unwrap();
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
        fs::write(app.join("pipeline.toml"), "schema=1\nname='group'\n[[tasks]]\nname='api'\nargv=['/bin/sh','-c','printf api: > index.html; cat app/page >> index.html']\noutputs=['index.html']\n[[tasks]]\nname='web'\nneeds=['api']\nargv=['/bin/sh','-c','printf web: > index.html; cat app/page >> index.html']\noutputs=['index.html']\n").unwrap();
        repo.stage_files(vec!["pipeline.toml".parse().unwrap()])
            .unwrap();
        let main = "main".parse().unwrap();
        let store = RunStore::open(&root.join(".ravel-project"), true).unwrap();
        let capture = |previous: Option<ObjectId>, body: &str| {
            fs::write(app.join("page"), body).unwrap();
            repo.stage_files(vec!["page".parse().unwrap()]).unwrap();
            let who = Identity {
                name: b"A".to_vec(),
                email: b"a@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            };
            let pin = repo
                .commit_staged(&main, who, body.as_bytes().to_vec())
                .unwrap();
            let intent = project
                .prepare_snapshot(
                    &main,
                    previous,
                    &BTreeMap::from([("app".to_owned(), Revision::Commit(pin))]),
                )
                .unwrap();
            let snapshot = project.resume_snapshot(intent.operation).unwrap().id;
            let selector = SnapshotSelector::Id(snapshot);
            let plan = project
                .pipeline_plan(&selector, "app", &"pipeline.toml".parse().unwrap())
                .unwrap();
            let receipt = store
                .run_trusted_host(&plan, |into| {
                    project.materialize_snapshot(&selector, into).map(|_| ())
                })
                .unwrap();
            assert_eq!(receipt.state, "succeeded");
            (snapshot, receipt.id)
        };
        let image = std::env::var("RAVEL_OCI_TEST_IMAGE").unwrap();
        let good = "['/bin/httpd','-f','-p','8080','-h','/artifact']";
        let spec_text = |web| {
            format!(
                "schema=1\nmigration='none'\n[[services]]\nname='api'\ntask='api'\n[services.backend]\nschema=1\nimage='{image}'\ncontainer_port=8080\nhealth='/'\nargv={good}\n[[services]]\nname='web'\ntask='web'\nrequires=['api']\n[services.backend]\nschema=1\nimage='{image}'\ncontainer_port=8080\nhealth='/'\nargv={web}\n",
            )
        };
        let spec = |web| ReleaseSpec::parse(&spec_text(web)).unwrap();
        let fixed = port();
        assert!(
            project
                .rollout_init_backend("group", fixed)
                .unwrap()
                .backend
        );
        let db = rusqlite::Connection::open(store.root().join("state.sqlite")).unwrap();
        let owner: String = db
            .query_row(
                "SELECT owner FROM project_runtime_rollouts WHERE name='group'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let owner = owner.parse().unwrap();
        assert!(project.rollout_serve("group", Some(0)).is_err());
        let (old, old_run) = capture(None, "one");
        let first = project
            .rollout_promote(
                "group",
                None,
                &SnapshotSelector::Id(old),
                old_run,
                &spec(good),
            )
            .unwrap();
        let await_state = |desired, observed, failed| {
            let deadline = Instant::now() + Duration::from_secs(45);
            loop {
                let status = project.rollout_status("group").unwrap();
                if status.desired == Some(desired)
                    && status.serving == Some(observed)
                    && status.problem.is_some() == failed
                {
                    return;
                }
                assert!(
                    Instant::now() < deadline,
                    "group did not reconcile: {status:?}"
                );
                thread::sleep(Duration::from_millis(70));
            }
        };
        let read = |suffix| {
            assert_eq!(body_at(fixed, "/api/"), format!("api:{suffix}"));
            assert_eq!(body_at(fixed, "/web/index.html"), format!("web:{suffix}"));
        };
        let mut runner = Supervisor::start_project(&root, owner, 12);
        await_state(first.id, first.id, false);
        read("one");
        let label = format!("label=org.ravel.backend={owner}");
        let nodes = |all: bool| {
            let result = Command::new("docker")
                .args([
                    "container",
                    "ls",
                    if all { "-aq" } else { "-q" },
                    "--filter",
                    &label,
                ])
                .output()
                .unwrap();
            assert!(result.status.success(), "{result:?}");
            let ids: Vec<_> = String::from_utf8(result.stdout)
                .unwrap()
                .lines()
                .map(str::to_owned)
                .collect();
            assert!(
                ids.iter()
                    .all(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_hexdigit()))
            );
            ids
        };
        let old_nodes = nodes(false);
        assert_eq!(old_nodes.len(), 2);
        let killed = &old_nodes[0];
        assert!(
            Command::new("docker")
                .args(["container", "kill", killed])
                .output()
                .unwrap()
                .status
                .success()
        );
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let owned = nodes(true);
            if owned.len() == 2 && !owned.contains(killed) {
                assert!(
                    owned.contains(&old_nodes[1]),
                    "the healthy backend was restarted"
                );
                break;
            }
            assert!(
                Instant::now() < deadline,
                "dead backend was not replaced: {owned:?}"
            );
            thread::sleep(Duration::from_millis(100));
        }
        await_state(first.id, first.id, false);
        read("one");
        let (next, next_run) = capture(Some(old), "two");
        let checked = project
            .preflight_backend_release(&SnapshotSelector::Id(next), next_run, &spec(good))
            .unwrap();
        assert_eq!(checked.ready, ["api", "web"]);
        assert_eq!(checked.snapshot, next.to_string());
        assert_eq!(checked.run, next_run);
        assert!(
            project
                .preflight_backend_release(
                    &SnapshotSelector::Id(next),
                    next_run,
                    &spec("['/bin/false']"),
                )
                .is_err()
        );
        await_state(first.id, first.id, false);
        read("one");

        let probe_home = fs::read_dir(store.root().join("backend-preflight"))
            .unwrap()
            .map(Result::unwrap)
            .find(|entry| entry.path().is_dir())
            .unwrap();
        let preflight_owner = probe_home.file_name().into_string().unwrap();
        assert_eq!(
            Uuid::parse_str(&preflight_owner).unwrap().get_version_num(),
            8
        );
        let find_preflight = |active: bool| {
            let label = format!("label=org.ravel.backend={preflight_owner}");
            let result = Command::new("docker")
                .args([
                    "container",
                    "ls",
                    if active { "-q" } else { "-aq" },
                    "--filter",
                    &label,
                ])
                .output()
                .unwrap();
            assert!(result.status.success(), "{result:?}");
            result.stdout
        };
        assert!(find_preflight(false).is_empty());
        let slow_spec = root.join("preflight-cut.toml");
        let slow = "['/bin/sh','-c','sleep 30; exec /bin/httpd -f -p 8080 -h /artifact']";
        fs::write(&slow_spec, spec_text(good).replace(good, slow)).unwrap();
        let mut probe = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(&root)
            .args(["project", "release-preflight"])
            .arg(&slow_spec)
            .args([
                "--snapshot",
                &next.to_string(),
                "--run",
                &next_run.to_string(),
            ])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::inherit())
            .spawn()
            .unwrap();
        let started = Instant::now();
        while find_preflight(true).is_empty() {
            assert!(
                probe.try_wait().unwrap().is_none(),
                "preflight exited before the cut"
            );
            if started.elapsed() > Duration::from_secs(15) {
                probe.kill().ok();
                probe.wait().ok();
                let _ = project.recover_backend_preflight();
                panic!("preflight container did not start");
            }
            thread::sleep(Duration::from_millis(60));
        }
        probe.kill().unwrap();
        probe.wait().unwrap();
        project.recover_backend_preflight().unwrap();
        assert!(find_preflight(false).is_empty());
        assert_eq!(nodes(false).len(), 2);
        await_state(first.id, first.id, false);

        let bad = project
            .rollout_promote(
                "group",
                Some(first.id),
                &SnapshotSelector::Id(next),
                next_run,
                &spec("['/bin/false']"),
            )
            .unwrap();
        await_state(bad.id, first.id, true);
        read("one");
        assert!(project.rollout_retry("group", first.id).is_err());
        let retry = project.rollout_retry("group", bad.id).unwrap();
        assert_eq!(retry.desired, Some(bad.id));
        assert!(retry.problem.is_none());
        await_state(bad.id, first.id, true);
        read("one");
        let exact_pipeline = store.receipt(next_run).unwrap().pipeline.parse().unwrap();
        project
            .follow_rollout(
                "group",
                &main,
                exact_pipeline,
                &spec_text(good),
                Some(bad.id),
            )
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(45);
        let good_generation = loop {
            let status = project.rollout_status("group").unwrap();
            if let Some(good) = status.desired.filter(|id| *id != bad.id) {
                if status.serving == Some(good) && status.problem.is_none() {
                    break good;
                }
            }
            assert!(
                Instant::now() < deadline,
                "follow did not activate both backends: {status:?}"
            );
            thread::sleep(Duration::from_millis(70));
        };
        assert_eq!(
            project
                .rollout_follow_status("group")
                .unwrap()
                .unwrap()
                .last_run,
            Some(next_run)
        );
        read("two");
        runner.finished();
        drop(runner);
        let rollback = project
            .rollout_rollback("group", good_generation, first.id)
            .unwrap();
        assert!(
            project
                .rollout_follow_status("group")
                .unwrap()
                .unwrap()
                .paused
        );
        let mut restarted = Supervisor::start_project(&root, owner, 2);
        await_state(rollback.id, rollback.id, false);
        read("one");
        restarted.finished();
        drop(restarted);

        // The same verified plan can atomically combine a Docker API with
        // a native static web surface. A bad new API must not leak its
        // candidate's new static bytes before the combined plan is ready.
        let mixed = |api| {
            let text = spec_text(good);
            let (mixed_text, _) = text.rsplit_once("[services.backend]").unwrap();
            ReleaseSpec::parse(&mixed_text.replace(good, api)).unwrap()
        };
        let mixed_probe = project
            .preflight_backend_release(&SnapshotSelector::Id(old), old_run, &mixed(good))
            .unwrap();
        assert_eq!(mixed_probe.ready, ["api", "web"]);
        assert_eq!(mixed_probe.snapshot, old.to_string());
        assert_eq!(
            project.rollout_status("group").unwrap().desired,
            Some(rollback.id)
        );
        assert!(find_preflight(false).is_empty());
        let mixed_first = project
            .rollout_promote(
                "group",
                Some(rollback.id),
                &SnapshotSelector::Id(old),
                old_run,
                &mixed(good),
            )
            .unwrap();
        let await_one_backend = || {
            // The route-map commit is intentionally visible before old
            // in-flight references release their containers. Check the
            // eventual native cleanup separately from route admission.
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                let owned = nodes(true);
                let running = nodes(false);
                if owned.len() == 1 && owned == running {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "mixed rollout did not retire superseded containers: {owned:?}, {running:?}"
                );
                thread::sleep(Duration::from_millis(80));
            }
        };
        let mut mixed_runner = Supervisor::start_project(&root, owner, 7);
        await_state(mixed_first.id, mixed_first.id, false);
        read("one");
        await_one_backend();

        assert!(
            project
                .preflight_backend_release(
                    &SnapshotSelector::Id(next),
                    next_run,
                    &mixed("['/bin/false']")
                )
                .is_err()
        );
        await_state(mixed_first.id, mixed_first.id, false);
        assert!(find_preflight(false).is_empty());
        let mixed_bad = project
            .rollout_promote(
                "group",
                Some(mixed_first.id),
                &SnapshotSelector::Id(next),
                next_run,
                &mixed("['/bin/false']"),
            )
            .unwrap();
        await_state(mixed_bad.id, mixed_first.id, true);
        read("one");
        await_one_backend();

        let mixed_ready = project
            .rollout_promote(
                "group",
                Some(mixed_bad.id),
                &SnapshotSelector::Id(next),
                next_run,
                &mixed(good),
            )
            .unwrap();
        await_state(mixed_ready.id, mixed_ready.id, false);
        read("two");
        assert_head_at(fixed, "/web/?cache=ignore", "web:two".len());
        mixed_runner.finished();
        drop(mixed_runner);
        let mixed_rollback = project
            .rollout_rollback("group", mixed_ready.id, mixed_first.id)
            .unwrap();
        let mut mixed_restarted = Supervisor::start_project(&root, owner, 4);
        await_state(mixed_rollback.id, mixed_rollback.id, false);
        read("one");
        await_one_backend();
        let first_api = nodes(false).remove(0);
        let kill = |id: &str| {
            let out = Command::new("docker")
                .args(["container", "kill", id])
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
        };
        kill(&first_api);
        let deadline = Instant::now() + Duration::from_secs(30);
        let replacement = loop {
            let owned = nodes(true);
            let running = nodes(false);
            if owned.len() == 1 && owned == running && running[0] != first_api {
                break running.into_iter().next().unwrap();
            }
            assert!(
                Instant::now() < deadline,
                "mixed API was not replaced: {owned:?}"
            );
            thread::sleep(Duration::from_millis(80));
        };
        kill(&replacement);
        await_state(mixed_rollback.id, mixed_rollback.id, true);
        let failed = project.rollout_status("group").unwrap().problem.unwrap();
        assert!(failed.contains("service api lost readiness"), "{failed}");
        assert!(
            failed.contains("automatic replacement already attempted"),
            "{failed}"
        );
        for path in ["/api/", "/web/"] {
            let response = response_at(fixed, path);
            assert!(
                response.starts_with("HTTP/1.0 503") || response.starts_with("HTTP/1.1 503"),
                "{response}"
            );
        }
        mixed_restarted.finished();
        drop(mixed_restarted);
        // Last observed generation is a recovery receipt, not a liveness claim.
        assert!(project.rollout_retry("group", mixed_ready.id).is_err());
        let retry = project.rollout_retry("group", mixed_rollback.id).unwrap();
        assert_eq!(retry.desired, Some(mixed_rollback.id));
        assert!(retry.problem.is_none());

        let new = project
            .rollout_promote(
                "group",
                Some(mixed_rollback.id),
                &SnapshotSelector::Id(next),
                next_run,
                &mixed(good),
            )
            .unwrap();
        for bad_pair in [
            format!("{}:{}", mixed_rollback.id, new.id),
            format!("{}:{}", new.id, Uuid::new_v4()),
        ] {
            assert!(
                project
                    .serve_backend_rollout_with_fallback(
                        "group",
                        Some(0),
                        bad_pair.parse().unwrap(),
                    )
                    .is_err()
            );
            let unchanged = project.rollout_status("group").unwrap();
            assert_eq!(unchanged.desired, Some(new.id));
            assert!(unchanged.problem.is_none());
        }
        let pair = format!("{}:{}", new.id, mixed_rollback.id);
        let mut fallback =
            Supervisor::start_project_with_fallback(&root, owner, 4, Some(&pair), false);
        await_state(new.id, new.id, false);
        read("two");
        await_one_backend();
        let before = nodes(false).remove(0);
        kill(&before);
        let deadline = Instant::now() + Duration::from_secs(30);
        let replacement = loop {
            let present = nodes(true);
            let running = nodes(false);
            if present.len() == 1 && present == running && running[0] != before {
                break running.into_iter().next().unwrap();
            }
            assert!(
                Instant::now() < deadline,
                "pinned rollout was not repaired: {present:?}"
            );
            thread::sleep(Duration::from_millis(80));
        };
        kill(&replacement);
        await_state(new.id, mixed_rollback.id, true);
        let status = project.rollout_status("group").unwrap();
        assert!(status.problem.unwrap().contains(&format!(
            "serving exact recovery generation {}",
            mixed_rollback.id
        )));
        read("one");
        fallback.finished();
        drop(fallback);
        assert!(nodes(true).is_empty());
        // Recovery changed serving, not the desired generation. Only its
        // exact original identity remains retryable.
        assert!(project.rollout_retry("group", mixed_rollback.id).is_err());
        let pending = project.rollout_retry("group", new.id).unwrap();
        assert_eq!(pending.desired, Some(new.id));
        assert_eq!(pending.serving, Some(mixed_rollback.id));
        assert!(pending.problem.is_none());

        // A warm recovery is explicitly requested and must reuse the ready
        // old API process, rather than quietly starting another old one.
        let mut warm = Supervisor::start_project_with_fallback(&root, owner, 4, Some(&pair), true);
        await_state(new.id, new.id, false);
        read("two");
        let deadline = Instant::now() + Duration::from_secs(30);
        let two = loop {
            let running = nodes(false);
            if running.len() == 2 && nodes(true) == running {
                break running;
            }
            assert!(Instant::now() < deadline, "warm standby did not start");
            thread::sleep(Duration::from_millis(80));
        };
        let content = |id: &str| {
            let result = Command::new("docker")
                .args(["container", "port", id, "8080/tcp"])
                .output()
                .unwrap();
            assert!(result.status.success(), "{result:?}");
            let address: SocketAddr = std::str::from_utf8(&result.stdout)
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            assert_eq!(address.ip(), std::net::IpAddr::V4(Ipv4Addr::LOCALHOST));
            body(address.port())
        };
        let mut old_id = None;
        let mut desired_id = None;
        for id in two {
            match content(&id).as_str() {
                "api:one" => old_id = Some(id),
                "api:two" => desired_id = Some(id),
                value => panic!("unexpected standby content {value:?}"),
            }
        }
        let old_id = old_id.unwrap();
        let desired_id = desired_id.unwrap();
        kill(&desired_id);
        let deadline = Instant::now() + Duration::from_secs(30);
        let repair = loop {
            let running = nodes(false);
            if running.len() == 2
                && running.contains(&old_id)
                && !running.contains(&desired_id)
                && nodes(true) == running
            {
                break running.into_iter().find(|id| id != &old_id).unwrap();
            }
            assert!(
                Instant::now() < deadline,
                "desired repair did not retain the standby"
            );
            thread::sleep(Duration::from_millis(80));
        };
        kill(&repair);
        await_state(new.id, mixed_rollback.id, true);
        assert_eq!(nodes(false), [old_id]);
        read("one");
        warm.finished();
        drop(warm);
        assert!(nodes(true).is_empty());
    }
    #[test]
    #[ignore = "requires preloaded real Docker; explicitly exercised in OCI qualification"]
    fn foreground_project_backend_runs_ci_and_preserves_healthy_mixed_routes() {
        use ravel::{
            object::ObjectId,
            project::{ComponentSpec, Project},
            snapshots::SnapshotSelector,
        };
        use std::collections::BTreeMap;

        let temp = tempfile::tempdir().unwrap();
        let app = temp.path().join("app");
        let root = temp.path().join("project");
        fs::create_dir(&app).unwrap();
        fs::create_dir(&root).unwrap();
        let repo = Repository::initialize(&app).unwrap();
        let project = Project::initialize(&root, "foreground").unwrap();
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
        let main = "main".parse().unwrap();
        let pipeline_path = "pipeline.toml".parse().unwrap();
        fs::write(
            app.join("pipeline.toml"),
            r#"schema=1
name='foreground'
[[tasks]]
name='api'
argv=['/bin/sh','-c','test "$(cat app/page)" != rejected && cp app/page index.html']
outputs=['index.html']
[[tasks]]
name='site'
needs=['api']
argv=['/bin/sh','-c','printf static: > index.html; cat app/page >> index.html']
outputs=['index.html']
"#,
        )
        .unwrap();
        repo.stage_files(vec!["pipeline.toml".parse().unwrap()])
            .unwrap();
        let capture = |previous: Option<ObjectId>, body: &str| {
            fs::write(app.join("page"), body).unwrap();
            repo.stage_files(vec!["page".parse().unwrap()]).unwrap();
            let pin = repo
                .commit_staged(
                    &main,
                    Identity {
                        name: b"Fixture".to_vec(),
                        email: b"fixture@example.test".to_vec(),
                        seconds: 1,
                        offset_minutes: 0,
                    },
                    body.as_bytes().to_vec(),
                )
                .unwrap();
            let intent = project
                .prepare_snapshot(
                    &main,
                    previous,
                    &BTreeMap::from([("app".to_owned(), Revision::Commit(pin))]),
                )
                .unwrap();
            project.resume_snapshot(intent.operation).unwrap().id
        };
        let first = capture(None, "first");
        let pipeline = project
            .pipeline_plan(&SnapshotSelector::Id(first), "app", &pipeline_path)
            .unwrap()
            .pipeline;
        let fixed = port();
        project.rollout_init_backend("group", fixed).unwrap();
        let image = std::env::var("RAVEL_OCI_TEST_IMAGE").expect("preloaded pinned provider");
        let release = format!(
            r#"schema=1
migration='none'
[[services]]
name='api'
task='api'
[services.backend]
schema=1
image='{image}'
container_port=8080
health='/'
argv=['/bin/httpd','-f','-p','8080','-h','/artifact']
[[services]]
name='site'
task='site'
requires=['api']
"#
        );
        project
            .follow_rollout("group", &main, pipeline, &release, None)
            .unwrap();
        let store = RunStore::open(&root.join(".ravel-project"), false).unwrap();
        let owner: String = rusqlite::Connection::open(store.root().join("state.sqlite"))
            .unwrap()
            .query_row(
                "SELECT owner FROM project_runtime_rollouts WHERE name='group'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let command = || {
            let mut c = Command::new(env!("CARGO_BIN_EXE_ravel"));
            c.arg("--at").arg(&root).args([
                "project",
                "rollout",
                "supervise",
                "group",
                "pipeline.toml",
                "--component",
                "app",
                "--trusted-host",
            ]);
            c
        };
        assert!(!command().output().unwrap().status.success());
        assert!(store.recent(10).unwrap().is_empty());
        let mut proc = Supervisor {
            child: command()
                .args(["--trusted-docker-backend", "--drain-on-stdin"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
            owner: owner.parse().unwrap(),
        };
        let wait_for = |snapshot: ObjectId, state: &str| {
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                if let Some(run) = store
                    .recent(10)
                    .unwrap()
                    .into_iter()
                    .find(|run| run.history == snapshot.to_string() && run.state == state)
                {
                    if state != "succeeded" {
                        return run.id;
                    }
                    // Read one runtime snapshot and require this exact Run's
                    // serving generation. Old desired==serving can still be
                    // true before the follow worker activates the new Run.
                    let trace = project.rollout_trace("group", None, false).unwrap();
                    if trace.rollout.serving == trace.rollout.desired
                        && trace.generations.iter().any(|generation| {
                            Some(generation.id) == trace.rollout.serving
                                && generation.run == run.id
                                && generation.snapshot == snapshot.to_string()
                        })
                    {
                        return run.id;
                    }
                }
                assert!(
                    Instant::now() < deadline,
                    "Project did not serve exact {snapshot}"
                );
                thread::sleep(Duration::from_millis(50));
            }
        };
        wait_for(first, "succeeded");
        assert_eq!(body_at(fixed, "/api/"), "first");
        assert_eq!(body_at(fixed, "/site/"), "static:first");
        assert!(
            !command()
                .args(["--trusted-docker-backend", "--requests", "1"])
                .output()
                .unwrap()
                .status
                .success()
        );

        let second = capture(Some(first), "second");
        wait_for(second, "succeeded");
        assert_eq!(body_at(fixed, "/api/"), "second");
        assert_eq!(body_at(fixed, "/site/"), "static:second");
        let healthy = project.rollout_status("group").unwrap().serving;
        let third = capture(Some(second), "rejected");
        wait_for(third, "failed");
        assert_eq!(body_at(fixed, "/api/"), "second");
        assert_eq!(body_at(fixed, "/site/"), "static:second");
        drop(proc.child.stdin.take().expect("launcher owns drain pipe"));
        proc.finished();
        let remaining = Command::new("docker")
            .args([
                "container",
                "ls",
                "-aq",
                "--filter",
                &format!("label=org.ravel.backend={owner}"),
            ])
            .output()
            .unwrap();
        assert!(remaining.status.success(), "{remaining:?}");
        assert!(
            remaining.stdout.is_empty(),
            "finished session retained Docker containers"
        );
        assert_eq!(store.recent(10).unwrap().len(), 3);
        assert_eq!(project.rollout_status("group").unwrap().serving, healthy);
    }

    fn assert_head(port: u16, size: usize) {
        assert_head_at(port, "/", size);
    }
    fn assert_head_at(port: u16, path: &str, size: usize) {
        let address: SocketAddr = (Ipv4Addr::LOCALHOST, port).into();
        let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(2)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(4)))
            .unwrap();
        write!(
            stream,
            "HEAD {path} HTTP/1.0\r\nHost: localhost:{port}\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        let (headers, body) = response.split_once("\r\n\r\n").unwrap();
        assert!(
            headers.starts_with("HTTP/1.0 200") || headers.starts_with("HTTP/1.1 200"),
            "{headers}"
        );
        assert!(
            headers
                .lines()
                .any(|header| header.eq_ignore_ascii_case(&format!("content-length: {size}"))),
            "{headers}"
        );
        assert!(body.is_empty());
    }

    #[test]
    #[ignore = "requires a preloaded Docker fixture"]
    fn backend_keeps_last_healthy_listener_during_failure_and_rolls_back() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        let repo = Repository::initialize(root).unwrap();
        let store = RunStore::open(&root.join(".ravel"), true).unwrap();
        let fixed = port();
        let state = store.create_backend("web", fixed).unwrap();
        let image = std::env::var("RAVEL_OCI_TEST_IMAGE").unwrap();
        let good = profile(&image, "['/bin/httpd','-f','-p','8080','-h','/artifact']");
        let bad = profile(&image, "['/bin/false']");
        let a = build(&repo, &store, "alpha");
        let b = build(&repo, &store, "beta");
        let publish = |prior: Option<Uuid>, run: Uuid, spec: &BackendSpec| -> BackendGeneration {
            store
                .publish_backend("web", prior, run, "web", spec)
                .unwrap()
        };
        let first = publish(None, a, &good);
        let mut runner = Supervisor::start(root, state.id, 7);
        until(&store, |state| state.serving == Some(first.id));
        assert_eq!(body(fixed), "alpha");
        assert_head(fixed, 5);

        let home = store
            .root()
            .join("backend-runtime")
            .join(state.id.to_string());
        let mounted_attempts = || {
            fs::read_dir(&home)
                .unwrap()
                .filter_map(|row| {
                    let row = row.unwrap();
                    let name = row.file_name().into_string().unwrap();
                    let id = name.parse::<Uuid>().ok()?;
                    (row.file_type().unwrap().is_dir() && id.to_string() == name).then_some(name)
                })
                .collect::<std::collections::BTreeSet<_>>()
        };
        let previous = mounted_attempts();
        assert_eq!(
            previous.len(),
            1,
            "expected exactly the serving attempt directory"
        );
        let missing = profile(
            &format!("busybox@sha256:{}", "f".repeat(64)),
            "['/bin/false']",
        );
        let absent = publish(Some(first.id), b, &missing);
        until(&store, |state| {
            state.desired == Some(absent.id) && state.problem.is_some()
        });
        assert_eq!(store.backend("web").unwrap().serving, Some(first.id));
        assert_eq!(
            mounted_attempts(),
            previous,
            "absent image staged an unused private artifact"
        );

        let rejected = publish(Some(absent.id), b, &bad);
        until(&store, |state| {
            state.desired == Some(rejected.id) && state.problem.is_some()
        });
        assert_eq!(store.backend("web").unwrap().serving, Some(first.id));
        assert_eq!(body(fixed), "alpha");
        let recorded = RunStore::open_read_only(&root.join(".ravel")).unwrap();
        let alpha = recorded
            .standalone_artifact_lineage(first.artifact.parse().unwrap(), 20, false)
            .unwrap();
        assert!(alpha.generations.iter().any(|row| {
            row.kind == "backend"
                && row.generation == first.id
                && row.run == a
                && !row.desired
                && row.recorded_serving
                && row.recorded_last_healthy
        }));
        let beta = recorded
            .standalone_artifact_lineage(rejected.artifact.parse().unwrap(), 20, false)
            .unwrap();
        assert!(beta.generations.iter().any(|row| {
            row.kind == "backend"
                && row.generation == rejected.id
                && row.run == b
                && row.desired
                && !row.recorded_serving
                && !row.recorded_last_healthy
        }));

        assert!(store.retry_backend("web", first.id).is_err());
        let retry = store.retry_backend("web", rejected.id).unwrap();
        assert_eq!(retry.desired, Some(rejected.id));
        assert!(retry.problem.is_none());
        until(&store, |state| {
            state.desired == Some(rejected.id) && state.problem.is_some()
        });
        assert_eq!(store.backend("web").unwrap().serving, Some(first.id));
        assert_eq!(body(fixed), "alpha");

        let second = publish(Some(rejected.id), b, &good);
        until(&store, |state| state.serving == Some(second.id));
        assert_eq!(body(fixed), "beta");

        store
            .select_backend("web", Some(second.id), Some(first.id))
            .unwrap();
        until(&store, |state| state.serving == Some(first.id));
        assert_eq!(body(fixed), "alpha");

        let docker_ids = || {
            let filter = format!("label=org.ravel.backend={}", state.id);
            let deadline = Instant::now() + Duration::from_secs(6);
            loop {
                let out = Command::new("docker")
                    .args(["container", "ls", "-q", "--filter", &filter])
                    .output()
                    .unwrap();
                assert!(out.status.success());
                let ids = String::from_utf8(out.stdout).unwrap();
                if ids.lines().count() == 1 {
                    return ids;
                }
                assert!(
                    Instant::now() < deadline,
                    "multiple backend instances survived rollout: {ids}"
                );
                thread::sleep(Duration::from_millis(50));
            }
        };
        let running = docker_ids();
        let equivalent = publish(Some(first.id), build(&repo, &store, "alpha"), &good);
        assert_ne!(equivalent.source, first.source);
        assert_eq!(equivalent.runtime, first.runtime);
        until(&store, |state| state.serving == Some(equivalent.id));
        assert_eq!(docker_ids(), running);
        assert_eq!(body(fixed), "alpha");
        runner.finished();

        let mut restarted = Supervisor::start(root, state.id, 1);
        until(&store, |state| state.serving == Some(equivalent.id));
        assert_eq!(body(fixed), "alpha");
        restarted.finished();
        store
            .select_backend("web", Some(equivalent.id), None)
            .unwrap();
        assert_eq!(store.backend("web").unwrap().desired, None);
    }
}
