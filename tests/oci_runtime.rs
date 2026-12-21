#![cfg(target_os = "linux")]
use ravel::{format::Identity, repository::Repository};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Child, Command, Output},
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

fn fixture(name: &str, argv: &str, extra: &str) -> tempfile::TempDir {
    let image = std::env::var("RAVEL_OCI_TEST_IMAGE").expect("preload the pinned OCI test image");
    let t = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(t.path()).unwrap();
    fs::write(t.path().join("input"), b"frozen\n").unwrap();
    fs::write(t.path().join("pipeline.toml"), format!(
        "schema=1\nname='container'\n[[tasks]]\nname='{name}'\nimage='{image}'\nargv={argv}\n{extra}"
    )).unwrap();
    repo.stage_files(vec![
        "pipeline.toml".parse().unwrap(),
        "input".parse().unwrap(),
    ])
    .unwrap();
    repo.commit_staged(
        &"main".parse().unwrap(),
        Identity {
            name: b"A".to_vec(),
            email: b"a@example.test".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        },
        b"OCI fixture".to_vec(),
    )
    .unwrap();
    fs::write(t.path().join("input"), b"working edit\n").unwrap();
    t
}
fn cli(root: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_ravel"));
    c.arg("--at").arg(root).arg("--json").arg("pipeline");
    c
}
fn json(o: &Output) -> Value {
    serde_json::from_slice(&o.stdout).unwrap_or_else(|e| {
        panic!(
            "{e}: status {}; stdout: {}; stderr: {}",
            o.status,
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        )
    })
}
fn docker(args: &[&str]) -> Output {
    Command::new("docker").args(args).output().unwrap()
}
fn name(receipt: &Value) -> String {
    format!(
        "ravel-{}-0",
        receipt["id"]
            .as_str()
            .unwrap()
            .parse::<Uuid>()
            .unwrap()
            .simple()
    )
}
fn assert_removed(name: &str) {
    let out = docker(&[
        "container",
        "ls",
        "-a",
        "--filter",
        &format!("name=^/{name}$"),
        "-q",
    ]);
    assert!(out.status.success());
    assert!(out.stdout.is_empty(), "leftover container {name}");
}

#[test]
#[ignore = "requires local Docker and a preloaded trusted digest"]
fn pinned_container_run_exports_verified_bytes_and_never_falls_back() {
    let t = fixture(
        "build",
        "['/bin/sh','-c','cat input; cp input output; test ! -w /usr']",
        "outputs=['output']\n",
    );
    let host = cli(t.path())
        .args(["run", "pipeline.toml", "--trusted-host"])
        .output()
        .unwrap();
    assert!(!host.status.success());
    assert!(!t.path().join(".ravel/runtime").exists());

    let out = cli(t.path())
        .args(["run", "pipeline.toml", "--docker"])
        .output()
        .unwrap();
    let receipt = json(&out);
    assert!(out.status.success(), "{receipt}");
    let run = &receipt["run"];
    assert_eq!(run["state"], "succeeded");
    let id = run["id"].as_str().unwrap();
    let logs = cli(t.path()).args(["logs", id, "build"]).output().unwrap();
    assert_eq!(json(&logs)["text"], "frozen\n");
    let arts = cli(t.path()).args(["artifacts", id]).output().unwrap();
    let artifacts = json(&arts);
    assert!(arts.status.success(), "{artifacts}");
    let artifact = artifacts["artifacts"][0]["artifact"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("missing artifact identity: {artifacts}"));
    let restored: PathBuf = t.path().join("export");
    let result = cli(t.path())
        .args(["export-artifact", artifact, "--into"])
        .arg(&restored)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(fs::read(restored.join("output")).unwrap(), b"frozen\n");
    assert_eq!(fs::read(t.path().join("input")).unwrap(), b"working edit\n");
    assert!(!t.path().join("output").exists());
    assert_removed(&name(run));
    let focused = cli(t.path())
        .args(["run", "pipeline.toml", "--docker", "--focus-from", "@"])
        .output()
        .unwrap();
    let focused_run = json(&focused);
    assert!(focused.status.success(), "{focused_run}");
    assert_eq!(focused_run["run"]["full_coverage"], false);
    assert_eq!(focused_run["run"]["attempts"][0]["state"], "succeeded");
    assert_removed(&name(&focused_run["run"]));
}

