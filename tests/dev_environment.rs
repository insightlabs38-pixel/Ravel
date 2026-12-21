use ravel::{
    dev_spec::DevSpec,
    format::Identity,
    object::ObjectId,
    project::{ComponentSpec, Project},
    repository::Repository,
};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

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

#[test]
fn compute_ceilings_are_inspectable_and_require_explicit_wider_approval() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    Repository::initialize(root).unwrap();
    let valid = example(&format!("busybox@sha256:{}", "a".repeat(64)));
    let default = DevSpec::parse(&valid).unwrap();
    assert_eq!(default.admit_compute(None).unwrap().total.memory_mib, 1024);
    let config = format!("{valid}\n[services.app.resources]\ncpu_millis=1250\nmemory_mib=640\n");
    let spec = DevSpec::parse(&config).unwrap();
    assert_ne!(spec.identity().unwrap(), default.identity().unwrap());
    assert!(spec.admit_compute(None).is_err());
    for limit in ["2249:1152", "2250:1151"] {
        assert!(spec.admit_compute(Some(limit.parse().unwrap())).is_err());
    }
    let plan = spec
        .admit_compute(Some("2250:1152".parse().unwrap()))
        .unwrap();
    assert_eq!(plan.total.cpu_millis, 2250);
    assert_eq!(plan.total.memory_mib, 1152);
    let json: serde_json::Value =
        serde_json::from_slice(&spec.compose_document(1000, 1000).unwrap()).unwrap();
    let app = &json["services"]["app"];
    assert_eq!(app["mem_limit"], "640m");
    assert_eq!(app["memswap_limit"], "640m");
    assert_eq!(app["cpus"], 1.25);
    assert_eq!(app["pids_limit"], 128);
    assert_eq!(app["read_only"], true);
    assert!(app["privileged"].is_null());
    assert_eq!(json["services"]["dep"]["mem_limit"], "512m");
    assert!(DevSpec::parse(&config.replace("1250", "0")).is_err());
    let path = root.join("cfg.toml");
    fs::write(&path, config).unwrap();
    let path = path.to_str().unwrap();
    let unchecked = json_success(invoke(root, &["dev", "validate", path]));
    assert_eq!(unchecked["started"], false);
    assert_eq!(unchecked["resource_plan"]["explicit_budget_required"], true);
    assert!(
        !invoke(
            root,
            &["dev", "validate", path, "--resource-budget", "2250:1151"]
        )
        .status
        .success()
    );
    let accepted = json_success(invoke(
        root,
        &["dev", "validate", path, "--resource-budget", "2250:1152"],
    ));
    assert_eq!(accepted["resource_plan"]["total"]["memory_mib"], 1152);
    assert!(!root.join(".ravel/dev").exists());
    #[cfg(unix)]
    {
        let failure = invoke(root, &["dev", "up", "demo", path, "--trusted-docker"]);
        assert!(!failure.status.success());
        assert!(String::from_utf8_lossy(&failure.stderr).contains("--resource-budget"));
        assert!(!root.join(".ravel/dev").exists());
    }
}

#[test]
fn tracked_input_configuration_requires_an_immutable_source_and_rejects_aliases() {
    let t = tempfile::tempdir().unwrap();
    let cfg = t.path().join("dev.toml");
    let def = example(&format!("busybox@sha256:{}", "a".repeat(64)));
    let with_paths = def.replace(
        "needs=['dep']",
        "needs=['dep']\ntracked_inputs=['app/site','deps/theme.css']",
    );
    let spec = DevSpec::parse(&with_paths).unwrap();
    assert!(spec.requires_tracked_inputs());
    assert!(spec.compose_document(1000, 1000).is_err());
    for paths in ["['../config']", "['app/site','app/site']", "['/absolute']"] {
        assert!(
            DevSpec::parse(&with_paths.replace("['app/site','deps/theme.css']", paths)).is_err()
        );
    }
    fs::write(&cfg, &with_paths).unwrap();
    assert!(
        !invoke(t.path(), &["dev", "validate", cfg.to_str().unwrap()])
            .status
            .success()
    );
}

fn invoke(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(root)
        .arg("--json")
        .args(args)
        .output()
        .unwrap()
}

