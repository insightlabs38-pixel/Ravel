#![cfg(unix)]
use ravel::{
    format::Identity,
    project::{ComponentSpec, Project},
    repository::Repository,
};
use serde_json::Value;
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

const PIPE: &str = "schema=1
name='site'
[[tasks]]
name='page'
argv=['/bin/sh','-c','test -s app/page && cat app/page > index.html']
outputs=['index.html']
";
struct Fixture {
    temp: tempfile::TempDir,
    app: Repository,
    project: Project,
    dir: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let app_path = temp.path().join("app");
        let dir = temp.path().join("project");
        fs::create_dir(&app_path).unwrap();
        fs::create_dir(&dir).unwrap();
        let app = Repository::initialize(&app_path).unwrap();
        let project = Project::initialize(&dir, "watched").unwrap();
        project
            .add_component(
                &app,
                ComponentSpec {
                    name: "app".into(),
                    role: "source".into(),
                    mount: "app".into(),
                    requires: vec![],
                },
            )
            .unwrap();
        Self {
            temp,
            app,
            project,
            dir,
        }
    }

    fn publish(&self, payload: &str, config: &str) -> String {
        let who = Identity {
            name: b"Builder".to_vec(),
            email: b"build@example.test".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        };
        fs::write(self.app.info().root.join("page"), payload).unwrap();
        fs::write(self.app.info().root.join("pipeline.toml"), config).unwrap();
        self.app
            .stage_files(vec![
                "page".parse().unwrap(),
                "pipeline.toml".parse().unwrap(),
            ])
            .unwrap();
        self.app
            .commit_staged(&"main".parse().unwrap(), who, b"watched revision".to_vec())
            .unwrap();
        self.json(&["project", "snapshot", "create", "--pin", "app=@"])["snapshot"]["id"]
            .as_str()
            .unwrap()
            .to_owned()
    }
    fn cmd(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ravel"));
        cmd.arg("--at").arg(&self.dir).arg("--json").args(args);
        cmd
    }

    fn json(&self, args: &[&str]) -> Value {
        let out = self.cmd(args).output().unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }
}
struct Running(Child);
impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn watch_follows_exact_ref_reuses_only_its_receipt_and_serves_after_failed_build() {
    let fx = Fixture::new();
    let first = fx.publish("first page", PIPE);
    let pipeline = fx.json(&[
        "pipeline",
        "validate",
        "pipeline.toml",
        "--snapshot",
        &first,
        "--component",
        "app",
    ])["pipeline"]
        .as_str()
        .unwrap()
        .to_owned();
    let base_args = [
        "pipeline",
        "watch",
        "pipeline.toml",
        "--component",
        "app",
        "--pipeline",
        &pipeline,
        "--trusted-host",
    ];
    let spec = fx.temp.path().join("services.toml");
    fs::write(
        &spec,
        "schema=1\nmigration='none'\n[[services]]\nname='public'\ntask='page'\n",
    )
    .unwrap();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    fx.json(&[
        "project",
        "rollout",
        "init",
        "site",
        "--port",
        &port.to_string(),
    ]);
    fx.json(&[
        "project",
        "rollout",
        "follow",
        "site",
        spec.to_str().unwrap(),
        "--pipeline",
        &pipeline,
    ]);

    let mut watcher = Running(fx.cmd(&base_args).stdout(Stdio::piped()).spawn().unwrap());
    let mut server = Running(
        fx.cmd(&["project", "rollout", "serve", "site", "--requests", "3"])
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let output = watcher.0.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(output).lines() {
            if tx.send(line.unwrap()).is_err() {
                break;
            }
        }
    });
    let event = || {
        serde_json::from_str::<Value>(&rx.recv_timeout(Duration::from_secs(12)).unwrap()).unwrap()["watch"].clone()
    };
    let served = |page: &str| {
        let mut socket = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(4)))
            .unwrap();
        socket
            .write_all(b"GET /public/index.html HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        let mut response = String::new();
        socket.read_to_string(&mut response).unwrap();
        assert!(response.starts_with("HTTP/1.1 200"));
        assert!(response.ends_with(page), "{response:?}");
    };
    let wait_serving = |prior| {
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            let state = fx.project.rollout_status("site").unwrap();
            if let Some(id) = state
                .serving
                .filter(|id| Some(*id) != prior && state.desired == Some(*id))
            {
                break id;
            }
            assert!(
                Instant::now() < deadline,
                "never served candidate: {state:?}"
            );
            std::thread::sleep(Duration::from_millis(40));
        }
    };

    let initial = event();
    assert_eq!(initial["receipt"]["history"], first);
    assert_eq!(initial["receipt"]["full_coverage"], true);
    assert_eq!(initial["receipt"]["state"], "succeeded");
    let mut once = base_args.to_vec();
    once.push("--once");
    let overlap = fx.cmd(&once).output().unwrap();
    assert!(!overlap.status.success());
    assert!(String::from_utf8_lossy(&overlap.stderr).contains("already has an active watcher"));
    let first_serving = wait_serving(None);
    served("first page");

    let failed = fx.publish("", PIPE);
    // Shorter than the fallback reconciliation interval; this requires
    // the publication wake path rather than a routine timeout poll.
    let failure = serde_json::from_str::<Value>(
        &rx.recv_timeout(Duration::from_secs(5))
            .expect("watched publication did not wake"),
    )
    .unwrap()["watch"]
        .clone();
    assert_eq!(failure["receipt"]["history"], failed);
    assert_eq!(failure["receipt"]["state"], "failed");
    assert_eq!(
        fx.project.rollout_status("site").unwrap().serving,
        Some(first_serving)
    );
    served("first page");

    let unauthorized = fx.publish(
        "wrong pipeline",
        &PIPE.replace("name='site'", "name='changed'"),
    );
    let block = event();
    assert_eq!(block["event"], "blocked");
    assert_eq!(block["snapshot"], unauthorized);
    let last = fx.publish("new verified page", PIPE);
    fs::write(fx.app.info().root.join("page"), b"dirty must never serve").unwrap();
    let final_event = event();
    assert_eq!(final_event["receipt"]["history"], last);
    assert_eq!(final_event["receipt"]["state"], "succeeded");
    wait_serving(Some(first_serving));
    served("new verified page");
    assert!(server.0.wait().unwrap().success());
    watcher.0.kill().unwrap();
    watcher.0.wait().unwrap();
    reader.join().unwrap();

    let existing = fx.json(&once)["watch"].clone();
    assert_eq!(existing["existing_receipt"], true);
    assert_eq!(existing["receipt"], final_event["receipt"]);
    let runs = fx.json(&["pipeline", "list", "--project"]);
    assert_eq!(runs["runs"].as_array().unwrap().len(), 3);
    let no_authority = fx
        .cmd(&base_args[..base_args.len() - 1])
        .arg("--once")
        .output()
        .unwrap();
    assert!(!no_authority.status.success());
}