#[test]
#[ignore = "requires local Docker and a preloaded trusted digest"]
fn projected_docker_cache_excludes_omitted_files_and_misses_on_selected_edits() {
    let t = fixture(
        "projected",
        "['/bin/sh','-ec','test ! -e unused; test ! -e pipeline.toml; cp input output']",
        "inputs=['input']\noutputs=['output']\ndeterministic_cache=true\n",
    );
    let repo = Repository::open(t.path()).unwrap();
    let commit = |file: &str, content: &[u8]| {
        fs::write(t.path().join(file), content).unwrap();
        repo.stage_files(vec![file.parse().unwrap()]).unwrap();
        repo.commit_staged(
            &"main".parse().unwrap(),
            Identity {
                name: b"A".to_vec(),
                email: b"a@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            content.to_vec(),
        )
        .unwrap()
    };
    commit("unused", b"first omitted revision");
    let execute = || {
        let result = cli(t.path())
            .args(["run", "pipeline.toml", "--docker", "--reuse-scoped"])
            .output()
            .unwrap();
        let response = json(&result);
        assert!(result.status.success(), "{response}");
        response["run"].clone()
    };
    let cold = execute();
    assert_eq!(cold["state"], "succeeded");
    assert_eq!(cold["full_coverage"], false);
    assert!(cold["projected_inputs"].is_string());
    assert!(cold["impact"].is_null());
    assert!(cold.get("cache_of").is_none());
    let stock = cli(t.path())
        .args(["run", "pipeline.toml", "--docker", "--reuse"])
        .output()
        .unwrap();
    assert!(!stock.status.success());
    assert_eq!(
        json(&stock)["run"]["state"],
        "failed",
        "stock run did not see the entire source"
    );

    let omitted = commit("unused", b"second omitted revision");
    let hot = execute();
    assert_eq!(hot["cache_of"], cold["id"]);
    assert_eq!(hot["projected_inputs"], cold["projected_inputs"]);
    assert_eq!(hot["history"], omitted.to_string());
    assert_ne!(hot["history"], cold["history"]);
    assert_eq!(hot["full_coverage"], false);
    assert!(
        !t.path()
            .join(".ravel/runtime")
            .join(hot["id"].as_str().unwrap())
            .exists()
    );
    let store = ravel::run_store::RunStore::open(&t.path().join(".ravel"), false).unwrap();
    let outputs = |run: &Value| {
        store
            .run_artifacts(run["id"].as_str().unwrap().parse().unwrap())
            .unwrap()
    };
    assert_eq!(outputs(&hot), outputs(&cold));

    commit("input", b"changed selected bytes");
    let miss = execute();
    assert_eq!(miss["state"], "succeeded");
    assert_eq!(miss["full_coverage"], false);
    assert!(miss.get("cache_of").is_none());
    assert_ne!(miss["projected_inputs"], cold["projected_inputs"]);
    assert_ne!(outputs(&miss), outputs(&cold));
    assert_removed(&name(&miss));
}

#[test]
#[ignore = "requires local Docker and a preloaded trusted digest"]
fn project_scoped_docker_cache_uses_a_published_mount_without_opening_omitted_components() {
    use ravel::{
        project::{ComponentSpec, Project},
        selector::Revision,
    };
    use std::collections::BTreeMap;
    let app_fixture = fixture(
        "project-scope",
        "['/bin/sh','-ec','test ! -e deps; test ! -e apps/site/pipeline.toml; cp apps/site/input output']",
        "inputs=['apps/site/input']\noutputs=['output']\ndeterministic_cache=true\n",
    );
    let workspace = tempfile::tempdir().unwrap();
    let lib_path = workspace.path().join("library");
    let project_path = workspace.path().join("project");
    for p in [&lib_path, &project_path] {
        fs::create_dir(p).unwrap();
    }
    let app = Repository::open(app_fixture.path()).unwrap();
    let lib = Repository::initialize(&lib_path).unwrap();
    let project = Project::initialize(&project_path, "projection").unwrap();
    let main = "main".parse().unwrap();
    let capture = |repo: &Repository, text: &[u8]| {
        fs::write(repo.info().root.join("input"), text).unwrap();
        repo.stage_files(vec!["input".parse().unwrap()]).unwrap();
        repo.commit_staged(
            &main,
            Identity {
                name: b"A".to_vec(),
                email: b"a@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            text.to_vec(),
        )
        .unwrap();
    };
    capture(&lib, b"omitted one");
    for (name, mount, repo) in [("app", "apps/site", &app), ("lib", "deps/lib", &lib)] {
        project
            .add_component(
                repo,
                ComponentSpec {
                    name: name.into(),
                    mount: mount.into(),
                    role: "source".into(),
                    requires: vec![],
                },
            )
            .unwrap();
    }
    let advance = |expected, pins| {
        let intent = project.prepare_snapshot(&main, expected, &pins).unwrap();
        project.resume_snapshot(intent.operation).unwrap().id
    };
    let original = advance(None, BTreeMap::new());
    capture(&lib, b"omitted two");
    let omitted = advance(
        Some(original),
        BTreeMap::from([("lib".into(), Revision::Current)]),
    );
    capture(&app, b"new selected payload");
    let selected = advance(
        Some(omitted),
        BTreeMap::from([("app".into(), Revision::Current)]),
    );
    fs::rename(lib_path, workspace.path().join("unavailable-lib")).unwrap();
    let run = |snapshot: ravel::object::ObjectId| {
        let result = cli(&project_path)
            .args([
                "run",
                "pipeline.toml",
                "--snapshot",
                &snapshot.to_string(),
                "--component",
                "app",
                "--docker",
                "--reuse-scoped",
            ])
            .output()
            .unwrap();
        let body = json(&result);
        assert!(result.status.success(), "{body}");
        assert_eq!(body["run"]["full_coverage"], false);
        body["run"].clone()
    };
    let cold = run(original);
    let cold_id = cold["id"].as_str().unwrap().parse::<Uuid>().unwrap();
    let release = ravel::project_release::ReleaseSpec::parse(
        "schema=1\nmigration='none'\n[[services]]\nname='site'\ntask='project-scope'\n",
    )
    .unwrap();
    assert!(
        project
            .release_plan(
                &ravel::snapshots::SnapshotSelector::Id(original),
                cold_id,
                &release
            )
            .unwrap_err()
            .to_string()
            .contains("successful full Run")
    );
    #[cfg(feature = "signing")]
    {
        let runtime =
            ravel::run_store::RunStore::open(&project_path.join(".ravel-project"), false).unwrap();
        let (statement, evidence) = runtime
            .output_statement(project.info().id, cold_id, "project-scope")
            .unwrap();
        assert_eq!(
            evidence.projected_inputs.as_deref(),
            cold["projected_inputs"].as_str()
        );
        assert!(!evidence.full_coverage);
        let key = ed25519_dalek::SigningKey::from_bytes(&[37; 32]);
        let envelope = ravel::signing::sign(&key, statement.clone()).unwrap();
        envelope.verify(&statement, &key.verifying_key()).unwrap();
    }
    let reused = run(omitted);
    assert_eq!(reused["cache_of"], cold["id"]);
    assert_ne!(reused["content"], cold["content"]);
    assert_eq!(reused["projected_inputs"], cold["projected_inputs"]);
    let miss = run(selected);
    assert!(miss.get("cache_of").is_none());
    assert_ne!(miss["projected_inputs"], reused["projected_inputs"]);
    assert_removed(&name(&miss));
}

#[test]
#[ignore = "requires local Docker and a preloaded trusted digest"]
fn container_nonzero_and_deadline_record_failure_and_remove_container() {
    for (command, extra, reason, exit) in [
        (
            "['/bin/sh','-c','exit 7']",
            "",
            "verified Docker task exited nonzero",
            Some(7),
        ),
        (
            "['/bin/sleep','30']",
            "timeout_seconds=2\n",
            "task deadline exceeded",
            None,
        ),
    ] {
        let t = fixture("check", command, extra);
        let out = cli(t.path())
            .args(["run", "pipeline.toml", "--docker"])
            .output()
            .unwrap();
        assert!(!out.status.success());
        let v = json(&out);
        assert_eq!(v["run"]["state"], "failed", "{v}");
        assert_eq!(v["run"]["attempts"][0]["reason"], reason, "{v}");
        if let Some(code) = exit {
            assert_eq!(v["run"]["attempts"][0]["exit_code"], code, "{v}");
        }
        assert_removed(&name(&v["run"]));
    }
}

#[test]
#[ignore = "requires local Docker and a preloaded trusted digest"]
fn active_container_settings_and_crash_recovery_are_verified() {
    let t = fixture("slow", "['/bin/sleep','30']", "timeout_seconds=60\n");
    let mut child = cli(t.path())
        .args(["run", "pipeline.toml", "--docker"])
        .spawn()
        .unwrap();
    let (run, cname, inspect) = active_container(t.path(), &mut child);
    child.kill().unwrap();
    child.wait().unwrap();
    let recovered = cli(t.path()).args(["recover", &run]).output().unwrap();
    assert!(
        recovered.status.success(),
        "{}",
        String::from_utf8_lossy(&recovered.stderr)
    );
    assert_eq!(json(&recovered)["run"]["state"], "interrupted");
    assert_removed(&cname);
    assert_eq!(inspect["HostConfig"]["NetworkMode"], "none");
    assert_eq!(inspect["HostConfig"]["ReadonlyRootfs"], true);
    assert_eq!(inspect["HostConfig"]["Memory"], 536_870_912);
    assert_eq!(inspect["HostConfig"]["PidsLimit"], 128);
    assert_eq!(inspect["HostConfig"]["Privileged"], false);
    assert_ne!(inspect["Config"]["User"], "0:0");
    assert_eq!(inspect["Mounts"].as_array().unwrap().len(), 1);
    assert_eq!(inspect["Mounts"][0]["Destination"], "/workspace");
}

fn active_container(root: &Path, child: &mut Child) -> (String, String, Value) {
    let started = Instant::now();
    loop {
        let o = cli(root).arg("list").output().unwrap();
        if o.status.success() {
            if let Some(r) = json(&o)["runs"].as_array().and_then(|a| a.first()) {
                let cname = name(r);
                let info = docker(&["container", "inspect", &cname]);
                if info.status.success() {
                    let obj = json(&info)[0].clone();
                    if obj["State"]["Running"] == true {
                        return (r["id"].as_str().unwrap().to_owned(), cname, obj);
                    }
                }
            }
        }
        if started.elapsed() > Duration::from_secs(12) {
            child.kill().ok();
            child.wait().ok();
            panic!("container never started");
        }
        thread::sleep(Duration::from_millis(50));
    }
}

#[test]
#[ignore = "requires local Docker and a preloaded trusted digest"]
fn cancellation_stops_and_removes_the_actual_container() {
    let t = fixture("slow", "['/bin/sleep','30']", "timeout_seconds=60\n");
    let mut child = cli(t.path())
        .args(["run", "pipeline.toml", "--docker"])
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let (run, cname, _) = active_container(t.path(), &mut child);
    let sent = cli(t.path()).args(["cancel", &run]).output().unwrap();
    assert!(
        sent.status.success(),
        "{}",
        String::from_utf8_lossy(&sent.stderr)
    );
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(!status.success());
            break;
        }
        if start.elapsed() > Duration::from_secs(8) {
            child.kill().ok();
            child.wait().ok();
            panic!("cancellation did not stop the runner");
        }
        thread::sleep(Duration::from_millis(50));
    }
    let status = cli(t.path()).args(["status", &run]).output().unwrap();
    let receipt = json(&status);
    assert_eq!(receipt["run"]["state"], "cancelled", "{receipt}");
    assert_eq!(
        receipt["run"]["attempts"][0]["reason"],
        "cancelled by request"
    );
    assert_removed(&cname);
}