fn json_success(out: Output) -> serde_json::Value {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn commit_spec(repo: &Repository, bytes: &str) -> ObjectId {
    fs::write(repo.info().root.join("development.toml"), bytes).unwrap();
    repo.stage_files(vec!["development.toml".parse().unwrap()])
        .unwrap();
    commit(repo)
}

fn commit(repo: &Repository) -> ObjectId {
    repo.commit_staged(
        &"main".parse().unwrap(),
        Identity {
            name: b"Fixture".to_vec(),
            email: b"fixture@example.test".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        },
        b"Track development definition".to_vec(),
    )
    .unwrap()
}

fn bind(project: &Project, repo: &Repository, name: &str) {
    project
        .add_component(
            repo,
            ComponentSpec {
                name: name.into(),
                mount: name.into(),
                role: "source".into(),
                requires: Vec::new(),
            },
        )
        .unwrap();
}

#[test]
fn development_definitions_use_exact_commits_and_published_component_pins_without_docker() {
    let t = tempfile::tempdir().unwrap();
    let [app, lib, project] = ["app", "lib", "project"].map(|name| {
        let dir = t.path().join(name);
        fs::create_dir(&dir).unwrap();
        dir
    });
    let app_repo = Repository::initialize(&app).unwrap();
    let lib_repo = Repository::initialize(&lib).unwrap();
    let project_model = Project::initialize(&project, "development").unwrap();
    let original = example(&format!("busybox@sha256:{}", "a".repeat(64)));
    let wrong = original.replace("$UNCHANGED", "changed");
    let old_commit = commit_spec(&app_repo, &original).to_string();
    commit_spec(&lib_repo, &wrong);
    bind(&project_model, &app_repo, "app");
    bind(&project_model, &lib_repo, "lib");
    let create = |extra: &[&str]| {
        let mut args = vec!["project", "snapshot", "create"];
        args.extend(extra);
        json_success(invoke(&project, &args))["snapshot"]["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let old_snapshot = create(&[]);
    let new_commit = commit_spec(&app_repo, &wrong).to_string();
    let new_snapshot = create(&["--pin", "app=@"]);
    assert_ne!(old_snapshot, new_snapshot);
    fs::write(app.join("development.toml"), "uncommitted invalid TOML").unwrap();
    let by_commit = json_success(invoke(
        &app,
        &[
            "dev",
            "validate",
            "development.toml",
            "--revision",
            &old_commit,
        ],
    ));
    let by_snapshot = |snap: &str, component: &str| {
        json_success(invoke(
            &project,
            &[
                "dev",
                "validate",
                "development.toml",
                "--snapshot",
                snap,
                "--component",
                component,
            ],
        ))
    };
    let pinned = by_snapshot(&old_snapshot, "app");
    let newer = by_snapshot(&new_snapshot, "app");
    let other = by_snapshot(&old_snapshot, "lib");
    assert_eq!(by_commit["source"]["kind"], "repository");
    assert_eq!(pinned["source"]["kind"], "project");
    assert_eq!(by_commit["source"]["commit"], old_commit);
    assert_eq!(pinned["source"]["snapshot"], old_snapshot);
    assert_eq!(newer["source"]["commit"], new_commit);
    assert_eq!(
        by_commit["source"]["repository"],
        pinned["source"]["repository"]
    );
    assert_eq!(by_commit["source"]["config"], pinned["source"]["config"]);
    assert_eq!(by_commit["identity"], pinned["identity"]);
    assert_ne!(newer["identity"], pinned["identity"]);
    assert_eq!(newer["identity"], other["identity"]);
    assert_ne!(other["source"]["repository"], newer["source"]["repository"]);
    assert_eq!(pinned["started"], false);
    for args in [
        vec![
            "dev",
            "validate",
            "development.toml",
            "--snapshot",
            &old_snapshot,
        ],
        vec![
            "dev",
            "validate",
            "development.toml",
            "--snapshot",
            &old_snapshot,
            "--component",
            "absent",
        ],
        vec![
            "dev",
            "validate",
            "../development.toml",
            "--snapshot",
            &old_snapshot,
            "--component",
            "app",
        ],
        vec![
            "dev",
            "up",
            "candidate",
            "development.toml",
            "--snapshot",
            &old_snapshot,
            "--component",
            "app",
        ],
    ] {
        assert!(!invoke(&project, &args).status.success(), "{args:?}");
    }
    assert!(!project.join(".ravel-project/dev").exists());
    assert!(!app.join(".ravel/dev").exists());
}

#[cfg(target_os = "linux")]
mod hosted {
    use super::*;
    use std::{
        io::{Read, Write},
        net::{SocketAddr, TcpStream},
        time::Duration,
    };

    fn cmd(root: &Path, args: &[&str]) -> Output {
        let mut dev_args = vec!["dev"];
        dev_args.extend(args);
        invoke(root, &dev_args)
    }
    fn success(root: &Path, args: &[&str]) -> serde_json::Value {
        json_success(cmd(root, args))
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
    fn pinned_project_dev_stays_on_one_verified_snapshot_until_stopped() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        let component_root = root.join("app");
        let project_root = root.join("project");
        fs::create_dir(&component_root).unwrap();
        fs::create_dir(&project_root).unwrap();
        let app = Repository::initialize(&component_root).unwrap();
        let project = Project::initialize(&project_root, "pinned-dev").unwrap();
        let spec = example(&image());
        let original = commit_spec(&app, &spec).to_string();
        bind(&project, &app, "app");
        let snapshot = |args: &[&str]| {
            let mut command = vec!["project", "snapshot", "create"];
            command.extend(args);
            json_success(invoke(&project_root, &command))["snapshot"]["id"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        let first = snapshot(&[]);
        let next = commit_spec(&app, &format!("# different tracked bytes\n{spec}")).to_string();
        let second = snapshot(&["--pin", "app=@"]);
        assert_ne!(next, original);
        assert_ne!(first, second);
        fs::write(
            component_root.join("development.toml"),
            "invalid dirty bytes",
        )
        .unwrap();

        struct StopProject<'a>(&'a Path);
        impl Drop for StopProject<'_> {
            fn drop(&mut self) {
                let _ = cmd(self.0, &["down", "demo", "--project"]);
            }
        }
        let _stop = StopProject(&project_root);
        let up = |id: &str| {
            cmd(
                &project_root,
                &[
                    "up",
                    "demo",
                    "development.toml",
                    "--snapshot",
                    id,
                    "--component",
                    "app",
                    "--trusted-docker",
                ],
            )
        };
        let status = || success(&project_root, &["status", "demo", "--project"]);
        let boot = json_success(up(&first));
        assert_eq!(boot["environment"]["source"]["snapshot"], first);
        assert_eq!(boot["environment"]["source"]["commit"], original);
        let service = service_id(&boot, "app");
        let repeated = json_success(up(&first));
        assert_eq!(service_id(&repeated, "app"), service);
        let other = up(&second);
        assert!(!other.status.success());
        assert!(String::from_utf8_lossy(&other.stderr).contains("configuration or source changed"));
        assert_eq!(
            status()["environment"]["source"],
            boot["environment"]["source"]
        );
        let port = success(&project_root, &["port", "demo", "app", "8080", "--project"]);
        let address = port["address"].as_str().unwrap().parse().unwrap();
        assert!(get(address, "pinned Snapshot").ends_with("underlying"));
        success(&project_root, &["down", "demo", "--project"]);
        let rebased = json_success(up(&second));
        assert_eq!(rebased["environment"]["source"]["snapshot"], second);
        assert_eq!(
            rebased["environment"]["identity"],
            boot["environment"]["identity"]
        );
        assert_ne!(service_id(&rebased, "app"), service);
        assert_eq!(status()["environment"]["source"]["commit"], next);
        success(&project_root, &["down", "demo", "--project"]);
        assert_eq!(status()["environment"]["source"]["snapshot"], second);
    }

    #[test]
    #[ignore = "requires Docker Compose and a preloaded trusted image"]
    fn source_views_bind_only_exact_pinned_component_inputs_read_only() {
        let t = tempfile::tempdir().unwrap();
        let [app, lib, root] = ["app", "lib", "project"].map(|n| {
            let dir = t.path().join(n);
            fs::create_dir(&dir).unwrap();
            dir
        });
        let app_repo = Repository::initialize(&app).unwrap();
        let lib_repo = Repository::initialize(&lib).unwrap();
        let project = Project::initialize(&root, "mounted-dev-tests").unwrap();
        let image = image();
        let config = format!(
            r#"
schema=1
[services.web]
image='{image}'
needs=['worker']
tracked_inputs=['app/page','lib/theme']
ports=[{{target=8080}}]
argv=['/bin/sh','-eu','-c','test ! -e /ravel/source/app/omitted; cat /ravel/source/app/page /ravel/source/lib/theme > /tmp/index.html; exec httpd -f -p 8080 -h /tmp']
[services.worker]
image='{image}'
tracked_inputs=['lib/theme']
argv=['/bin/sh','-eu','-c','test ! -e /ravel/source/app; test -f /ravel/source/lib/theme; exec sleep 60']
[services.web.resources]
cpu_millis=1250
memory_mib=640
"#
        );
        for (repo, files) in [
            (
                &app_repo,
                vec![
                    ("page", "app-v1 "),
                    ("omitted", "not shared"),
                    ("development.toml", config.as_str()),
                ],
            ),
            (&lib_repo, vec![("theme", "theme-v1")]),
        ] {
            for (path, bytes) in &files {
                fs::write(repo.info().root.join(path), bytes).unwrap();
            }
            repo.stage_files(
                files
                    .iter()
                    .map(|(path, _)| path.parse().unwrap())
                    .collect(),
            )
            .unwrap();
            commit(repo);
        }
        bind(&project, &app_repo, "app");
        bind(&project, &lib_repo, "lib");
        let frozen =
            json_success(invoke(&root, &["project", "snapshot", "create"]))["snapshot"]["id"]
                .as_str()
                .unwrap()
                .to_owned();
        fs::write(app.join("page"), "dirty app").unwrap();
        fs::write(lib.join("theme"), "dirty theme").unwrap();
        let status = |sub: &str| success(&root, &[sub, "demo", "--project"]);
        struct StopProject<'a>(&'a Path);
        impl Drop for StopProject<'_> {
            fn drop(&mut self) {
                let _ = cmd(self.0, &["down", "demo", "--project"]);
            }
        }
        let _stop = StopProject(&root);
        let launch = |budget: &str, compute: &str| {
            cmd(
                &root,
                &[
                    "up",
                    "demo",
                    "development.toml",
                    "--snapshot",
                    &frozen,
                    "--component",
                    "app",
                    "--trusted-docker",
                    "--source-byte-budget",
                    budget,
                    "--resource-budget",
                    compute,
                ],
            )
        };
        let too_little_memory = launch("23", "2250:1151");
        assert!(!too_little_memory.status.success());
        assert!(
            String::from_utf8_lossy(&too_little_memory.stderr)
                .contains("aggregate resource budget")
        );
        assert!(!root.join(".ravel-project/dev").exists());
        let too_small = launch("22", "2250:1152");
        assert!(!too_small.status.success());
        assert!(String::from_utf8_lossy(&too_small.stderr).contains("logical byte budget"));
        let state = json_success(launch("23", "2250:1152"));
        let id = service_id(&state, "web");
        let inspected = local_docker().args(["inspect", &id]).output().unwrap();
        assert!(inspected.status.success());
        let inspect: serde_json::Value = serde_json::from_slice(&inspected.stdout).unwrap();
        let limits = &inspect[0]["HostConfig"];
        assert_eq!(limits["NanoCpus"], 1_250_000_000);
        assert_eq!(limits["Memory"], 640u64 << 20);
        assert_eq!(limits["MemorySwap"], 640u64 << 20);
        assert_eq!(limits["PidsLimit"], 128);
        assert_eq!(limits["ReadonlyRootfs"], true);
        assert_eq!(state["environment"]["source"]["snapshot"], frozen);
        assert_eq!(state["environment"]["tracked_source_bytes"], 23);
        let read = || {
            let p = success(&root, &["port", "demo", "web", "8080", "--project"]);
            let address = p["address"]
                .as_str()
                .unwrap()
                .parse::<SocketAddr>()
                .unwrap();
            get(address, "verified read-only source")
        };
        assert!(read().ends_with("app-v1 theme-v1"));
        let write = cmd(
            &root,
            &[
                "shell",
                "demo",
                "worker",
                "--project",
                "--",
                "/bin/sh",
                "-c",
                "printf changed > /ravel/source/lib/theme",
            ],
        );
        assert!(!write.status.success());
        assert!(
            String::from_utf8_lossy(&write.stderr)
                .to_ascii_lowercase()
                .contains("read-only")
        );
        fs::rename(app, t.path().join("app-offline")).unwrap();
        fs::rename(lib, t.path().join("lib-offline")).unwrap();
        success(&root, &["restart", "demo", "web", "--project"]);
        assert!(read().ends_with("app-v1 theme-v1"));
        status("down");
        let current = status("status");
        assert_eq!(current["environment"]["desired"], "stopped");
        assert!(current["environment"]["tracked_source_bytes"].is_null());
        let env = root.join(".ravel-project/dev/demo");
        assert!(fs::read_dir(env).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("verified-source-")
        }));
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
