use ravel::{format::Identity, pipeline::Pipeline, repository::Repository, selector::Revision};
use std::{fs, process::Command};
const HEADER: &str = "schema = 1\nname = 'verify'\n";
const A: &str = "[[tasks]]\nname='source'\nargv=['echo','source']\n";
const B: &str = "[[tasks]]\nname='verify'\nargv=['echo','verify']\nneeds=['source']\n";
#[test]
fn pipeline_identity_is_typed_and_dag_validation_fails_closed() {
    let a = Pipeline::parse(&format!("{HEADER}{A}{B}")).unwrap();
    let b = Pipeline::parse(&format!("{HEADER}# comment\n{B}{A}")).unwrap();
    assert_eq!(a.identity().unwrap(), b.identity().unwrap());
    assert_eq!(a.order().unwrap(), ["source", "verify"]);
    assert!(Pipeline::parse(&format!("{HEADER}{A}needs=['verify']\n{B}")).is_err());
    assert!(Pipeline::parse(&format!("{HEADER}{B}")).is_err());
    assert!(Pipeline::parse(&format!("{HEADER}{A}directory='../outside'\n")).is_err());
    assert!(Pipeline::parse(&format!("{HEADER}{A}trusted=true\n")).is_err());
    assert_ne!(
        Pipeline::parse(&format!("{HEADER}{A}{B}timeout_seconds=1\n"))
            .unwrap()
            .identity()
            .unwrap(),
        a.identity().unwrap()
    );
}
#[test]
fn validation_does_not_consume_live_uncommitted_pipeline_or_execute_it() {
    let t = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(t.path()).unwrap();
    let file = t.path().join("pipeline.toml");
    fs::write(&file, format!("{HEADER}{A}{B}")).unwrap();
    repo.stage_files(vec!["pipeline.toml".parse().unwrap()])
        .unwrap();
    let id = repo
        .commit_staged(
            &"main".parse().unwrap(),
            Identity {
                name: b"A".to_vec(),
                email: b"a@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            b"pipeline".to_vec(),
        )
        .unwrap();
    fs::write(file, "not the pinned pipeline").unwrap();
    let plan = repo
        .pipeline_plan(&Revision::Current, &"pipeline.toml".parse().unwrap())
        .unwrap();
    assert_eq!(plan.history, id);
    let result = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(t.path())
        .args(["--json", "pipeline", "validate", "pipeline.toml"])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(value["order"], serde_json::json!(["source", "verify"]));
    assert_eq!(value["executed"], false);
}

#[cfg(unix)]
#[test]
fn trusted_host_cache_reuses_only_verified_outputs_under_exact_local_contract() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("repo");
    fs::create_dir(&source).unwrap();
    let repo = Repository::initialize(&source).unwrap();
    let executable = root.path().join("build");
    let write_executable = |program| {
        fs::write(&executable, program).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    };
    write_executable("#!/bin/sh\ncat data > package; printf executed\n");
    let pipeline = format!(
        "{HEADER}[[tasks]]\nname='build'\nargv=[{:?}]\ninputs=['data']\noutputs=['package']\ndeterministic_host_cache=true\n",
        executable.to_str().unwrap()
    );
    assert!(Pipeline::parse(&pipeline.replace("inputs=['data']\n", "")).is_err());
    fs::write(source.join("pipeline.toml"), pipeline).unwrap();
    fs::write(source.join("data"), b"pinned content").unwrap();
    repo.stage_files(vec![
        "pipeline.toml".parse().unwrap(),
        "data".parse().unwrap(),
    ])
    .unwrap();
    let author = Identity {
        name: b"A".to_vec(),
        email: b"a@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let main = "main".parse().unwrap();
    repo.commit_staged(&main, author.clone(), b"version one".to_vec())
        .unwrap();
    let run = |scope: &str, trusted: bool| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ravel"));
        cmd.arg("--at").arg(&source).args([
            "--json",
            "pipeline",
            "run",
            "pipeline.toml",
            "--host-cache-scope",
            scope,
        ]);
        if trusted {
            cmd.arg("--trusted-host");
        }
        cmd.output().unwrap()
    };
    assert!(!run("toolset-v1", false).status.success());
    assert!(!source.join(".ravel/runtime").exists());
    let json = |result: std::process::Output| {
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        serde_json::from_slice::<serde_json::Value>(&result.stdout).unwrap()["run"].clone()
    };
    let cold = json(run("toolset-v1", true));
    assert_eq!(cold["full_coverage"], true);
    let store = ravel::run_store::RunStore::open(&source.join(".ravel"), false).unwrap();
    let cold_id = cold["id"].as_str().unwrap().parse().unwrap();
    let artifacts = store.run_artifacts(cold_id).unwrap();
    assert_eq!(store.log(cold_id, "build", false).unwrap(), b"executed");
    fs::write(source.join("data"), b"dirty").unwrap();
    let hit = json(run("toolset-v1", true));
    assert_eq!(hit["cache_of"], cold["id"]);
    assert_eq!(hit["full_coverage"], false);
    let hit_id = hit["id"].as_str().unwrap().parse().unwrap();
    assert!(!store.root().join(hit["id"].as_str().unwrap()).exists());
    assert_eq!(store.run_artifacts(hit_id).unwrap(), artifacts);

    let new_scope = json(run("toolset-v2", true));
    assert_eq!(new_scope["full_coverage"], true);
    assert!(new_scope.get("cache_of").is_none());
    write_executable("#!/bin/sh\ncat data > package; printf changed >> package\n");
    let new_exe = json(run("toolset-v2", true));
    assert_eq!(new_exe["full_coverage"], true);
    let exe_id = new_exe["id"].as_str().unwrap().parse().unwrap();
    assert_ne!(store.run_artifacts(exe_id).unwrap(), artifacts);

    fs::write(
        source.join("unlisted"),
        b"ambient source is deliberately part of the key",
    )
    .unwrap();
    repo.stage_files(vec!["unlisted".parse().unwrap()]).unwrap();
    repo.commit_staged(&main, author, b"another exact tree".to_vec())
        .unwrap();
    let new_tree = json(run("toolset-v2", true));
    assert_eq!(new_tree["full_coverage"], true);
    assert_eq!(fs::read(source.join("data")).unwrap(), b"dirty");
}