#[test]
#[ignore = "requires local Docker and a preloaded trusted digest"]
fn deterministic_cache_reuses_verified_bytes_but_not_full_execution_evidence() {
    use ravel::{format::MetadataObject, repository::Repository, selector::Revision};
    let t = fixture(
        "build",
        "['/bin/sh','-c','cat input; cp input output']",
        "outputs=['output']\ndeterministic_cache=true\n",
    );
    let run = |revision: &str| {
        let out = cli(t.path())
            .args([
                "run",
                "pipeline.toml",
                "--docker",
                "--reuse",
                "--from",
                revision,
            ])
            .output()
            .unwrap();
        let value = json(&out);
        assert!(out.status.success(), "{value}");
        value
    };
    let initial = run("@");
    assert_eq!(initial["run"]["full_coverage"], true);
    let origin = initial["run"]["id"].as_str().unwrap();
    let repo = Repository::open(t.path()).unwrap();
    let current = repo.inspect_revision(&Revision::Current).unwrap();
    let mut equivalent = current.commit;
    equivalent.parents = vec![current.id];
    equivalent.message = b"separate history exact source".to_vec();
    let different_history = repo
        .pool()
        .put_metadata(&MetadataObject::Commit(equivalent))
        .unwrap();
    let replay = run(&different_history.to_string());
    assert_eq!(replay["run"]["history"], different_history.to_string());
    assert_eq!(replay["run"]["content"], initial["run"]["content"]);
    assert_eq!(replay["run"]["cache_of"], origin);
    assert_eq!(replay["run"]["full_coverage"], false);
    let store = ravel::run_store::RunStore::open(&t.path().join(".ravel"), false).unwrap();
    let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    store
        .create_deployment("cache-proof", listener.local_addr().unwrap().port())
        .unwrap();
    let rejected = store
        .promote(
            "cache-proof",
            None,
            replay["run"]["id"].as_str().unwrap().parse().unwrap(),
            "build",
        )
        .unwrap_err();
    assert!(rejected.to_string().contains("successful full Run"));

    assert_eq!(
        replay["run"]["attempts"][0]["reason"],
        "verified Docker cache replay"
    );
    let read = |value: &Value| {
        json(
            &cli(t.path())
                .args(["artifacts", value["run"]["id"].as_str().unwrap()])
                .output()
                .unwrap(),
        )
    };
    assert_eq!(
        read(&initial)["artifacts"][0]["artifact"]["id"],
        read(&replay)["artifacts"][0]["artifact"]["id"]
    );

    #[cfg(feature = "signing")]
    {
        let original_run = origin.parse().unwrap();
        let replay_run = replay["run"]["id"].as_str().unwrap().parse().unwrap();
        let scope = uuid::Uuid::new_v4();
        let (original_statement, original) = store
            .output_statement(scope, original_run, "build")
            .unwrap();
        let (replay_statement, copied) =
            store.output_statement(scope, replay_run, "build").unwrap();
        assert_eq!(original.artifact, copied.artifact);
        assert_eq!(original.cache_of, None);
        assert_eq!(copied.cache_of, Some(original_run));
        assert!(!copied.full_coverage);
        assert_ne!(original_statement, replay_statement);
        let original_json = serde_json::to_value(&original).unwrap();
        assert!(!original_json.as_object().unwrap().contains_key("cache_of"));
        assert_eq!(serde_json::to_value(&copied).unwrap()["cache_of"], origin);
    }

    repo.stage_files(vec!["input".parse().unwrap()]).unwrap();
    let changed = repo
        .commit_staged(
            &"main".parse().unwrap(),
            Identity {
                name: b"A".to_vec(),
                email: b"a@example.test".to_vec(),
                seconds: 2,
                offset_minutes: 0,
            },
            b"new input".to_vec(),
        )
        .unwrap();
    let miss = run(&changed.to_string());
    assert_eq!(miss["run"]["full_coverage"], true);
    assert!(miss["run"]["cache_of"].is_null());
    assert_ne!(
        read(&miss)["artifacts"][0]["artifact"]["id"],
        read(&initial)["artifacts"][0]["artifact"]["id"]
    );
}

