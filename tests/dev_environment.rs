use ravel::dev_spec::DevSpec;

fn example(image: &str) -> String {
    format!(
        r#"
schema=1
[services.dep]
image='{image}'
argv=['/bin/sh','-c','echo dep-ready; printf underlying > /tmp/index.html; exec httpd -f -p 8080 -h /tmp']
health=['/bin/sh','-c','wget -q -O- http://127.0.0.1:8080 | grep -q underlying']

[services.app]
image='{image}'
needs=['dep']
argv=['/bin/sh','-c','echo app-ready; wget -q -O /tmp/index.html http://dep:8080; exec httpd -f -p 8080 -h /tmp']
health=['/bin/sh','-c','wget -q -O- http://127.0.0.1:8080 | grep -q underlying']
ports=[{{target=8080}}]
[services.app.environment]
LITERAL='$UNCHANGED'
"#
    )
}

#[test]
fn strict_dev_definition_pins_images_and_renders_only_bounded_loopback_services() {
    let image = format!("busybox@sha256:{}", "a".repeat(64));
    let valid = example(&image);
    let spec = DevSpec::parse(&valid).unwrap();
    assert_eq!(spec.order().unwrap(), ["dep", "app"]);
    assert!(spec.compose_document(0, 0).is_err());
    let data = spec.compose_document(1000, 1000).unwrap();
    let v: serde_json::Value = serde_json::from_slice(&data).unwrap();
    let app = &v["services"]["app"];
    assert_eq!(app["ports"][0]["host_ip"], "127.0.0.1");
    assert_eq!(app["ports"][0]["target"], 8080);
    assert_eq!(app["depends_on"]["dep"]["condition"], "service_healthy");
    assert_eq!(app["environment"]["LITERAL"], "$$UNCHANGED");
    assert_eq!(app["user"], "1000:1000");
    assert_eq!(app["read_only"], true);
    assert!(app["volumes"].is_null());
    assert!(app["privileged"].is_null());
    assert!(DevSpec::parse(&valid.replace(&image, "busybox:latest")).is_err());
    assert!(DevSpec::parse(&valid.replace("needs=['dep']", "needs=['app']")).is_err());
    assert!(DevSpec::parse(&valid.replace("ports=[{target=8080}]", "privileged=true")).is_err());
    assert!(
        DevSpec::parse(&valid.replace("ports=[{target=8080}]", "ports=[{target=8080,host=80}]"))
            .is_err()
    );
    assert_ne!(
        spec.identity().unwrap(),
        DevSpec::parse(&valid.replace("$UNCHANGED", "new"))
            .unwrap()
            .identity()
            .unwrap()
    );
}

#[cfg(target_os = "linux")]
mod hosted {
    use super::*;
    use ravel::repository::Repository;
    use std::{
        fs,
        io::{Read, Write},
        net::{SocketAddr, TcpStream},
        path::Path,
        process::{Command, Output},
        time::Duration,
    };