#[cfg(unix)]
#[test]
fn trusted_host_records_pinned_attempts_and_blocks_failed_dependencies() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repo = Repository::initialize(root).unwrap();
    let data = format!(
        "{HEADER}[[tasks]]\nname='input'\nargv=['cat','data']\n\n[[tasks]]\nname='fails'\nargv=['false']\nneeds=['input']\n\n[[tasks]]\nname='blocked'\nargv=['echo','must never run']\nneeds=['fails']\n"
    );
    fs::write(root.join("pipeline.toml"), data).unwrap();
    fs::write(root.join("data"), b"pinned bytes").unwrap();
    repo.stage_files(vec![
        "pipeline.toml".parse().unwrap(),
        "data".parse().unwrap(),
    ])
    .unwrap();
    let id = repo
        .commit_staged(
            &"main".parse().unwrap(),
            Identity {
                name: b"A".to_vec(),
                email: b"a@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            b"run".to_vec(),
        )
        .unwrap();
    fs::write(root.join("data"), b"dirty later bytes").unwrap();
    let cli = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(root)
            .arg("--json")
            .args(args)
            .output()
            .unwrap()
    };
    assert!(!cli(&["pipeline", "run", "pipeline.toml"]).status.success());
    assert!(!root.join(".ravel/runtime").exists());
    let executed = cli(&["pipeline", "run", "pipeline.toml", "--trusted-host"]);
    assert!(!executed.status.success());
    let receipt: serde_json::Value = serde_json::from_slice(&executed.stdout).unwrap();
    let run = receipt["run"]["id"].as_str().unwrap();
    assert_eq!(receipt["run"]["history"], id.to_string());
    assert_eq!(receipt["run"]["state"], "failed");
    assert_eq!(receipt["run"]["attempts"][0]["state"], "succeeded");
    assert_eq!(receipt["run"]["attempts"][1]["exit_code"], 1);
    assert_eq!(receipt["run"]["attempts"][2]["state"], "blocked");
    assert_eq!(
        fs::read(root.join(".ravel/runtime").join(run).join("0.stdout")).unwrap(),
        b"pinned bytes"
    );
    assert_eq!(fs::read(root.join("data")).unwrap(), b"dirty later bytes");
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&cli(&["pipeline", "status", run]).stdout)
            .unwrap(),
        receipt
    );
    let legacy = rusqlite::Connection::open(root.join(".ravel/runtime/state.sqlite")).unwrap();
    legacy
        .execute_batch("ALTER TABLE runs DROP COLUMN retry_of; PRAGMA user_version=3;")
        .unwrap();
    drop(legacy);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&cli(&["pipeline", "status", run]).stdout)
            .unwrap(),
        receipt
    );

    let retry = |rev: &str| {
        cli(&[
            "pipeline",
            "run",
            "pipeline.toml",
            "--trusted-host",
            "--from",
            rev,
            "--retry-of",
            run,
        ])
    };
    repo.stage_files(vec!["data".parse().unwrap()]).unwrap();
    let other = repo
        .commit_staged(
            &"main".parse().unwrap(),
            Identity {
                name: b"A".to_vec(),
                email: b"a@example.test".to_vec(),
                seconds: 2,
                offset_minutes: 0,
            },
            b"another revision".to_vec(),
        )
        .unwrap();
    let wrong = retry(&other.to_string());
    assert!(!wrong.status.success());
    assert!(String::from_utf8_lossy(&wrong.stderr).contains("exact pinned inputs"));
    let listed = cli(&["pipeline", "list"]);
    let as_json =
        |r: &std::process::Output| serde_json::from_slice::<serde_json::Value>(&r.stdout).unwrap();
    assert_eq!(as_json(&listed)["runs"].as_array().unwrap().len(), 1);

    let repeated = retry(&id.to_string());
    assert!(!repeated.status.success());
    let latest = as_json(&repeated);
    let new = latest["run"]["id"].as_str().unwrap();
    assert_ne!(new, run);
    assert_eq!(latest["run"]["retry_of"], run);
    assert_eq!(latest["run"]["history"], id.to_string());
    assert_eq!(latest["run"]["state"], "failed");
    assert_eq!(latest["run"]["full_coverage"], true);
    assert_eq!(as_json(&cli(&["pipeline", "status", new])), latest);
    assert_eq!(as_json(&cli(&["pipeline", "status", run])), receipt);
    assert_eq!(
        fs::read(root.join(".ravel/runtime").join(new).join("0.stdout")).unwrap(),
        b"pinned bytes"
    );
}