#[test]
#[ignore = "requires local Docker and a preloaded trusted digest"]
fn oci_output_tree_replays_exact_bytes_without_full_coverage() {
    let data = fixture(
        "site",
        r#"['/bin/sh','-ec','mkdir -p dist/assets; n=0; while test "$n" -lt 320; do printf "asset-%s" "$n" >"dist/assets/item-$n"; n=$((n+1)); done']"#,
        "outputs=['dist/']\ndeterministic_cache=true\n",
    );
    let run = || {
        let output = cli(data.path())
            .args(["run", "pipeline.toml", "--docker", "--reuse"])
            .output()
            .unwrap();
        let receipt = json(&output);
        assert!(output.status.success(), "{receipt}");
        receipt["run"].clone()
    };
    let first = run();
    let replay = run();
    assert!(first["full_coverage"].as_bool().unwrap());
    assert!(!replay["full_coverage"].as_bool().unwrap());
    assert_eq!(replay["cache_of"], first["id"]);
    let store = ravel::run_store::RunStore::open_read_only(&data.path().join(".ravel")).unwrap();
    let read = |run: &Value| {
        store
            .run_artifacts(run["id"].as_str().unwrap().parse().unwrap())
            .unwrap()
            .remove(0)
            .1
    };
    let artifact = read(&first);
    assert_eq!(artifact, read(&replay));
    assert_eq!(artifact.entries.len(), 320);
    let target = data.path().join("verified-wide-site");
    store
        .materialize_artifact(artifact.id.parse().unwrap(), &target)
        .unwrap();
    for n in 0..320 {
        assert_eq!(
            fs::read(target.join(format!("dist/assets/item-{n}"))).unwrap(),
            format!("asset-{n}").as_bytes()
        );
    }
    assert_removed(&name(&first));
}