    fn cmd(root: &Path, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(root)
            .args(["--json", "dev"])
            .args(args)
            .output()
            .unwrap()
    }
    fn success(root: &Path, args: &[&str]) -> serde_json::Value {
        let out = cmd(root, args);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }
    fn get(endpoint: SocketAddr, phase: &str) -> String {
        let mut stream = TcpStream::connect_timeout(&endpoint, Duration::from_secs(3))
            .unwrap_or_else(|e| panic!("{phase}: could not connect to {endpoint}: {e}"));
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        stream
            .write_all(b"GET / HTTP/1.0\r\nHost: localhost\r\n\r\n")
            .unwrap();
        let mut data = String::new();
        stream.read_to_string(&mut data).unwrap();
        data
    }
    struct Stop<'a>(&'a Path);
    impl Drop for Stop<'_> {
        fn drop(&mut self) {
            let _ = cmd(self.0, &["down", "demo"]);
        }
    }
    fn image() -> String {
        std::env::var("RAVEL_OCI_TEST_IMAGE").expect("preload the pinned Docker fixture")
    }
    fn service_id(status: &serde_json::Value, service: &str) -> String {
        status["environment"]["services"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["Service"] == service)
            .unwrap()["ID"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    struct Starter(std::process::Child);
    impl Drop for Starter {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn local_docker() -> Command {
        let binary = ["/usr/bin/docker", "/usr/local/bin/docker"]
            .into_iter()
            .find(|path| Path::new(path).is_file())
            .expect("test requires Ravel's supported local Docker provider");
        let mut command = Command::new(binary);
        command
            .env_clear()
            .arg("--host=unix:///var/run/docker.sock");
        command
    }

    fn owned_app(project: uuid::Uuid, include_stopped: bool) -> Option<String> {
        let project = format!(
            "label=com.docker.compose.project=ravel-{}",
            project.simple()
        );
        let out = local_docker()
            .args([
                "container",
                "ls",
                if include_stopped { "-aq" } else { "-q" },
                "--no-trunc",
                "--filter",
                &project,
                "--filter",
                "label=com.docker.compose.service=app",
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let text = String::from_utf8(out.stdout).unwrap();
        let id = text.trim();
        if id.is_empty() {
            return None;
        }
        assert_eq!(id.len(), 64, "expected one full owned container ID");
        assert!(id.bytes().all(|b| b.is_ascii_hexdigit()));
        Some(id.to_owned())
    }

    #[test]
    #[ignore = "requires Docker Compose and a preloaded trusted image"]
    fn interrupted_start_reuses_the_durable_attempt_and_existing_container() {
        use std::process::Stdio;
        use std::time::Instant;

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        Repository::initialize(root).unwrap();
        let file = root.join("resume.toml");
        fs::write(
            &file,
            format!(
                r#"
schema=1
[services.app]
image='{}'
argv=['/bin/sh','-c','echo interrupted-attempt-ready; printf resumed > /tmp/index.html; exec httpd -f -p 8080 -h /tmp']
health=['/bin/sh','-c','test -f /tmp/ravel-resume-ready']
ports=[{{target=8080}}]
"#,
                image()
            ),
        )
        .unwrap();
        let file = file.to_str().unwrap();
        let state_dir = root.join(".ravel/dev/demo");
        let phase = || -> serde_json::Value {
            serde_json::from_slice(&fs::read(state_dir.join("state.json")).unwrap()).unwrap()
        };
        let read_attempt = || fs::read(state_dir.join("log-attempt.json")).unwrap();
        let _stop = Stop(root);
        let mut starter = Starter(
            Command::new(env!("CARGO_BIN_EXE_ravel"))
                .arg("--at")
                .arg(root)
                .args(["--json", "dev", "up", "demo", file, "--trusted-docker"])
                .stdout(Stdio::null())
                .stderr(Stdio::inherit())
                .spawn()
                .unwrap(),
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        let state_path = state_dir.join("state.json");
        let (project, original_id) = loop {
            assert!(
                starter.0.try_wait().unwrap().is_none(),
                "starter exited too early"
            );
            assert!(Instant::now() < deadline, "owned container did not start");
            if state_path.is_file() {
                let current = phase();
                assert_eq!(current["phase"], "starting");
                let project = current["project"]
                    .as_str()
                    .unwrap()
                    .parse::<uuid::Uuid>()
                    .unwrap();
                if let Some(id) = owned_app(project, false) {
                    break (project, id);
                }
            }
            std::thread::sleep(Duration::from_millis(25));
        };
        let original_attempt = read_attempt();
        starter.0.kill().unwrap();
        assert!(!starter.0.wait().unwrap().success());
        assert_eq!(phase()["phase"], "starting");
        let ready = local_docker()
            .args(["exec", &original_id, "touch", "/tmp/ravel-resume-ready"])
            .output()
            .unwrap();
        assert!(
            ready.status.success(),
            "{}",
            String::from_utf8_lossy(&ready.stderr)
        );
        let current = success(root, &["up", "demo", file, "--trusted-docker"]);
        assert_eq!(current["environment"]["desired"], "active");
        assert_eq!(read_attempt(), original_attempt);
        assert_eq!(
            owned_app(project, false).as_deref(),
            Some(original_id.as_str())
        );
        let port = success(root, &["port", "demo", "app", "8080"]);
        let address: SocketAddr = port["address"].as_str().unwrap().parse().unwrap();
        assert!(get(address, "resumed startup").ends_with("resumed"));
        success(root, &["down", "demo"]);
        let captured = success(root, &["logs", "demo"]);
        let log = captured["log"].as_str().unwrap();
        assert_eq!(log.matches("interrupted-attempt-ready").count(), 1, "{log}");
        assert_eq!(owned_app(project, true), None);
    }

    #[test]
    #[ignore = "requires Docker Compose and a preloaded trusted image"]
    fn healthy_dependency_services_have_stable_loopback_access_and_explicit_lifecycle() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        Repository::initialize(root).unwrap();
        let file = root.join("dev.toml");
        let definition = example(&image());
        fs::write(&file, &definition).unwrap();
        let file = file.to_str().unwrap();
        let _stop = Stop(root);
        let valid = success(root, &["validate", file]);
        assert_eq!(valid["started"], false);
        assert!(!cmd(root, &["up", "demo", file]).status.success());
        let up = success(root, &["up", "demo", file, "--trusted-docker"]);
        assert_eq!(up["environment"]["desired"], "active");
        assert_eq!(up["environment"]["services"].as_array().unwrap().len(), 2);
        let old = service_id(&up, "app");
        let port = success(root, &["port", "demo", "app", "8080"]);
        let address: SocketAddr = port["address"].as_str().unwrap().parse().unwrap();
        assert!(address.ip().is_loopback());
        assert!(get(address, "initial startup").ends_with("underlying"));
        let same = success(root, &["up", "demo", file, "--trusted-docker"]);
        assert_eq!(service_id(&same, "app"), old);
        assert_eq!(success(root, &["port", "demo", "app", "8080"]), port);
        let shell = cmd(
            root,
            &[
                "shell",
                "demo",
                "app",
                "--",
                "/bin/sh",
                "-c",
                "printf '%s' \"$LITERAL\"",
            ],
        );
        assert!(
            shell.status.success(),
            "{}",
            String::from_utf8_lossy(&shell.stderr)
        );
        assert_eq!(shell.stdout, b"$UNCHANGED");
        let restarted = success(root, &["restart", "demo", "app"]);
        assert_eq!(service_id(&restarted, "app"), old);
        let live = success(root, &["port", "demo", "app", "8080"]);
        let address: SocketAddr = live["address"].as_str().unwrap().parse().unwrap();
        assert!(get(address, "after explicit restart").ends_with("underlying"));
        fs::write(file, definition.replace("$UNCHANGED", "different")).unwrap();
        assert!(
            !cmd(root, &["up", "demo", file, "--trusted-docker"])
                .status
                .success()
        );
        assert_eq!(service_id(&success(root, &["status", "demo"]), "app"), old);
        assert!(
            success(root, &["logs", "demo", "app"])["log"]
                .as_str()
                .unwrap()
                .contains("app-ready")
        );
        success(root, &["down", "demo"]);
        let stopped = success(root, &["status", "demo"]);
        assert_eq!(stopped["environment"]["desired"], "stopped");
        assert_eq!(stopped["environment"]["services"], serde_json::json!([]));
        assert!(
            success(root, &["logs", "demo"])["log"]
                .as_str()
                .unwrap()
                .contains("dep-ready")
        );
        assert!(TcpStream::connect_timeout(&address, Duration::from_secs(1)).is_err());

        // Make a distinct stopped-generation attempt after a successful
        // environment already produced logs. Only the new attempt belongs
        // to the new Stopped result, even when startup never reached Ready.
        let broken = definition.replace(
            "echo app-ready; wget -q -O /tmp/index.html http://dep:8080; exec httpd -f -p 8080 -h /tmp",
            "echo second-generation-failed; exit 29",
        );
        fs::write(file, broken).unwrap();
        let retry = cmd(root, &["up", "demo", file, "--trusted-docker"]);
        assert!(!retry.status.success());
        assert_eq!(
            success(root, &["status", "demo"])["environment"]["desired"],
            "stopped"
        );
        let after = success(root, &["logs", "demo"]);
        let log = after["log"].as_str().unwrap();
        assert!(log.contains("second-generation-failed"), "{log}");
        assert!(!log.contains("app-ready"), "{log}");
    }

    #[test]
    #[ignore = "requires Docker Compose and a preloaded trusted image"]
    fn failed_initial_start_cleans_the_partial_project() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        Repository::initialize(root).unwrap();
        let file = root.join("broken.toml");
        fs::write(&file,example(&image()).replace("echo app-ready; wget -q -O /tmp/index.html http://dep:8080; exec httpd -f -p 8080 -h /tmp","echo first-generation-failed; exit 29")).unwrap();
        let file = file.to_str().unwrap();
        let _stop = Stop(root);
        let run = cmd(root, &["up", "demo", file, "--trusted-docker"]);
        assert!(!run.status.success());
        let stopped = success(root, &["status", "demo"]);
        assert_eq!(stopped["environment"]["desired"], "stopped", "{stopped}");
        let captured = success(root, &["logs", "demo"]);
        assert!(
            captured["log"]
                .as_str()
                .unwrap()
                .contains("first-generation-failed"),
            "{captured}"
        );
        let project: uuid::Uuid = stopped["environment"]["project"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        let filter = format!(
            "label=com.docker.compose.project=ravel-{}",
            project.simple()
        );
        let out = Command::new("docker")
            .args(["container", "ls", "-aq", "--filter", &filter])
            .output()
            .unwrap();
        assert!(out.status.success() && out.stdout.is_empty());
    }
}