#[cfg(unix)]
#[test]
fn trusted_host_deadline_creates_a_terminal_receipt() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repo = Repository::initialize(root).unwrap();
    fs::write(
        root.join("pipeline.toml"),
        format!("{HEADER}[[tasks]]\nname='deadline'\nargv=['sleep','10']\ntimeout_seconds=1\n"),
    )
    .unwrap();
    repo.stage_files(vec!["pipeline.toml".parse().unwrap()])
        .unwrap();
    let id = repo
        .commit_staged(
            &"main".parse().unwrap(),
            Identity {
                name: b"A".to_vec(),
                email: b"a@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            b"deadline".to_vec(),
        )
        .unwrap();
    let plan = repo
        .pipeline_plan(&Revision::Commit(id), &"pipeline.toml".parse().unwrap())
        .unwrap();
    let store = ravel::run_store::RunStore::open(&root.join(".ravel"), true).unwrap();
    let result = store
        .run_trusted_host(&plan, |into| {
            repo.materialize(&Revision::Commit(id), into).map(|_| ())
        })
        .unwrap();
    assert_eq!(result.state, "failed");
    assert_eq!(
        result.attempts[0].reason.as_deref(),
        Some("task deadline exceeded")
    );
    assert_eq!(
        store.recover_interrupted(result.id).unwrap().state,
        "failed"
    );
}