#[test]
fn deterministic_cache_declaration_refuses_host_and_multi_task_pipelines() {
    use ravel::pipeline::Pipeline;
    let declaration = "schema=1\nname='cache'\n[[tasks]]\nname='build'\nargv=['true']\noutputs=['file']\ndeterministic_cache=true\n";
    assert!(Pipeline::parse(declaration).is_err());
    let image = format!("image='busybox@sha256:{}'\n", "a".repeat(64));
    assert!(Pipeline::parse(&format!("{declaration}{image}")).is_ok());
    assert!(
        Pipeline::parse(&format!(
            "{declaration}{image}[[tasks]]\nname='other'\nargv=['true']\n{image}"
        ))
        .is_err()
    );
}

#[test]
#[ignore = "requires local Docker and a preloaded trusted digest"]
fn project_docker_watch_runs_the_pinned_tip_never_falls_back_and_deduplicates() {
    use ravel::project::{ComponentSpec, Project};
    let source = fixture(
        "page",
        "['/bin/sh','-c','cat app/input > index.html']",
        "outputs=['index.html']\n",
    );
    let dir = tempfile::tempdir().unwrap();
    let project = Project::initialize(dir.path(), "oci-watch").unwrap();
    let repo = Repository::open(source.path()).unwrap();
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
    let intent = project
        .prepare_snapshot(&main, None, &std::collections::BTreeMap::new())
        .unwrap();
    let snapshot = project.resume_snapshot(intent.operation).unwrap();
    let plan = project
        .pipeline_plan(
            &"main".parse().unwrap(),
            "app",
            &"pipeline.toml".parse().unwrap(),
        )
        .unwrap();
    let pipeline = plan.pipeline.to_string();
    let run = |provider| {
        let out = cli(dir.path())
            .args([
                "watch",
                "pipeline.toml",
                "--component",
                "app",
                "--pipeline",
                &pipeline,
                provider,
                "--once",
            ])
            .output()
            .unwrap();
        assert_eq!(out.status.success(), provider == "--docker", "{out:?}");
        json(&out)["watch"].clone()
    };
    let wrong = run("--trusted-host");
    assert_eq!(wrong["event"], "blocked");
    let first = run("--docker");
    assert_eq!(first["receipt"]["history"], snapshot.id.to_string());
    assert_eq!(first["receipt"]["state"], "succeeded");
    assert_eq!(first["receipt"]["full_coverage"], true);
    assert_eq!(first["existing_receipt"], false);
    let second = run("--docker");
    assert_eq!(second["existing_receipt"], true);
    assert_eq!(second["receipt"], first["receipt"]);
    let out = cli(dir.path())
        .args(["list", "--project"])
        .output()
        .unwrap();
    assert_eq!(json(&out)["runs"].as_array().unwrap().len(), 1);
    assert_removed(&name(&first["receipt"]));
}

#[test]
#[ignore = "requires local Docker and a preloaded trusted digest"]
fn project_bisect_uses_confirmed_docker_failure_but_excludes_reserved_and_legacy_status() {
    use ravel::{
        project::{ComponentSpec, Project},
        project_bisect::{BisectProbeSpec, BisectProvider},
        selector::Revision,
    };
    let source = fixture(
        "check",
        "['/bin/sh','-c','case $(cat app/input) in frozen) exit 0;; reserved) exit 125;; *) exit 7;; esac']",
        "",
    );
    let dest = tempfile::tempdir().unwrap();
    let project = Project::initialize(dest.path(), "docker-bisect").unwrap();
    let repo = Repository::open(source.path()).unwrap();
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
    let publish = |input: Option<&[u8]>| {
        if let Some(bytes) = input {
            fs::write(source.path().join("input"), bytes).unwrap();
            repo.stage_files(vec!["input".parse().unwrap()]).unwrap();
            repo.commit_staged(
                &main,
                Identity {
                    name: b"Fixture".to_vec(),
                    email: b"fixture@example.test".to_vec(),
                    seconds: 1,
                    offset_minutes: 0,
                },
                bytes.to_vec(),
            )
            .unwrap();
        }
        let pin = std::collections::BTreeMap::from([("app".to_owned(), Revision::Current)]);
        let token = project
            .prepare_snapshot(&main, project.snapshot_ref(&main).unwrap(), &pin)
            .unwrap();
        project
            .resume_snapshot(token.operation)
            .unwrap()
            .id
            .to_string()
    };
    let good = publish(None);
    let reserved = publish(Some(b"reserved"));
    let bad = publish(Some(b"fail"));
    let execute = |snapshot: &str| {
        let out = cli(dest.path())
            .args([
                "run",
                "pipeline.toml",
                "--snapshot",
                snapshot,
                "--component",
                "app",
                "--docker",
            ])
            .output()
            .unwrap();
        let receipt = json(&out)["run"].clone();
        assert_eq!(out.status.success(), snapshot == good, "{out:?}");
        assert_removed(&name(&receipt));
        receipt
    };
    let pass = execute(&good);
    let failed = execute(&bad);
    let id = |value: &Value| value["id"].as_str().unwrap().parse::<Uuid>().unwrap();
    let probed = project
        .bisect_probe(
            &good.parse().unwrap(),
            &bad.parse().unwrap(),
            "check",
            &[id(&pass), id(&failed)],
            BisectProbeSpec {
                component: "app",
                path: &"pipeline.toml".parse().unwrap(),
                provider: BisectProvider::Docker,
                budget: 2,
            },
        )
        .unwrap();
    assert_eq!(probed.stop, "only_inconclusive_candidates");
    assert_eq!(probed.runs.len(), 1);
    let middle = cli(dest.path())
        .args(["status", &probed.runs[0].to_string(), "--project"])
        .output()
        .unwrap();
    assert!(middle.status.success(), "{middle:?}");
    let inconclusive = json(&middle)["run"].clone();
    assert_eq!(inconclusive["history"], reserved);
    assert_removed(&name(&inconclusive));
    assert_eq!(
        failed["attempts"][0]["reason"],
        "verified Docker task exited nonzero"
    );
    assert_eq!(failed["attempts"][0]["exit_code"], 7);
    assert_eq!(
        inconclusive["attempts"][0]["reason"],
        "Docker attach failed without a verified task exit"
    );
    let ids = [id(&pass), id(&inconclusive), id(&failed)];
    let report = project
        .bisect_evidence(&good.parse().unwrap(), &bad.parse().unwrap(), "check", &ids)
        .unwrap();
    assert_eq!(report.provider, "docker");
    assert_eq!(report.status, "probe_needed");
    assert_eq!(report.next, Some(reserved));
    assert_eq!(report.observations[1].inconclusive, vec![ids[1]]);
    assert_eq!(report.observations[2].failed, vec![ids[2]]);
    let db = rusqlite::Connection::open(dest.path().join(".ravel-project/runtime/state.sqlite"))
        .unwrap();
    db.execute(
        "UPDATE attempts SET reason='command failed' WHERE run=?1",
        [ids[2].to_string()],
    )
    .unwrap();
    let historical = project
        .bisect_evidence(&good.parse().unwrap(), &bad.parse().unwrap(), "check", &ids)
        .unwrap();
    assert_eq!(historical.status, "missing_boundary_evidence");
    assert_eq!(historical.observations[2].inconclusive, vec![ids[2]]);
}

fn isolated_docker_fixture(sleep: u32) -> tempfile::TempDir {
    let t = fixture("seed", "['/bin/true']", "");
    let image = std::env::var("RAVEL_OCI_TEST_IMAGE").expect("preload the pinned OCI test image");
    let root = t.path();
    let config = format!(
        r#"
schema=1
name='isolated-containers'
isolated_jobs=2
[[tasks]]
name='alpha'
image='{image}'
argv=['/bin/sh','-c','set -e; printf left > private; sleep {sleep}; test "$(cat private)" = left; cat input > a']
outputs=['a']
[[tasks]]
name='beta'
image='{image}'
argv=['/bin/sh','-c','set -e; printf right > private; sleep {sleep}; test "$(cat private)" = right; cat input > b']
outputs=['b']
[[tasks]]
name='join'
image='{image}'
argv=['/bin/sh','-c','set -e; test ! -e private; cat a b > output']
outputs=['output']
needs=['alpha','beta']
"#
    );
    fs::write(root.join("pipeline.toml"), config).unwrap();
    let repo = Repository::open(root).unwrap();
    repo.stage_files(vec!["pipeline.toml".parse().unwrap()])
        .unwrap();
    repo.commit_staged(
        &"main".parse().unwrap(),
        Identity {
            name: b"A".to_vec(),
            email: b"a@example.test".to_vec(),
            seconds: 2,
            offset_minutes: 0,
        },
        b"explicit isolated OCI DAG".to_vec(),
    )
    .unwrap();
    t
}