#[cfg(unix)]
#[test]
fn running_attempts_can_be_cancelled_by_an_independent_cli() {
    use std::{
        thread,
        time::{Duration, Instant},
    };
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repo = Repository::initialize(root).unwrap();
    fs::write(
        root.join("pipeline.toml"),
        format!("{HEADER}[[tasks]]\nname='slow'\nargv=['sleep','12']\n"),
    )
    .unwrap();
    repo.stage_files(vec!["pipeline.toml".parse().unwrap()])
        .unwrap();
    let id = repo
        .commit_staged(
            &"main".parse().unwrap(),
            Identity {
                name: b"A".to_vec(),
                email: b"a@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            b"cancel".to_vec(),
        )
        .unwrap();
    let plan = repo
        .pipeline_plan(&Revision::Commit(id), &"pipeline.toml".parse().unwrap())
        .unwrap();
    let store = ravel::run_store::RunStore::open(&root.join(".ravel"), true).unwrap();
    thread::scope(|scope| {
        let job = scope.spawn(|| {
            store
                .run_trusted_host(&plan, |into| {
                    repo.materialize(&Revision::Commit(id), into).map(|_| ())
                })
                .unwrap()
        });
        let started = Instant::now();
        let active = loop {
            if let Some(run) = store.recent(1).unwrap().into_iter().next() {
                if run.attempts[0].state == "running" {
                    break run.id;
                }
            }
            assert!(started.elapsed() < Duration::from_secs(5));
            thread::sleep(Duration::from_millis(15));
        };
        let out = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(root)
            .args(["--json", "pipeline", "cancel", &active.to_string()])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let result = job.join().unwrap();
        assert_eq!(result.state, "cancelled");
        assert_eq!(result.attempts[0].state, "cancelled");
        assert!(!store.request_cancel(active).unwrap());
    });
}

#[cfg(unix)]
#[path = "common/pinned_preview.rs"]
mod pinned_preview;

#[cfg(unix)]
#[test]
fn identical_artifacts_reuse_content_but_keep_each_run_provenance() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let repo = Repository::initialize(root).unwrap();
    fs::write(root.join("page"), b"<h1>verified</h1>").unwrap();
    fs::write(root.join("pipeline.toml"),format!("{HEADER}[[tasks]]\nname='page'\nargv=['cp','page','index.html']\noutputs=['index.html']\n")).unwrap();
    repo.stage_files(vec![
        "pipeline.toml".parse().unwrap(),
        "page".parse().unwrap(),
    ])
    .unwrap();
    let who = Identity {
        name: b"A".to_vec(),
        email: b"a@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let id = repo
        .commit_staged(&"main".parse().unwrap(), who, b"artifact source".to_vec())
        .unwrap();
    let plan = repo
        .pipeline_plan(&Revision::Commit(id), &"pipeline.toml".parse().unwrap())
        .unwrap();
    let store = ravel::run_store::RunStore::open(&root.join(".ravel"), true).unwrap();
    let execute = || {
        store
            .run_trusted_host(&plan, |into| {
                repo.materialize(&Revision::Commit(id), into).map(|_| ())
            })
            .unwrap()
    };
    let first = execute();
    let second = execute();
    assert_eq!(first.state, "succeeded");
    assert_eq!(second.state, "succeeded");
    assert_ne!(first.id, second.id);
    let first_artifact = store.run_artifacts(first.id).unwrap().remove(0);
    let second_artifact = store.run_artifacts(second.id).unwrap().remove(0);
    assert_eq!(first_artifact, second_artifact);
    assert_eq!(first_artifact.1.entries[0].path, "index.html");
    let out = root.join("export");
    let parsed = first_artifact.1.id.parse().unwrap();
    let readonly = ravel::run_store::RunStore::open_read_only(&root.join(".ravel")).unwrap();
    assert!(
        readonly
            .preview_output_pin(first.id, "other-task", parsed)
            .is_err()
    );
    let unrelated = "01".repeat(32).parse().unwrap();
    assert!(
        readonly
            .preview_output_pin(first.id, "page", unrelated)
            .is_err()
    );
    let (preview, body) = pinned_preview::fetch(
        root,
        false,
        &second.id.to_string(),
        "page",
        &second_artifact.1.id,
        b"<h1>verified</h1>".len() as u64,
        "/",
    );
    assert_eq!(body, "<h1>verified</h1>");
    assert_eq!(preview["output"]["history"], id.to_string());
    assert_eq!(preview["output"]["run"], second.id.to_string());
    assert_eq!(preview["output"]["attempt"], 1);
    assert_eq!(readonly.recent(10).unwrap().len(), 2);
    {
        use ravel::preview::StaticSite;
        use std::io::{Read, Write};
        let server = StaticSite::load(&store, parsed).unwrap();
        let listener = StaticSite::listen(([127, 0, 0, 1], 0).into()).unwrap();
        let address = listener.local_addr().unwrap();
        let worker = std::thread::spawn(move || server.serve(listener, Some(4)).unwrap());
        let request = |line: &str, include_host: bool| {
            let mut stream = std::net::TcpStream::connect(address).unwrap();
            let host = if include_host {
                "Host: localhost\r\n"
            } else {
                ""
            };
            stream
                .write_all(format!("{line}\r\n{host}\r\n").as_bytes())
                .unwrap();
            let mut response = String::new();
            stream.read_to_string(&mut response).unwrap();
            response
        };
        let get = request("GET / HTTP/1.1", true);
        assert!(get.starts_with("HTTP/1.1 200"));
        assert!(get.ends_with("<h1>verified</h1>"));
        let head = request("HEAD /index.html HTTP/1.1", true);
        assert!(head.starts_with("HTTP/1.1 200"));
        assert!(head.ends_with("\r\n\r\n"));
        assert!(request("GET /absent HTTP/1.1", true).starts_with("HTTP/1.1 404"));
        let refused = request("GET / HTTP/1.1", false);
        assert!(refused.starts_with("HTTP/1.1 400"));
        assert!(!refused.contains("<h1>verified</h1>"));
        worker.join().unwrap();
    }

    store.materialize_artifact(parsed, &out).unwrap();
    assert_eq!(
        fs::read(out.join("index.html")).unwrap(),
        b"<h1>verified</h1>"
    );
    fs::write(out.join("index.html"), b"preserve").unwrap();
    assert!(store.materialize_artifact(parsed, &out).is_err());
    assert_eq!(fs::read(out.join("index.html")).unwrap(), b"preserve");
    assert!(!root.join("index.html").exists());
}

#[test]
fn pipeline_oci_requires_explicit_digests_for_every_task() {
    let baseline = Pipeline::parse(&format!("{HEADER}{A}{B}")).unwrap();
    let first = format!("busybox@sha256:{}", "a".repeat(64));
    let second = format!("busybox@sha256:{}", "b".repeat(64));
    let candidate = format!("{HEADER}{A}image='{first}'\n{B}image='{second}'\n");
    let parsed = Pipeline::parse(&candidate).unwrap();
    assert!(parsed.uses_oci());
    assert_ne!(parsed.identity().unwrap(), baseline.identity().unwrap());
    assert_eq!(
        Pipeline::parse(&parsed.canonical().unwrap()).unwrap(),
        parsed
    );
    assert_ne!(
        parsed.identity().unwrap(),
        Pipeline::parse(&candidate.replace(&second, &first))
            .unwrap()
            .identity()
            .unwrap()
    );
    assert!(Pipeline::parse(&format!("{HEADER}{A}{B}image='{second}'\n")).is_err());
    for invalid in [
        "busybox:latest",
        "--privileged",
        "busybox@sha256:123",
        "busybox\nlatest",
    ] {
        assert!(Pipeline::parse(&format!("{HEADER}{A}image='{invalid}'\n")).is_err());
    }
}

#[test]
fn isolated_docker_graph_requires_one_provider_and_rejects_serial_cache_policy() {
    let image = format!("test/image@sha256:{}", "a".repeat(64));
    let first = format!(
        "schema=1\nname='oci-dag'\nisolated_jobs=2\n[[tasks]]\nname='a'\nargv=['true']\nimage='{image}'\noutputs=['a']\n"
    );
    let second = format!("[[tasks]]\nname='b'\nargv=['true']\nimage='{image}'\nneeds=['a']\n");
    let graph = Pipeline::parse(&format!("{first}{second}")).unwrap();
    assert!(graph.uses_oci());
    assert_eq!(graph.isolated_jobs, Some(2));
    assert_eq!(graph.order().unwrap(), ["a", "b"]);
    assert!(Pipeline::parse(&format!("{first}[[tasks]]\nname='b'\nargv=['true']\n")).is_err());
    assert!(Pipeline::parse(&format!("{first}deterministic_cache=true\n")).is_err());
    assert!(
        Pipeline::parse(&format!("{first}{second}").replace("isolated_jobs=2", "isolated_jobs=9"))
            .is_err()
    );
}

#[cfg(unix)]
#[test]
fn repository_bisect_uses_exact_first_parent_runs_without_touching_workspace() {
    let t = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(t.path()).unwrap();
    let author = Identity {
        name: b"Test".to_vec(),
        email: b"test@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let main = "main".parse().unwrap();
    let override_path = t.path().join("fixture-override");
    let pipeline = format!(
        "{HEADER}[[tasks]]\nname='check'\nargv=['/bin/sh','-c','test -f \"$TEST_OVERRIDE\" || grep -qx good data']\ninputs=['data']\n[tasks.environment]\nTEST_OVERRIDE={:?}\n",
        override_path.to_str().unwrap(),
    );
    fs::write(t.path().join("pipeline.toml"), &pipeline).unwrap();
    fs::write(
        t.path().join("alternate.toml"),
        format!("# identical plan, distinct configuration bytes\n{pipeline}"),
    )
    .unwrap();
    repo.stage_files(vec![
        "pipeline.toml".parse().unwrap(),
        "alternate.toml".parse().unwrap(),
    ])
    .unwrap();
    let commit = |name: &str, data: &str| {
        fs::write(t.path().join(name), data).unwrap();
        repo.stage_files(vec![name.parse().unwrap()]).unwrap();
        repo.commit_staged(&main, author.clone(), b"fixture".to_vec())
            .unwrap()
            .to_string()
    };
    let first = commit("data", "good\n");
    let second = commit("note", "unrelated");
    let third = commit("data", "regression\n");
    let fourth = commit("note", "edit after regression");
    let out_of_range = commit("note", "one more edit");
    let run = |rev: &str, focus: Option<&str>, succeeds| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ravel"));
        cmd.arg("--at").arg(t.path()).args([
            "--json",
            "pipeline",
            "run",
            "pipeline.toml",
            "--from",
            rev,
            "--trusted-host",
        ]);
        if let Some(base) = focus {
            cmd.args(["--focus-from", base]);
        }
        let output = cmd.output().unwrap();
        assert_eq!(output.status.success(), succeeds, "{output:?}");
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()["run"]["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let good = run(&first, None, true);
    let last_bad = run(&fourth, None, false);
    let outside = run(&out_of_range, None, false);
    let focused = run(&second, Some(&first), true);
    let bisect = |from: &str, ids: &[&str]| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ravel"));
        cmd.arg("--at").arg(t.path()).args([
            "--json", "pipeline", "bisect", "--good", from, "--bad", &fourth, "--task", "check",
        ]);
        for id in ids {
            cmd.args(["--run", id]);
        }
        cmd.output().unwrap()
    };
    let report = |ids: &[&str]| {
        let output = bisect(&first, ids);
        assert!(output.status.success(), "{output:?}");
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result["executed"], false);
        result["bisect"].clone()
    };
    fs::write(t.path().join("data"), b"uncommitted workspace bytes").unwrap();
    let pending = report(&[&good, &last_bad]);
    assert_eq!(pending["status"], "probe_needed");
    assert_eq!(pending["next"], second);
    assert_eq!(pending["commits"], 4);
    let probe = |provider: &str, path: &str, ids: &[&str]| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ravel"));
        cmd.arg("--at").arg(t.path()).args([
            "--json",
            "pipeline",
            "bisect",
            "--good",
            &first,
            "--bad",
            &fourth,
            "--task",
            "check",
            "--probe",
            provider,
            "--pipeline",
            path,
            "--probe-budget",
            "1",
        ]);
        for id in ids {
            cmd.args(["--run", id]);
        }
        cmd.output().unwrap()
    };
    let decode = |output: std::process::Output| {
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
    };
    assert!(
        !probe("docker", "pipeline.toml", &[&good, &last_bad])
            .status
            .success()
    );
    let missing = decode(probe("trusted-host", "missing.toml", &[&good, &last_bad]));
    assert_eq!(missing["executed"], false);
    assert_eq!(missing["probes"]["stop"], "pipeline_missing");
    let changed = decode(probe("trusted-host", "alternate.toml", &[&good, &last_bad]));
    assert_eq!(changed["executed"], false);
    assert_eq!(changed["probes"]["stop"], "pipeline_changed");
    let first_probe = decode(probe("trusted-host", "pipeline.toml", &[&good, &last_bad]));
    assert_eq!(first_probe["executed"], true);
    assert_eq!(first_probe["probes"]["stop"], "budget_reached");
    assert_eq!(first_probe["bisect"]["latest_good"], second);
    assert_eq!(first_probe["bisect"]["next"], third);
    let second_good = first_probe["probes"]["runs"][0].as_str().unwrap();
    let next_probe = decode(probe(
        "trusted-host",
        "pipeline.toml",
        &[&good, &last_bad, second_good],
    ));
    assert_eq!(next_probe["probes"]["stop"], "no_next_probe");
    assert_eq!(next_probe["bisect"]["earliest_bad"], third);
    let first_bad = next_probe["probes"]["runs"][0].as_str().unwrap();
    let done = decode(probe(
        "trusted-host",
        "pipeline.toml",
        &[&good, &last_bad, second_good, first_bad],
    ));
    assert_eq!(done["executed"], false);
    assert_eq!(done["probes"]["runs"], serde_json::json!([]));

    let after_focus = report(&[&good, &last_bad, &focused]);
    assert_eq!(after_focus["next"], third);
    assert_eq!(after_focus["observations"][1]["inconclusive"][0], focused);
    assert!(
        !bisect(&first, &[&good, &last_bad, &outside])
            .status
            .success()
    );
    assert!(!bisect(&first, &[&good, &good]).status.success());
    assert!(!bisect(&out_of_range, &[&good, &last_bad]).status.success());
    let boundary = report(&[&good, &last_bad, first_bad, second_good]);
    assert_eq!(boundary["status"], "adjacent_observed_boundary");
    assert_eq!(boundary["latest_good"], second);
    assert_eq!(boundary["earliest_bad"], third);
    assert_eq!(boundary["observations"][2]["commit"], third);
    fs::write(override_path, b"exception").unwrap();
    let third_passed_again = run(&third, None, true);
    let flaky = report(&[
        &good,
        &last_bad,
        first_bad,
        second_good,
        &third_passed_again,
    ]);
    assert_eq!(flaky["status"], "flaky");
    assert!(flaky["next"].is_null());
    assert_eq!(
        repo.read_branch(&main).unwrap().unwrap().to_string(),
        out_of_range
    );
    assert_eq!(
        fs::read(t.path().join("data")).unwrap(),
        b"uncommitted workspace bytes"
    );
}