fn simultaneous_oci(root: &Path, child: &mut Child) -> (String, [String; 2]) {
    let (id, first, first_info) = active_container(root, child);
    let second = first.strip_suffix("-0").unwrap().to_owned() + "-1";
    let started = Instant::now();
    loop {
        let sampled = docker(&["container", "inspect", &first, &second]);
        if sampled.status.success() {
            let sample = json(&sampled);
            if sample[0]["State"]["Running"] == true && sample[1]["State"]["Running"] == true {
                assert_eq!(sample[1]["HostConfig"]["NetworkMode"], "none");
                assert_eq!(sample[1]["HostConfig"]["ReadonlyRootfs"], true);
                assert_ne!(
                    first_info["Mounts"][0]["Source"],
                    sample[1]["Mounts"][0]["Source"]
                );
                return (id, [first, second]);
            }
        }
        if started.elapsed() > Duration::from_secs(8) {
            child.kill().ok();
            child.wait().ok();
            let _ = cli(root).args(["recover", &id]).output();
            panic!("two isolated Docker workers never overlapped");
        }
        thread::sleep(Duration::from_millis(50));
    }
}

#[test]
#[ignore = "requires local Docker and a preloaded trusted digest"]
fn repository_bisect_never_labels_reserved_docker_status() {
    let t = fixture(
        "check",
        "['/bin/sh','-c','case $(cat input) in frozen) exit 0;; reserved) exit 125;; *) exit 7;; esac']",
        "",
    );
    let repo = Repository::open(t.path()).unwrap();
    let branch = "main".parse().unwrap();
    let good = repo.read_branch(&branch).unwrap().unwrap().to_string();
    let commit_input = |input: &[u8]| {
        fs::write(t.path().join("input"), input).unwrap();
        repo.stage_files(vec!["input".parse().unwrap()]).unwrap();
        repo.commit_staged(
            &branch,
            Identity {
                name: b"Test".to_vec(),
                email: b"test@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            b"repository probe fixture".to_vec(),
        )
        .unwrap()
        .to_string()
    };
    let reserved = commit_input(b"reserved");
    let bad = commit_input(b"failed");
    fs::write(t.path().join("input"), b"working file never read").unwrap();
    let run = |rev: &str, expected_success| {
        let out = cli(t.path())
            .args(["run", "pipeline.toml", "--from", rev, "--docker"])
            .output()
            .unwrap();
        assert_eq!(out.status.success(), expected_success, "{out:?}");
        let receipt = json(&out)["run"].clone();
        assert_removed(&name(&receipt));
        receipt["id"].as_str().unwrap().to_owned()
    };
    let passed = run(&good, true);
    let failed = run(&bad, false);
    let out = cli(t.path())
        .args([
            "bisect",
            "--good",
            &good,
            "--bad",
            &bad,
            "--task",
            "check",
            "--run",
            &passed,
            "--run",
            &failed,
            "--probe",
            "docker",
            "--pipeline",
            "pipeline.toml",
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let result = json(&out);
    assert_eq!(result["probes"]["stop"], "only_inconclusive_candidates");
    assert_eq!(result["probes"]["runs"].as_array().unwrap().len(), 1);
    let middle = &result["bisect"]["observations"][1];
    assert_eq!(middle["commit"], reserved);
    assert_eq!(middle["inconclusive"][0], result["probes"]["runs"][0]);
    assert_eq!(middle["failed"], serde_json::json!([]));
    let id = result["probes"]["runs"][0].as_str().unwrap();
    let status = cli(t.path()).args(["status", id]).output().unwrap();
    assert!(status.status.success(), "{status:?}");
    assert_removed(&name(&json(&status)["run"]));
    assert_eq!(repo.read_branch(&branch).unwrap().unwrap().to_string(), bad);
    assert_eq!(
        fs::read(t.path().join("input")).unwrap(),
        b"working file never read"
    );
}

#[test]
#[ignore = "requires local Docker and a preloaded trusted digest"]
fn isolated_oci_workers_overlap_without_shared_mutable_paths_and_export_exact_join() {
    let t = isolated_docker_fixture(4);
    let refused = cli(t.path())
        .args(["run", "pipeline.toml", "--trusted-host"])
        .output()
        .unwrap();
    assert!(!refused.status.success());
    assert!(!t.path().join(".ravel/runtime").exists());
    let mut child = cli(t.path())
        .args(["run", "pipeline.toml", "--docker"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let (id, names) = simultaneous_oci(t.path(), &mut child);
    let finished = child.wait_with_output().unwrap();
    assert!(
        finished.status.success(),
        "{}",
        String::from_utf8_lossy(&finished.stderr)
    );
    let run = json(&finished)["run"].clone();
    assert_eq!(run["id"], id);
    assert_eq!(run["full_coverage"], true);
    let store = ravel::run_store::RunStore::open(&t.path().join(".ravel"), false).unwrap();
    let artifacts = store.run_artifacts(id.parse().unwrap()).unwrap();
    assert_eq!(artifacts.len(), 3);
    let output = t.path().join("artifact");
    let joined = artifacts
        .iter()
        .find(|(task, _)| task == "join")
        .unwrap()
        .1
        .id
        .parse()
        .unwrap();
    store.materialize_artifact(joined, &output).unwrap();
    assert_eq!(
        fs::read(output.join("output")).unwrap(),
        b"frozen\nfrozen\n"
    );
    assert_eq!(fs::read(t.path().join("input")).unwrap(), b"working edit\n");
    for name in names {
        assert_removed(&name);
    }
}

#[test]
#[ignore = "requires local Docker and a preloaded trusted digest"]
fn interrupted_isolated_oci_run_recovers_every_active_container() {
    let t = isolated_docker_fixture(30);
    let mut child = cli(t.path())
        .args(["run", "pipeline.toml", "--docker"])
        .spawn()
        .unwrap();
    let (id, names) = simultaneous_oci(t.path(), &mut child);
    child.kill().unwrap();
    child.wait().unwrap();
    let recovered = cli(t.path()).args(["recover", &id]).output().unwrap();
    assert!(
        recovered.status.success(),
        "{}",
        String::from_utf8_lossy(&recovered.stderr)
    );
    let receipt = json(&recovered)["run"].clone();
    assert_eq!(receipt["state"], "interrupted");
    assert!(
        receipt["attempts"]
            .as_array()
            .unwrap()
            .iter()
            .all(|a| a["state"] == "interrupted")
    );
    for name in names {
        assert_removed(&name);
    }
    assert!(!t.path().join("output").exists());
}

#[test]
#[ignore = "requires local Docker and a preloaded trusted digest"]
fn focused_oci_graph_remains_isolated_and_skips_unrelated_container() {
    let t = isolated_docker_fixture(4);
    let repo = Repository::open(t.path()).unwrap();
    let branch = "main".parse().unwrap();
    let image = std::env::var("RAVEL_OCI_TEST_IMAGE").unwrap();
    let file = t.path().join("pipeline.toml");
    let config = fs::read_to_string(&file)
        .unwrap()
        .replace("outputs=['a']", "inputs=['input']\noutputs=['a']")
        .replace("outputs=['b']", "inputs=['input']\noutputs=['b']")
        .replace(
            "outputs=['output']",
            "inputs=['join-config']\noutputs=['output']",
        );
    let negative = format!(
        "\n[[tasks]]\nname='unrelated'\nimage='{image}'\nargv=['/bin/false']\ninputs=['unrelated']\n"
    );
    fs::write(file, config + &negative).unwrap();
    let commit = |paths: &[&str]| {
        repo.stage_files(paths.iter().map(|p| p.parse().unwrap()).collect())
            .unwrap();
        repo.commit_staged(
            &branch,
            Identity {
                name: b"OCI fixture".to_vec(),
                email: b"oci@example.test".to_vec(),
                seconds: 22,
                offset_minutes: 0,
            },
            b"focused isolated OCI fixture".to_vec(),
        )
        .unwrap()
    };
    let before = commit(&["pipeline.toml"]);
    fs::write(t.path().join("input"), b"changed exact OCI source\n").unwrap();
    let after = commit(&["input"]);
    fs::write(t.path().join("input"), b"dirty later workspace\n").unwrap();
    let mut child = cli(t.path())
        .args([
            "run",
            "pipeline.toml",
            "--docker",
            "--from",
            &after.to_string(),
            "--focus-from",
            &before.to_string(),
        ])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let (id, names) = simultaneous_oci(t.path(), &mut child);
    let done = child.wait_with_output().unwrap();
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    let run = json(&done)["run"].clone();
    assert_eq!(run["id"], id);
    assert_eq!(run["full_coverage"], false);
    assert_eq!(
        run["attempts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["task"] == "unrelated")
            .unwrap()["state"],
        "skipped"
    );
    let store = ravel::run_store::RunStore::open(&t.path().join(".ravel"), false).unwrap();
    let joined = store
        .run_artifacts(id.parse().unwrap())
        .unwrap()
        .into_iter()
        .find(|(task, _)| task == "join")
        .unwrap()
        .1;
    let output = t.path().join("proof");
    store
        .materialize_artifact(joined.id.parse().unwrap(), &output)
        .unwrap();
    assert_eq!(
        fs::read(output.join("output")).unwrap(),
        b"changed exact OCI source\nchanged exact OCI source\n"
    );
    assert_eq!(
        fs::read(t.path().join("input")).unwrap(),
        b"dirty later workspace\n"
    );
    for name in names {
        assert_removed(&name);
    }
}