#[test]
fn typed_pipeline_merge_combines_independent_tasks_and_checks_the_resulting_dag() {
    use ravel::{
        format::{Commit, MetadataObject, Mode, TreeEntry},
        object::ObjectId,
    };
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let repo = Repository::initialize(root).unwrap();
    let identity = Identity {
        name: b"Build".to_vec(),
        email: b"build@example.test".to_vec(),
        seconds: 3,
        offset_minutes: 0,
    };
    let make = |text: &str, parent: Option<ObjectId>| {
        let blob = repo
            .pool()
            .put_blob(text.as_bytes(), text.len() as u64)
            .unwrap();
        let tree = repo
            .pool()
            .put_metadata(&MetadataObject::Tree(vec![TreeEntry {
                mode: Mode::File,
                name: b"pipeline.toml".to_vec(),
                child: blob,
            }]))
            .unwrap();
        repo.pool()
            .put_metadata(&MetadataObject::Commit(Commit {
                git_witness: None,
                root: tree,
                parents: parent.into_iter().collect(),
                author: identity.clone(),
                committer: identity.clone(),
                message: b"fixture pipeline".to_vec(),
            }))
            .unwrap()
    };
    let build = "{name='build', argv=['cargo','build','--locked']}";
    let test = "{name='test', argv=['cargo','test','--locked'], needs=['build']}";
    let package =
        "{name='package', argv=['bash','scripts/package-local.sh'], needs=['build','test']}";
    let lint = "{name='lint', argv=['cargo','clippy']}";
    let input = |items: &[&str]| format!("schema=1\nname='qualify'\ntasks=[{}]\n", items.join(","));
    let original = input(&[build, test, package, lint]);
    let base = make(&original, None);
    let test_update =
        "{name='test', argv=['cargo','test','--locked','--all-features'],needs=['build']}";
    let pkg_update = "{name='package',argv=['bash','scripts/package-local.sh'],needs=['test','build'],timeout_seconds=900}";
    let left = input(&[test_update, lint, build, package]);
    let ours = make(&left, Some(base));
    let theirs = make(&input(&[pkg_update, build, lint, test]), Some(base));
    let competing = make(
        &input(&[
            build,
            "{name='test',argv=['cargo','test','--release'],needs=['build']}",
            package,
            lint,
        ]),
        Some(base),
    );
    let unknown = make(
        &original.replace("schema=1", "schema=1\nunknown=true"),
        Some(base),
    );
    let cycle_left = make(
        &input(&[
            "{name='build',argv=['cargo','build','--locked'],needs=['lint']}",
            test,
            package,
            lint,
        ]),
        Some(base),
    );
    let cycle_right = make(
        &input(&[
            build,
            test,
            package,
            "{name='lint',argv=['cargo','clippy'],needs=['build']}",
        ]),
        Some(base),
    );
    let del = make(&input(&[build, test, package]), Some(base));
    let edit = make(
        &input(&[
            build,
            test,
            package,
            "{name='lint',argv=['cargo','clippy','--all-targets']}",
        ]),
        Some(base),
    );
    let alias_left = make(
        &input(&[
            build,
            test,
            package,
            lint,
            "{name='Docs',argv=['cargo','doc']}",
        ]),
        Some(base),
    );
    let alias_right = make(
        &input(&[
            build,
            test,
            package,
            lint,
            "{name='docs',argv=['cargo','doc']}",
        ]),
        Some(base),
    );
    let main = "main".parse().unwrap();
    repo.compare_and_set_branch(&main, None, ours).unwrap();
    let file = root.join("pipeline.toml");
    let path = "pipeline.toml".parse().unwrap();
    fs::write(&file, b"dirty introduction; never used for the plan").unwrap();
    let history = repo.operations(100).unwrap().len();
    let plan = |x, y| {
        repo.plan_pipeline_merge(
            &Revision::Commit(base),
            &Revision::Commit(x),
            &Revision::Commit(y),
            &path,
        )
    };
    let combined = Pipeline::parse(&input(&[build, test_update, pkg_update, lint])).unwrap();
    assert_eq!(
        repo.plan_merge(&Revision::Commit(theirs))
            .unwrap()
            .conflicts
            .len(),
        1,
        "ordinary textual integration should still leave a conflict on the atomically formatted config"
    );
    let a = plan(ours, theirs).unwrap();
    let b = plan(theirs, ours).unwrap();
    assert_eq!(a.toml, b.toml);
    assert!(a.conflicts.is_empty());
    assert_eq!(a.pipeline, Some(combined.identity().unwrap().to_string()));
    let report = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--json")
        .arg("--at")
        .arg(root)
        .args([
            "pipeline",
            "merge-plan",
            "pipeline.toml",
            "--base",
            &base.to_string(),
            "--ours",
            &ours.to_string(),
            "--theirs",
            &theirs.to_string(),
        ])
        .output()
        .unwrap();
    assert!(report.status.success(), "{report:?}");
    let value: serde_json::Value = serde_json::from_slice(&report.stdout).unwrap();
    assert_eq!(value["executed"], false);
    assert_eq!(value["merge"]["pipeline"], a.pipeline.as_deref().unwrap());
    assert_eq!(value["merge"]["toml"], combined.canonical().unwrap());
    assert!(plan(ours, unknown).is_err());

    for (x, y, subject, reason) in [
        (ours, competing, "task.test", "overlapping_task"),
        (del, edit, "task.lint", "delete_modify"),
        (cycle_left, cycle_right, "pipeline", "invalid_combination"),
        (alias_left, alias_right, "pipeline", "invalid_combination"),
    ] {
        let refused = plan(x, y).unwrap();
        assert_eq!(refused.conflicts.len(), 1);
        assert_eq!(refused.conflicts[0].subject, subject);
        assert_eq!(refused.conflicts[0].reason, reason);
        assert!(refused.toml.is_none());
        assert!(refused.pipeline.is_none());
    }
    assert_eq!(
        plan(cycle_left, cycle_right).unwrap().conflicts[0]
            .detail
            .as_deref(),
        Some("pipeline dependency cycle")
    );
    assert_eq!(repo.read_branch(&main).unwrap(), Some(ours));
    assert_eq!(repo.operations(100).unwrap().len(), history);
    assert_eq!(
        fs::read(&file).unwrap(),
        b"dirty introduction; never used for the plan"
    );

    #[cfg(any(unix, windows))]
    {
        let merge = |args: &[&str]| {
            Command::new(env!("CARGO_BIN_EXE_ravel"))
                .arg("--json")
                .arg("--at")
                .arg(root)
                .arg("merge")
                .args(args)
                .output()
                .unwrap()
        };
        assert!(!merge(&[&competing.to_string()]).status.success());
        assert!(
            !merge(&["--resolve-pipeline", "pipeline.toml"])
                .status
                .success()
        );
        assert!(
            repo.pending_merge().unwrap().unwrap().conflicts[0]
                .custom
                .is_none()
        );
        assert!(merge(&["--abort"]).status.success());
        assert!(!merge(&[&theirs.to_string()]).status.success());
        let result = merge(&["--resolve-pipeline", "pipeline.toml"]);
        assert!(result.status.success(), "{result:?}");
        assert!(
            repo.pending_merge().unwrap().unwrap().conflicts[0]
                .custom
                .is_some()
        );
        let finish = [
            "--continue",
            "--message",
            "Finalize deliberate pipeline merge",
            "--author-name",
            "Builder",
            "--author-email",
            "build@example.test",
        ];
        assert!(!merge(&finish).status.success());
        assert_eq!(
            fs::read(&file).unwrap(),
            b"dirty introduction; never used for the plan"
        );
        fs::write(&file, left).unwrap();
        let finished = merge(&finish);
        assert!(finished.status.success(), "{finished:?}");
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            combined.canonical().unwrap()
        );
        assert!(repo.pending_merge().unwrap().is_none());
        let commit = repo.inspect_revision(&Revision::Current).unwrap().commit;
        assert_eq!(commit.parents, vec![ours, theirs]);
        assert!(
            !root.join(".ravel/runtime").exists(),
            "planning must not start a runner"
        );
    }
}

#[cfg(target_os = "linux")]
fn capture_with_explicit_budget(wide: bool) {
    use std::{
        io::{Read, Seek, SeekFrom},
        path::Path,
    };
    let t = tempfile::tempdir().unwrap();
    let source = t.path().join("repo");
    fs::create_dir(&source).unwrap();
    let repo = Repository::initialize(&source).unwrap();
    let files: Vec<_> = (0..8).map(|i| format!("part{i}.bin")).collect();
    let bytes = if wide { 65u64 << 20 } else { 16 };
    let command = format!(
        "printf 'ravel' > part0.bin; truncate -s {bytes} part0.bin;          printf 'last' | dd of=part0.bin bs=1 seek={} conv=notrunc status=none; {}",
        bytes - 4,
        files[1..]
            .iter()
            .map(|name| format!("ln part0.bin {name}"))
            .collect::<Vec<_>>()
            .join("; ")
    );
    // The source fixture can exceed the old logical ceiling without requiring
    // eight independent inputs or reading a whole 65 MiB file into memory.
    let input = format!(
        "{HEADER}[[tasks]]\nname='build'\nargv={}\noutputs={}\n",
        serde_json::json!(["/bin/sh", "-ec", &command]),
        serde_json::json!(&files),
    );
    fs::write(source.join("pipeline.toml"), input).unwrap();
    let path = "pipeline.toml".parse().unwrap();
    repo.stage_files(vec![path]).unwrap();
    repo.commit_staged(
        &"main".parse().unwrap(),
        Identity {
            name: b"A".to_vec(),
            email: b"a@example.test".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        },
        b"artifact source".to_vec(),
    )
    .unwrap();
    let invoke = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(&source)
            .args(["--json", "pipeline"])
            .args(args)
            .output()
            .unwrap()
    };
    let logical = bytes * files.len() as u64;
    let smaller = (logical - 1).to_string();
    let enough = logical.to_string();
    let run_args = ["run", "pipeline.toml", "--trusted-host"];
    let denied = if wide {
        invoke(&run_args)
    } else {
        invoke(&[run_args.as_slice(), &["--output-budget", &smaller]].concat())
    };
    assert!(!denied.status.success());
    let failed: serde_json::Value = serde_json::from_slice(&denied.stdout).unwrap();
    assert_eq!(failed["run"]["state"], "failed");
    assert!(
        failed["run"]["attempts"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("byte budget")
    );
    assert!(!source.join(".ravel/runtime/artifact-pool").exists());
    let success = invoke(&[run_args.as_slice(), &["--output-budget", &enough]].concat());
    assert!(
        success.status.success(),
        "{}",
        String::from_utf8_lossy(&success.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&success.stdout).unwrap();
    let run = report["run"]["id"].as_str().unwrap().parse().unwrap();
    let store = ravel::run_store::RunStore::open(&source.join(".ravel"), false).unwrap();
    let usage = store.run_artifacts_with_usage(run).unwrap();
    assert_eq!(usage.usage.logical_output_bytes, logical);
    assert_eq!(usage.usage.unique_payload_bytes, bytes);
    assert_eq!(usage.usage.distinct_payloads, 1);
    let artifact = &usage.outputs[0].1;
    let dst = t.path().join("out");
    let mut args = vec![
        "export-artifact",
        &artifact.id,
        "--into",
        dst.to_str().unwrap(),
    ];
    if !wide {
        args.extend(["--artifact-budget", &smaller]);
    }
    let denied = invoke(&args);
    assert!(!denied.status.success() && !dst.exists());
    assert!(String::from_utf8_lossy(&denied.stderr).contains("byte budget"));
    args.truncate(4);
    args.extend(["--artifact-budget", &enough]);
    let exported = invoke(&args);
    assert!(
        exported.status.success(),
        "{}",
        String::from_utf8_lossy(&exported.stderr)
    );
    let measure = |path: &Path| {
        let mut file = fs::File::open(path).unwrap();
        assert_eq!(file.metadata().unwrap().len(), bytes);
        let mut front = [0u8; 5];
        file.read_exact(&mut front).unwrap();
        assert_eq!(&front, b"ravel");
        file.seek(SeekFrom::End(-4)).unwrap();
        let mut back = [0u8; 4];
        file.read_exact(&mut back).unwrap();
        assert_eq!(&back, b"last");
    };
    for path in files {
        measure(&dst.join(path));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn output_budget_is_required_before_any_blob_write() {
    capture_with_explicit_budget(false);
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "writes and verifies more than 512 MiB of exact build output"]
fn artifact_capture_and_export_can_exceed_the_default_512_mib() {
    capture_with_explicit_budget(true);
}

#[test]
fn pipeline_lists_and_reads_independent_ledgers_without_repository_context() {
    use ravel::{
        object::blob_id,
        pipeline::{Pipeline, PipelinePlan},
        run_store::RunStore,
    };
    let temp = tempfile::tempdir().unwrap();
    let ledger = temp.path().join("isolated-ledger");
    std::fs::create_dir(&ledger).unwrap();
    let store = RunStore::open(&ledger, true).unwrap();
    let definition =
        Pipeline::parse("schema=1\nname='records'\n[[tasks]]\nname='test'\nargv=['test']\n")
            .unwrap();
    let plan = PipelinePlan {
        pipeline: definition.identity().unwrap(),
        order: definition.order().unwrap(),
        definition,
        history: blob_id(b"pagination history"),
        content: blob_id(b"pagination content"),
        config: blob_id(b"pagination configuration"),
    };
    let oldest = store.record(&plan).unwrap();
    let previous = store.record(&plan).unwrap();
    let newest = store.record(&plan).unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(temp.path())
            .args(["--json", "pipeline"])
            .args(args)
            .arg("--ledger")
            .arg(&ledger)
            .output()
            .unwrap()
    };
    let parsed = |r: std::process::Output| {
        assert!(r.status.success(), "{r:?}");
        serde_json::from_slice::<serde_json::Value>(&r.stdout).unwrap()
    };
    let first = parsed(run(&["list", "--page", "--limit", "2"]));
    assert_eq!(first["runs"][0]["id"], newest.to_string());
    assert_eq!(first["runs"][1]["id"], previous.to_string());
    let cursor = first["next_before"].as_str().unwrap();
    assert_eq!(cursor, previous.to_string());
    let second = parsed(run(&["list", "--before", cursor]));
    assert_eq!(second["runs"].as_array().unwrap().len(), 1);
    assert_eq!(second["runs"][0]["id"], oldest.to_string());
    assert!(second["next_before"].is_null());
    let shown = parsed(run(&["status", &oldest.to_string()]));
    assert_eq!(shown["run"]["id"], oldest.to_string());
    let legacy = parsed(run(&["list"]));
    assert!(legacy.get("next_before").is_none());
    assert!(
        !run(&["list", "--before", &uuid::Uuid::nil().to_string()])
            .status
            .success()
    );
}
