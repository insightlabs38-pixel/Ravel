#![cfg(all(windows, feature = "windows-host"))]

use ravel::{format::Identity, repository::Repository};
use serde_json::Value;
use std::{fs, path::Path, process::Command};

#[path = "common/pinned_preview.rs"]
mod pinned_preview;

fn fixture(root: &Path) -> String {
    let file =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/windows-pipeline-task.rs");
    let exe = root.join("pinned native task.exe");
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let compiled = Command::new(rustc)
        .args([
            "--edition",
            "2024",
            "--crate-name",
            "ravel_windows_native_task",
        ])
        .arg(file)
        .arg("-o")
        .arg(&exe)
        .output()
        .unwrap();
    assert!(
        compiled.status.success(),
        "{}",
        String::from_utf8_lossy(&compiled.stderr)
    );
    toml::Value::String(exe.to_str().unwrap().to_owned()).to_string()
}

fn diagnostics(root: &Path) -> String {
    let Ok(store) = ravel::run_store::RunStore::open_read_only(&root.join(".ravel")) else {
        return "no runtime store".to_owned();
    };
    let Ok(runs) = store.recent(1) else {
        return "no readable Runs".to_owned();
    };
    let Some(run) = runs.first() else {
        return "no Run yet".to_owned();
    };
    let run_json = serde_json::to_string(run).unwrap();
    let logs = run
        .attempts
        .iter()
        .filter_map(|attempt| {
            let log = store.log_tail(run.id, &attempt.task, true, 6).ok()?;
            Some(format!(
                "{}: {}",
                attempt.task,
                String::from_utf8_lossy(&log)
            ))
        })
        .collect::<Vec<_>>();
    format!("{run_json}; task stderr {logs:?}")
}

fn write_plan(repo: &Repository, root: &Path, task: &str) {
    fs::write(root.join("pipeline.toml"), task).unwrap();
    repo.stage_files(vec!["pipeline.toml".parse().unwrap()])
        .unwrap();
    repo.commit_staged(
        &"main".parse().unwrap(),
        Identity {
            name: b"Fixture".to_vec(),
            email: b"fixture@example.test".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        },
        task.as_bytes().to_vec(),
    )
    .unwrap();
}

fn run(root: &Path, success: bool) -> Value {
    run_with_budget(root, success, None)
}

fn run_with_budget(root: &Path, success: bool, budget: Option<u64>) -> Value {
    let budget = budget.map(|n| ["--output-budget".to_owned(), n.to_string()]);
    let result = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(root)
        .args([
            "--json",
            "pipeline",
            "run",
            "pipeline.toml",
            "--trusted-host",
        ])
        .args(budget.iter().flatten())
        .output()
        .unwrap();
    assert_eq!(
        result.status.success(),
        success,
        "{}; provider diagnostics: {}",
        String::from_utf8_lossy(&result.stderr),
        diagnostics(root)
    );
    let receipt: Value = serde_json::from_slice(&result.stdout).unwrap();
    receipt["run"].clone()
}

#[test]
fn windows_native_nested_task_directory_and_relative_executable_use_the_same_checkout() {
    let root = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(root.path()).unwrap();
    fixture(root.path());
    let nested = root.path().join("work/tree/tools/bin");
    fs::create_dir_all(&nested).unwrap();
    fs::rename(
        root.path().join("pinned native task.exe"),
        nested.join("tool.exe"),
    )
    .unwrap();
    repo.stage_files(vec!["work/tree/tools/bin/tool.exe".parse().unwrap()])
        .unwrap();
    write_plan(
        &repo,
        root.path(),
        "schema=1\nname='nested'\n[[tasks]]\nname='write'\ndirectory='work/tree'\nargv=['./tools/bin/tool.exe','write']\noutputs=['result.txt']\n",
    );
    let receipt = run(root.path(), true);
    let id = receipt["id"].as_str().unwrap().parse().unwrap();
    let receiver = root.path().join("received");
    let store = ravel::run_store::RunStore::open_read_only(&root.path().join(".ravel")).unwrap();
    let artifacts = store.run_artifacts(id).unwrap();
    assert_eq!(artifacts.len(), 1);
    store
        .materialize_artifact(artifacts[0].1.id.parse().unwrap(), &receiver)
        .unwrap();
    assert_eq!(
        fs::read(receiver.join("result.txt")).unwrap(),
        b"candidate\r\n"
    );
    assert!(!root.path().join("work/tree/result.txt").exists());
}

#[test]
fn windows_serial_pipeline_captures_verified_outputs_and_leaves_source_untouched() {
    let root = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(root.path()).unwrap();
    let exe = fixture(root.path());
    write_plan(
        &repo,
        root.path(),
        &format!(
            "schema=1\nname='windows-host'\n[[tasks]]\nname='write'\nargv=[{exe},'write']\noutputs=['result.txt']\n[[tasks]]\nname='read'\nneeds=['write']\nargv=[{exe},'read']\n[[tasks]]\nname='logger'\nneeds=['read']\nargv=[{exe},'logger']\n"
        ),
    );
    // Use pinned bytes, never the working file that the user might edit.
    fs::write(root.path().join("pipeline.toml"), "not a valid pipeline").unwrap();
    let denied = run_with_budget(root.path(), false, Some(10));
    assert_eq!(denied["state"], "failed");
    assert!(!root.path().join(".ravel/runtime/artifact-pool").exists());
    let receipt = run_with_budget(root.path(), true, Some(11));
    assert_eq!(receipt["state"], "succeeded");
    assert_eq!(receipt["full_coverage"], true);
    assert!(!root.path().join("result.txt").exists());
    assert_eq!(
        fs::read_to_string(root.path().join("pipeline.toml")).unwrap(),
        "not a valid pipeline"
    );
    let store = ravel::run_store::RunStore::open_read_only(&root.path().join(".ravel")).unwrap();
    let id = receipt["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(store.log(id, "read", false).unwrap(), b"candidate\r\n");
    let large = store.log(id, "logger", false).unwrap();
    assert_eq!(large.len(), 1 << 20);
    assert!(large.iter().all(|&byte| byte == b'x'));
    assert_eq!(store.log(id, "logger", true).unwrap(), b"bounded stderr");
    let artifacts = store.run_artifacts(id).unwrap();
    assert_eq!(artifacts.len(), 1);
    assert_eq!(artifacts[0].0, "write");
    let into = root.path().join("output");
    let artifact = &artifacts[0].1;
    store
        .materialize_artifact(artifact.id.parse().unwrap(), &into)
        .unwrap();
    assert_eq!(fs::read(into.join("result.txt")).unwrap(), b"candidate\r\n");

    let pipeline = |args: &[&str], success: bool| {
        let result = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(root.path())
            .args(["--json", "pipeline"])
            .args(args)
            .output()
            .unwrap();
        assert_eq!(result.status.success(), success, "{result:?}");
        if success {
            serde_json::from_slice::<Value>(&result.stdout).unwrap()
        } else {
            Value::Null
        }
    };
    pipeline(
        &[
            "artifact-pin",
            "retained/windows",
            &artifact.id,
            "--artifact-budget",
            "10",
        ],
        false,
    );
    let pinned = pipeline(&["artifact-pin", "retained/windows", &artifact.id], true);
    assert_eq!(pinned["artifact_pin"]["created"], true);
    let page = pipeline(&["artifact-pins", "--limit", "1"], true);
    assert_eq!(page["artifact_pins"]["pins"][0]["artifact"], artifact.id);
    let before = pipeline(&["artifact-census", "--deep"], true);
    assert_eq!(
        before["artifact_census"]["roles"]["retention_pin"]["payload_bytes"],
        11
    );
    let backup_dir = root.path().join("portable-artifacts");
    let backup_path = backup_dir.to_str().unwrap();
    let backup = pipeline(
        &[
            "backup-artifact-pins",
            "--pin",
            "retained/windows",
            "--into",
            backup_path,
        ],
        true,
    );
    assert_eq!(backup["artifact_pin_backup"]["distinct_payloads"], 1);
    pipeline(
        &[
            "artifact-unpin",
            "retained/windows",
            "--expect-artifact",
            &"0".repeat(64),
        ],
        false,
    );
    pipeline(
        &[
            "artifact-unpin",
            "retained/windows",
            "--expect-artifact",
            &artifact.id,
        ],
        true,
    );
    let after = pipeline(&["artifact-census", "--deep"], true);
    assert_eq!(
        after["artifact_census"]["roles"]["retention_pin"]["links"],
        0
    );
    assert_eq!(
        after["artifact_census"]["roles"]["run"],
        before["artifact_census"]["roles"]["run"]
    );
    assert_eq!(
        after["artifact_census"]["known_loose"],
        before["artifact_census"]["known_loose"]
    );
    assert_eq!(
        store.verify_artifact(artifact.id.parse().unwrap()).unwrap(),
        *artifact
    );
    drop(store);
    let runtime = root.path().join(".ravel/runtime");
    fs::rename(&runtime, root.path().join("Runtime-offline")).unwrap();
    assert!(!runtime.exists());
    let verified = pipeline(&["verify-artifact-pin-backup", backup_path], true);
    assert_eq!(
        verified["artifact_pin_backup"],
        backup["artifact_pin_backup"]
    );
    let recovered = root.path().join("recovered-offline-output");
    pipeline(
        &[
            "recover-artifact-pin",
            backup_path,
            "--pin",
            "retained/windows",
            "--expect-artifact",
            &artifact.id,
            "--into",
            recovered.to_str().unwrap(),
        ],
        true,
    );
    assert_eq!(
        fs::read(recovered.join("result.txt")).unwrap(),
        b"candidate\r\n"
    );
}

#[test]
fn windows_jobs_capture_a_real_output_tree_without_a_descriptor_per_file() {
    let root = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(root.path()).unwrap();
    let executable = fixture(root.path());
    write_plan(
        &repo,
        root.path(),
        &format!(
            "schema=1\nname='output-tree'\n[[tasks]]\nname='write'\nargv=[{executable},'output-tree']\noutputs=['dist/','build-id']\n"
        ),
    );
    let refusal = run_with_budget(root.path(), false, Some(32));
    assert_eq!(refusal["state"], "failed");
    assert!(!root.path().join(".ravel/runtime/artifact-pool").exists());
    let receipt = run(root.path(), true);
    assert_eq!(receipt["state"], "succeeded");
    assert_eq!(receipt["full_coverage"], true);
    assert!(!root.path().join("dist").exists());
    let store = ravel::run_store::RunStore::open_read_only(&root.path().join(".ravel")).unwrap();
    let id = receipt["id"].as_str().unwrap().parse().unwrap();
    let artifacts = store.run_artifacts(id).unwrap();
    assert_eq!(artifacts[0].1.entries.len(), 385);
    let into = root.path().join("verified native artifact");
    store
        .materialize_artifact(artifacts[0].1.id.parse().unwrap(), &into)
        .unwrap();
    assert_eq!(fs::read(into.join("build-id")).unwrap(), b"native Windows");
    for n in 0..384 {
        assert_eq!(
            fs::read(into.join(format!("dist/assets/asset-{n}.txt"))).unwrap(),
            format!("asset-{n}").as_bytes()
        );
    }
}

#[test]
fn windows_standalone_spool_streams_a_large_verified_output() {
    use std::{
        io::{Read, Write},
        net::{TcpListener, TcpStream},
        thread,
        time::{Duration, Instant},
    };
    let root = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(root.path()).unwrap();
    let executable = fixture(root.path());
    write_plan(
        &repo,
        root.path(),
        &format!(
            "schema=1\nname='wide-static-site'\n[[tasks]]\nname='write'\nargv=[{executable},'wide-static-site']\noutputs=['index.html','wide.bin']\n"
        ),
    );
    let run = run(root.path(), true);
    assert_eq!(run["full_coverage"], true);
    let id = run["id"].as_str().unwrap();
    let temporary = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let address = temporary.local_addr().unwrap();
    drop(temporary);
    let call = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(root.path())
            .args(["--json", "deploy"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    call(&[
        "init",
        "site",
        "--port",
        &address.port().to_string(),
        "--spool-budget",
        &(36 << 20).to_string(),
    ]);
    let generation =
        call(&["promote", "site", "--run", id, "--task", "write"])["generation"]["id"].clone();
    struct OwnedServer(std::process::Child);
    impl Drop for OwnedServer {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let mut server = OwnedServer(
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(root.path())
            .args(["deploy", "serve", "site", "--requests", "1"])
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(15);
    while call(&["status", "site"])["deployment"]["serving"] != generation {
        assert!(server.0.try_wait().unwrap().is_none() && Instant::now() < deadline);
        thread::sleep(Duration::from_millis(30));
    }
    let mut connection = TcpStream::connect(address).unwrap();
    connection
        .set_read_timeout(Some(Duration::from_secs(8)))
        .unwrap();
    let tail = (34 << 20) - 1;
    connection
        .write_all(
            format!(
                "GET /wide.bin HTTP/1.1\r\nHost: localhost\r\nRange: bytes={}-{tail}\r\n\r\n",
                tail - 2047
            )
            .as_bytes(),
        )
        .unwrap();
    let mut reply = Vec::new();
    connection.read_to_end(&mut reply).unwrap();
    assert!(reply.starts_with(b"HTTP/1.1 206 "));
    let end_header = reply
        .windows(4)
        .position(|bytes| bytes == b"\r\n\r\n")
        .unwrap()
        + 4;
    assert_eq!(&reply[end_header..], &[0u8; 2048]);
    assert!(server.0.wait().unwrap().success());
}

#[test]
fn windows_historical_probe_uses_exact_checkout_and_ignores_worker_launch_failure() {
    let temp = tempfile::tempdir().unwrap();
    fixture(temp.path());
    let root = temp.path().join("repo");
    fs::create_dir(&root).unwrap();
    let repo = Repository::initialize(&root).unwrap();
    let main = "main".parse().unwrap();
    fs::copy(
        temp.path().join("pinned native task.exe"),
        root.join("probe.exe"),
    )
    .unwrap();
    fs::write(root.join("indicator.txt"), b"allow first").unwrap();
    repo.stage_files(vec![
        "probe.exe".parse().unwrap(),
        "indicator.txt".parse().unwrap(),
    ])
    .unwrap();
    write_plan(
        &repo,
        &root,
        "schema=1\nname='history'\n[[tasks]]\nname='gate'\nargv=['./probe.exe','historical-gate']\n",
    );
    let good = repo.read_branch(&main).unwrap().unwrap().to_string();
    let good_run = run(&root, true);
    let commit = |path: &str, bytes: &[u8]| {
        fs::write(root.join(path), bytes).unwrap();
        repo.stage_files(vec![path.parse().unwrap()]).unwrap();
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
        .unwrap()
        .to_string()
    };
    let middle = commit("indicator.txt", b"allow exact middle");
    let bad = commit("indicator.txt", b"deny exact endpoint");
    let bad_run = run(&root, false);
    assert_eq!(bad_run["attempts"][0]["exit_code"], 7);
    assert_eq!(
        bad_run["attempts"][0]["reason"],
        "verified Windows command failure"
    );
    let invalid = commit("probe.exe", b"ordinary file, not a Windows executable");
    let infra = run(&root, false);
    assert!(infra["attempts"][0]["exit_code"].is_null());
    assert_eq!(
        infra["attempts"][0]["reason"],
        "owned Windows worker could not start or observe the task"
    );
    fs::write(root.join("indicator.txt"), b"dirty file").unwrap();

    let invoke = |end: &str, failing_run: &Value, provider: Option<&str>| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ravel"));
        command.arg("--at").arg(&root).args([
            "--json",
            "pipeline",
            "bisect",
            "--good",
            &format!("commit:{good}"),
            "--bad",
            &format!("commit:{end}"),
            "--task",
            "gate",
            "--run",
            good_run["id"].as_str().unwrap(),
            "--run",
            failing_run["id"].as_str().unwrap(),
        ]);
        if let Some(provider) = provider {
            command.args([
                "--probe",
                provider,
                "--pipeline",
                "pipeline.toml",
                "--probe-budget",
                "1",
            ]);
        }
        command.output().unwrap()
    };
    let refused = invoke(&bad, &bad_run, Some("docker"));
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("only the native trusted-host"));
    let observed = invoke(&bad, &bad_run, Some("trusted-host"));
    assert!(
        observed.status.success(),
        "{}; {}",
        String::from_utf8_lossy(&observed.stderr),
        diagnostics(&root)
    );
    let observed: Value = serde_json::from_slice(&observed.stdout).unwrap();
    assert_eq!(observed["bisect"]["latest_good"], middle);
    assert_eq!(observed["bisect"]["earliest_bad"], bad);
    assert_eq!(observed["probes"]["runs"].as_array().unwrap().len(), 1);
    let reported = invoke(&invalid, &infra, None);
    assert!(reported.status.success());
    let reported: Value = serde_json::from_slice(&reported.stdout).unwrap();
    assert!(reported["bisect"]["earliest_bad"].is_null());
    let rows = reported["bisect"]["observations"].as_array().unwrap();
    let failed = rows.iter().find(|row| row["commit"] == invalid).unwrap();
    assert_eq!(failed["inconclusive"][0], infra["id"]);
    assert_eq!(fs::read(root.join("indicator.txt")).unwrap(), b"dirty file");
    assert_eq!(
        repo.read_branch(&main).unwrap().unwrap().to_string(),
        invalid
    );
}

#[test]
fn windows_project_probes_and_compositions_are_exact_and_non_authoritative() {
    use ravel::{
        project::{ComponentSpec, Project},
        run_store::RunStore,
    };
    use std::collections::BTreeMap;
    let temp = tempfile::tempdir().unwrap();
    let exe = fixture(temp.path());
    let project_path = temp.path().join("project");
    fs::create_dir(&project_path).unwrap();
    let project = Project::initialize(&project_path, "windows-composition").unwrap();
    let main = "main".parse().unwrap();
    let member = |name: &str| {
        let at = temp.path().join(name);
        fs::create_dir(&at).unwrap();
        let repo = Repository::initialize(&at).unwrap();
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
        (repo, at)
    };
    let (app, app_at) = member("app");
    let (lib, lib_at) = member("lib");
    let set = |repo: &Repository, at: &Path, bytes: &[u8]| {
        fs::write(at.join("pin.txt"), bytes).unwrap();
        repo.stage_files(vec!["pin.txt".parse().unwrap()]).unwrap();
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
        .unwrap()
    };
    set(&app, &app_at, b"0");
    set(&lib, &lib_at, b"0");
    write_plan(
        &app,
        &app_at,
        &format!(
            "schema=1\nname='composition'\n[[tasks]]\nname='gate'\nargv=[{exe},'project-history-gate']\n"
        ),
    );
    let reselect = BTreeMap::from([
        ("app".to_string(), ravel::selector::Revision::Current),
        ("lib".to_string(), ravel::selector::Revision::Current),
    ]);
    let snapshot = |base| {
        let pending = project.prepare_snapshot(&main, base, &reselect).unwrap();
        project.resume_snapshot(pending.operation).unwrap().id
    };
    let good = snapshot(None);
    set(&app, &app_at, b"1");
    let middle = snapshot(Some(good));
    set(&lib, &lib_at, b"1");
    let bad = snapshot(Some(middle));
    fs::write(app_at.join("pin.txt"), b"dirty app").unwrap();
    fs::write(lib_at.join("pin.txt"), b"dirty lib").unwrap();

    let invoke = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(&project_path)
            .arg("--json")
            .args(args)
            .output()
            .unwrap()
    };
    let run = |id: ravel::object::ObjectId, pass| {
        let output = invoke(&[
            "pipeline",
            "run",
            "pipeline.toml",
            "--trusted-host",
            "--snapshot",
            &id.to_string(),
            "--component",
            "app",
        ]);
        assert_eq!(
            output.status.success(),
            pass,
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let body: Value = serde_json::from_slice(&output.stdout).unwrap();
        let run = &body["run"];
        assert_eq!(run["full_coverage"], false);
        assert_eq!(run["impact"]["windows_project_snapshot"], id.to_string());
        run["id"].as_str().unwrap().to_owned()
    };
    let passed = run(good, true);
    let failed = run(bad, false);
    let scope = [
        "--good",
        &good.to_string(),
        "--bad",
        &bad.to_string(),
        "--task",
        "gate",
        "--run",
        &passed,
        "--run",
        &failed,
        "--pipeline",
        "pipeline.toml",
        "--component",
        "app",
    ];
    let mut bisect = vec![
        "project",
        "bisect",
        "--probe",
        "trusted-host",
        "--probe-budget",
        "1",
    ];
    bisect.extend(scope);
    let result = invoke(&bisect);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let parsed: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(
        parsed["bisect"]["evidence_scope"],
        "windows_project_development"
    );
    assert_eq!(parsed["bisect"]["latest_good"], middle.to_string());
    assert_eq!(parsed["bisect"]["earliest_bad"], bad.to_string());
    let mid = parsed["probes"]["runs"][0]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let main_store = RunStore::open_read_only(&project_path.join(".ravel-project")).unwrap();
    assert!(!main_store.receipt(mid).unwrap().full_coverage);

    let ledger = temp.path().join("experimental-ledger");
    let mut compose = vec![
        "project",
        "bisect-composition",
        "--provider",
        "trusted-host",
        "--repeats",
        "1",
        "--budget",
        "2",
        "--into",
        ledger.to_str().unwrap(),
    ];
    compose.extend(scope);
    let result = invoke(&compose);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let parsed: Value = serde_json::from_slice(&result.stdout).unwrap();
    let report = &parsed["composition"];
    assert_eq!(report["fully_observed"], true);
    let minima = report["minimal_observed_failures"].as_array().unwrap();
    assert_eq!(minima.len(), 1);
    let mut contributing: Vec<_> = minima[0]
        .as_array()
        .unwrap()
        .iter()
        .map(|name| name.as_str().unwrap())
        .collect();
    contributing.sort_unstable();
    assert_eq!(contributing, ["app", "lib"]);
    let sandbox = RunStore::open_read_only(&ledger).unwrap();
    let runs = sandbox.recent(8).unwrap();
    assert_eq!(runs.len(), 2);
    for run in runs {
        assert!(!run.full_coverage);
        assert_eq!(run.impact.unwrap()["composition_experiment"], run.history);
        assert!(main_store.receipt(run.id).is_err());
    }
    assert_eq!(project.snapshot_ref(&main).unwrap(), Some(bad));
    assert_eq!(fs::read(app_at.join("pin.txt")).unwrap(), b"dirty app");
    assert_eq!(fs::read(lib_at.join("pin.txt")).unwrap(), b"dirty lib");
}

#[test]
fn windows_project_run_checks_exact_two_component_snapshot_without_release_authority() {
    windows_project_scope(false, false);
}

#[test]
fn windows_isolated_project_run_keeps_the_same_nonauthoritative_scope() {
    windows_project_scope(true, false);
}

#[test]
fn windows_fresh_project_run_projects_declared_inputs_only() {
    windows_project_scope(true, true);
}

#[test]
fn windows_declared_native_input_does_not_substitute_a_case_alias() {
    let temp = tempfile::tempdir().unwrap();
    let exe = fixture(temp.path());
    let root = temp.path().join("alias-scope");
    fs::create_dir(&root).unwrap();
    let repo = Repository::initialize(&root).unwrap();
    fs::write(root.join("Actual.txt"), b"only this spelling exists").unwrap();
    repo.stage_files(vec!["Actual.txt".parse().unwrap()])
        .unwrap();
    write_plan(
        &repo,
        &root,
        &format!(
            "schema=1\nname='exact-spelling'\nisolated_jobs=2\n[[tasks]]\nname='build'\nargv=[{exe},'focused-copy','actual.txt']\ninputs=['actual.txt']\ninputs_only=true\noutputs=['result.txt']\n"
        ),
    );
    let receipt = run(&root, false);
    assert_eq!(receipt["state"], "failed");
    let attempt = &receipt["attempts"][0];
    assert!(
        attempt["reason"].as_str().unwrap().contains("casing"),
        "{attempt}"
    );
    let store = ravel::run_store::RunStore::open_read_only(&root.join(".ravel")).unwrap();
    assert!(
        store
            .run_artifacts(receipt["id"].as_str().unwrap().parse().unwrap())
            .unwrap()
            .is_empty()
    );
}

fn windows_project_scope(isolated: bool, projected: bool) {
    use ravel::{
        project::{ComponentSpec, Project},
        snapshots::SnapshotSelector,
    };
    use std::collections::BTreeMap;
    let root = tempfile::tempdir().unwrap();
    let exe = fixture(root.path());
    let project_dir = root.path().join("workspace");
    fs::create_dir(&project_dir).unwrap();
    let project = Project::initialize(&project_dir, "windows-project").unwrap();
    let main = "main".parse().unwrap();
    let mode = if projected {
        "isolated_jobs=2\n[isolated_checkout]\nentries=30\nbytes=96\n"
    } else if isolated {
        "isolated_jobs=2\n"
    } else {
        ""
    };
    let inputs = if projected {
        "inputs=['app/input.txt','lib/input.txt']\ninputs_only=true\n"
    } else {
        ""
    };
    let program_mode = if projected {
        "compose-projected"
    } else {
        "compose"
    };
    for name in ["app", "lib"] {
        let local = root.path().join(name);
        fs::create_dir(&local).unwrap();
        let repo = Repository::initialize(&local).unwrap();
        fs::write(local.join("input.txt"), format!("pinned {name}\r\n")).unwrap();
        let mut paths = vec!["input.txt".parse().unwrap()];
        if projected {
            fs::write(local.join("omitted.bin"), vec![b'x'; 2 << 20]).unwrap();
            paths.push("omitted.bin".parse().unwrap());
        }
        repo.stage_files(paths).unwrap();
        write_plan(
            &repo,
            &local,
            &format!(
                "schema=1\nname='windows-project'\n{mode}[[tasks]]\nname='build'\nargv=[{exe},'{program_mode}']\n{inputs}outputs=['result.txt']\n"
            ),
        );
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
    }
    let proposal = project
        .prepare_snapshot(&main, None, &BTreeMap::new())
        .unwrap();
    let frozen = project.resume_snapshot(proposal.operation).unwrap();
    let selector = SnapshotSelector::Id(frozen.id);
    for name in ["app", "lib"] {
        fs::write(
            root.path().join(name).join("input.txt"),
            format!("dirty {name}"),
        )
        .unwrap();
        fs::write(
            root.path().join(name).join("pipeline.toml"),
            "dirty pipeline",
        )
        .unwrap();
    }
    let call = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(&project_dir)
            .arg("--json")
            .args(args)
            .output()
            .unwrap()
    };
    let snapshot = frozen.id.to_string();
    let base = [
        "pipeline",
        "run",
        "pipeline.toml",
        "--trusted-host",
        "--snapshot",
        &snapshot,
        "--component",
        "app",
    ];
    let from = |extra: &[&str]| {
        let mut args = base.to_vec();
        args.extend_from_slice(extra);
        call(&args)
    };
    let failed = from(&["--output-budget", "1"]);
    assert!(!failed.status.success());
    let failed_json: Value = serde_json::from_slice(&failed.stdout).unwrap();
    let failed_run = &failed_json["run"];
    assert_eq!(failed_run["state"], "failed");
    assert_eq!(failed_run["full_coverage"], false);
    let prior = failed_run["id"].as_str().unwrap();
    let output = from(&["--retry-of", prior]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let receipt: Value = serde_json::from_slice(&output.stdout).unwrap();
    let run = &receipt["run"];
    assert_eq!(run["history"], frozen.id.to_string());
    assert_eq!(run["state"], "succeeded");
    assert_eq!(run["retry_of"], prior);
    assert_ne!(run["id"], prior);
    assert_eq!(run["full_coverage"], false);
    assert_eq!(
        run["impact"]["windows_project_snapshot"],
        frozen.id.to_string()
    );
    let run_id = run["id"].as_str().unwrap();
    let refused = from(&["--retry-of", run_id]);
    assert!(!refused.status.success() && refused.stdout.is_empty());
    let id = run_id.parse().unwrap();
    let recovered = call(&["pipeline", "recover", run_id, "--project"]);
    assert!(
        recovered.status.success(),
        "{}",
        String::from_utf8_lossy(&recovered.stderr)
    );
    let unchanged: Value = serde_json::from_slice(&recovered.stdout).unwrap();
    assert_eq!(&unchanged["run"], run);
    let text = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(&project_dir)
        .args(["pipeline", "recover", run_id, "--project"])
        .output()
        .unwrap();
    assert!(text.status.success());
    assert!(String::from_utf8_lossy(&text.stdout).contains("Windows Project development only"));
    let store =
        ravel::run_store::RunStore::open_read_only(&project_dir.join(".ravel-project")).unwrap();
    let outputs = store.run_artifacts(id).unwrap();
    assert!(
        store
            .run_artifacts(prior.parse().unwrap())
            .unwrap()
            .is_empty()
    );
    assert_eq!(outputs.len(), 1);
    let artifact = &outputs[0].1;
    let result = root.path().join("result");
    store
        .materialize_artifact(artifact.id.parse().unwrap(), &result)
        .unwrap();
    assert_eq!(
        fs::read(result.join("result.txt")).unwrap(),
        b"pinned app\r\npinned lib\r\n"
    );
    let (preview, served) = pinned_preview::fetch(
        &project_dir,
        true,
        run_id,
        "build",
        &artifact.id,
        b"pinned app\r\npinned lib\r\n".len() as u64,
        "/result.txt",
    );
    assert_eq!(served, "pinned app\r\npinned lib\r\n");
    assert_eq!(preview["output"]["retry_of"], prior);
    assert_eq!(preview["output"]["run"], run_id);
    assert_eq!(store.recent(10).unwrap().len(), 2);
    let unavailable = call(&[
        "pipeline",
        "preview",
        &artifact.id,
        "--project",
        "--run",
        prior,
        "--task",
        "build",
    ]);
    assert!(!unavailable.status.success() && unavailable.stdout.is_empty());
    let rollout = ravel::project_release::ReleaseSpec::parse(
        "schema=1\nmigration='none'\n[[services]]\nname='site'\ntask='build'\n",
    )
    .unwrap();
    assert!(
        project
            .release_plan(&selector, id, &rollout)
            .unwrap_err()
            .to_string()
            .contains("successful full Run")
    );
    assert_eq!(
        fs::read(root.path().join("app/input.txt")).unwrap(),
        b"dirty app"
    );
    assert_eq!(project.snapshot_ref(&main).unwrap(), Some(frozen.id));
}

#[test]
fn windows_timeout_is_not_success_even_if_termination_exit_code_is_zero() {
    let root = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(root.path()).unwrap();
    let exe = fixture(root.path());
    write_plan(
        &repo,
        root.path(),
        &format!(
            "schema=1\nname='windows-timeout'\n[[tasks]]\nname='timeout'\nargv=[{exe},'sleep']\ntimeout_seconds=1\n[[tasks]]\nname='dependent'\nneeds=['timeout']\nargv=[{exe},'write']\n"
        ),
    );
    let receipt = run(root.path(), false);
    assert_eq!(receipt["state"], "failed");
    for task in receipt["attempts"].as_array().unwrap() {
        if task["task"] == "timeout" {
            assert_eq!(task["reason"], "task deadline exceeded");
        } else {
            assert_eq!(task["state"], "blocked");
        }
    }
}

#[test]
fn windows_isolated_dag_overlaps_independent_tasks_and_hands_off_only_verified_outputs() {
    let root = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(root.path()).unwrap();
    let exe = fixture(root.path());
    let left = toml::Value::String(root.path().join("left-started").to_str().unwrap().into());
    let right = toml::Value::String(root.path().join("right-started").to_str().unwrap().into());
    let definition = format!(
        "schema=1\nname='windows-isolated'\nisolated_jobs=2\n         [[tasks]]\nname='left'\nargv=[{exe},'isolated-fanout','left']\noutputs=['left.part']\n         [tasks.environment]\nRAVEL_FANOUT_READY={left}\nRAVEL_FANOUT_PEER={right}\n         [[tasks]]\nname='right'\nargv=[{exe},'isolated-fanout','right']\noutputs=['right.part']\n         [tasks.environment]\nRAVEL_FANOUT_READY={right}\nRAVEL_FANOUT_PEER={left}\n         [[tasks]]\nname='join'\nneeds=['left','right']\nargv=[{exe},'isolated-join']\noutputs=['result.txt']\n"
    );
    let tight = definition.replace(
        "isolated_jobs=2",
        "isolated_jobs=2\n[isolated_checkout]\nentries=32\nbytes=1",
    );
    write_plan(&repo, root.path(), &tight);
    let refused = run(root.path(), false);
    assert!(refused["attempts"].as_array().unwrap().iter().any(|task| {
        task["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("checkout byte limit"))
    }));
    assert!(!root.path().join("left-started").exists());
    assert!(!root.path().join("right-started").exists());
    let admitted = definition.replace(
        "isolated_jobs=2",
        "isolated_jobs=2\n[isolated_checkout]\nentries=32\nbytes=32768",
    );
    write_plan(&repo, root.path(), &admitted);
    let receipt = run(root.path(), true);
    assert_eq!(receipt["state"], "succeeded");
    assert_eq!(receipt["attempts"].as_array().unwrap().len(), 3);
    let id = receipt["id"].as_str().unwrap().parse().unwrap();
    let store = ravel::run_store::RunStore::open_read_only(&root.path().join(".ravel")).unwrap();
    let outputs = store.run_artifacts(id).unwrap();
    let join = outputs.iter().find(|(task, _)| task == "join").unwrap();
    let output = root.path().join("verified-join");
    store
        .materialize_artifact(join.1.id.parse().unwrap(), &output)
        .unwrap();
    assert_eq!(fs::read(output.join("result.txt")).unwrap(), b"left+right");
    assert!(!root.path().join("private.tmp").exists());

    write_plan(
        &repo,
        root.path(),
        &format!(
            "schema=1\nname='windows-isolated-with-failure'\nisolated_jobs=2\n         [[tasks]]\nname='fails'\nargv=[{exe},'historical-gate']\n         [[tasks]]\nname='blocked'\nneeds=['fails']\nargv=[{exe},'write']\n         [[tasks]]\nname='independent'\nargv=[{exe},'write']\noutputs=['result.txt']\n"
        ),
    );
    let failed = run(root.path(), false);
    let attempts: std::collections::BTreeMap<_, _> = failed["attempts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|task| {
            (
                task["task"].as_str().unwrap(),
                task["state"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        attempts,
        std::collections::BTreeMap::from([
            ("blocked", "blocked"),
            ("fails", "failed"),
            ("independent", "succeeded"),
        ])
    );
    let id = failed["id"].as_str().unwrap().parse().unwrap();
    let artifacts = store.run_artifacts(id).unwrap();
    assert_eq!(artifacts.len(), 1);
    assert_eq!(artifacts[0].0, "independent");
}

#[test]
fn windows_cancellation_and_owner_exit_leave_exact_terminal_receipts() {
    use std::{
        process::Stdio,
        thread,
        time::{Duration, Instant},
    };
    for (isolated, interrupted) in [(false, false), (false, true), (true, false), (true, true)] {
        let root = tempfile::tempdir().unwrap();
        let repo = Repository::initialize(root.path()).unwrap();
        let tasks = if isolated { 2 } else { 1 };
        let began: Vec<_> = (0..tasks)
            .map(|i| root.path().join(format!("task-{i}-started")))
            .collect();
        let ended: Vec<_> = (0..tasks)
            .map(|i| root.path().join(format!("task-{i}-ended")))
            .collect();
        let quoted = |p: &Path| toml::Value::String(p.to_str().unwrap().to_owned()).to_string();
        let exe = fixture(root.path());
        let mut definition = "schema=1\nname='windows-lifecycle'\n".to_owned();
        if isolated {
            definition.push_str("isolated_jobs=2\n");
        }
        for i in 0..tasks {
            definition.push_str(&format!(
                "[[tasks]]\nname='gate{i}'\nargv=[{exe},'lifecycle']\n[tasks.environment]\nRAVEL_FIXTURE_READY={}\nRAVEL_FIXTURE_ENDED={}\n",
                quoted(&began[i]), quoted(&ended[i]),
            ));
        }
        write_plan(&repo, root.path(), &definition);
        struct Owned(std::process::Child);
        impl Drop for Owned {
            fn drop(&mut self) {
                if !matches!(self.0.try_wait(), Ok(Some(_))) {
                    let _ = self.0.kill();
                    let _ = self.0.wait();
                }
            }
        }
        let mut owner = Owned(
            Command::new(env!("CARGO_BIN_EXE_ravel"))
                .arg("--at")
                .arg(root.path())
                .args([
                    "--json",
                    "pipeline",
                    "run",
                    "pipeline.toml",
                    "--trusted-host",
                ])
                .stdout(Stdio::null())
                .stderr(Stdio::inherit())
                .spawn()
                .unwrap(),
        );
        let deadline = Instant::now() + Duration::from_secs(12);
        while began.iter().any(|marker| !marker.is_file()) {
            assert!(
                owner.0.try_wait().unwrap().is_none(),
                "owner exited before task announced readiness: {}",
                diagnostics(root.path())
            );
            assert!(
                Instant::now() < deadline,
                "trusted Windows task did not start: {}",
                diagnostics(root.path())
            );
            thread::sleep(Duration::from_millis(10));
        }
        let cutoff = Instant::now();
        let store =
            ravel::run_store::RunStore::open_read_only(&root.path().join(".ravel")).unwrap();
        let active = store.recent(1).unwrap();
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].state, "running");
        let id = active[0].id;
        let apply = |verb: &str| {
            let status = Command::new(env!("CARGO_BIN_EXE_ravel"))
                .arg("--at")
                .arg(root.path())
                .args(["pipeline", verb, &id.to_string()])
                .status()
                .unwrap();
            assert!(status.success(), "{verb} failed with {status}");
        };
        if interrupted {
            owner.0.kill().unwrap();
            owner.0.wait().unwrap();
            apply("recover");
        } else {
            apply("cancel");
            let deadline = cutoff + Duration::from_secs(3);
            loop {
                if let Some(status) = owner.0.try_wait().unwrap() {
                    assert!(!status.success());
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "cancelled Windows CLI did not terminate"
                );
                thread::sleep(Duration::from_millis(10));
            }
        }
        assert_eq!(
            store.receipt(id).unwrap().state,
            if interrupted {
                "interrupted"
            } else {
                "cancelled"
            }
        );
        assert!(store.run_artifacts(id).unwrap().is_empty());
        thread::sleep(
            (cutoff + Duration::from_millis(4300)).saturating_duration_since(Instant::now()),
        );
        assert!(
            ended.iter().all(|marker| !marker.exists()),
            "a terminated Windows task wrote a successful completion marker"
        );
    }
}

#[test]
fn windows_isolated_scheduler_learns_and_uses_provider_scoped_successful_timings() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let repo = Repository::initialize(root).unwrap();
    let exe = fixture(root);
    let marker = root.join("scheduler trace");
    let marker_literal = toml::Value::String(marker.to_str().unwrap().to_string()).to_string();
    let mut plan = "schema=1
name='native-timing'
isolated_jobs=2
resource_capacity=1
"
    .to_owned();
    for (name, needs) in [("a", "[]"), ("b", "[]"), ("z", "[]"), ("tail", "['z']")] {
        plan.push_str(&format!(
            "[[tasks]]
name='{name}'
argv=[{exe},'timing-trace','{name}']
needs={needs}
             outputs=['{name}.txt']
environment={{RAVEL_TIMING_TRACE={marker_literal}}}
"
        ));
    }
    write_plan(&repo, root, &plan);
    let baseline = run(root, true);
    assert_eq!(
        fs::read_to_string(&marker).unwrap(),
        "a
b
z
tail
"
    );
    for _ in 0..2 {
        run(root, true);
    }
    let db = rusqlite::Connection::open(root.join(".ravel/runtime/state.sqlite")).unwrap();
    let (count, data): (u64, String) = db.query_row(
        "SELECT (SELECT count(*) FROM isolated_windows_timings), samples FROM isolated_windows_timings",
        [], |row| Ok((row.get(0)?, row.get(1)?)),
    ).unwrap();
    assert_eq!(count, 1);
    assert_eq!(
        serde_json::from_str::<Vec<Vec<u64>>>(&data).unwrap().len(),
        3
    );
    // Replace only the disposable advisory hint with stable known costs.
    // This tests exact dispatch order independently of hosted timing noise.
    let cost = "[[100,100,120,150],[100,100,120,150],[100,100,120,150]]";
    assert_eq!(
        db.execute("UPDATE isolated_windows_timings SET samples=?1", [cost])
            .unwrap(),
        1
    );
    drop(db);
    fs::remove_file(&marker).unwrap();
    let learned = run(root, true);
    assert_eq!(
        fs::read_to_string(&marker).unwrap(),
        "z
tail
a
b
"
    );
    assert_eq!(learned["pipeline"], baseline["pipeline"]);
    assert_eq!(learned["history"], baseline["history"]);
    assert_eq!(learned["full_coverage"], baseline["full_coverage"]);
    let store = ravel::run_store::RunStore::open_read_only(&root.join(".ravel")).unwrap();
    let output_ids = |receipt: &Value| {
        let run = receipt["id"].as_str().unwrap().parse().unwrap();
        store
            .run_artifacts(run)
            .unwrap()
            .into_iter()
            .map(|(task, artifact)| (task, artifact.id))
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    assert_eq!(output_ids(&baseline), output_ids(&learned));
}

#[test]
fn windows_native_lfs_development_run_does_not_rewrite_other_pointer_paths() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("owner");
    fs::create_dir(&root).unwrap();
    let repo = Repository::initialize(&root).unwrap();
    let exe = fixture(temp.path());
    let oid = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    let pointer = format!("version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize 3\n");
    for name in ["hydrate.bin", "pointer.bin"] {
        fs::write(root.join(name), &pointer).unwrap();
    }
    repo.stage_files(vec![
        "hydrate.bin".parse().unwrap(),
        "pointer.bin".parse().unwrap(),
    ])
    .unwrap();
    write_plan(
        &repo,
        &root,
        &format!(
            "schema=1\nname='lfs'\nisolated_jobs=2\n[[tasks]]\nname='produce'\nargv=[{exe},'lfs-input']\noutputs=['result.txt']\n"
        ),
    );
    let commit = repo
        .inspect_revision(&ravel::selector::Revision::Current)
        .unwrap()
        .id;
    let donor = temp.path().join("donor");
    let shard = donor.join("ba/78");
    fs::create_dir_all(&shard).unwrap();
    fs::write(shard.join(oid), b"abc").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(&root)
        .args([
            "--json",
            "pipeline",
            "run-lfs",
            "pipeline.toml",
            "--from",
            &commit.to_string(),
            "--hydrate",
            "hydrate.bin",
            "--trusted-host",
        ])
        .arg("--lfs-objects")
        .arg(donor)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let row: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let run = &row["run"];
    assert_eq!(run["state"], "succeeded");
    assert_eq!(run["full_coverage"], false);
    assert_eq!(run["impact"]["lfs_inputs"]["paths"][0]["sha256"], oid);
    let store = ravel::run_store::RunStore::open_read_only(&root.join(".ravel")).unwrap();
    let artifacts = store
        .run_artifacts(run["id"].as_str().unwrap().parse().unwrap())
        .unwrap();
    let checked = temp.path().join("checked");
    store
        .materialize_artifact(artifacts[0].1.id.parse().unwrap(), &checked)
        .unwrap();
    assert_eq!(fs::read(checked.join("result.txt")).unwrap(), b"abc");
    assert_eq!(
        fs::read_to_string(root.join("hydrate.bin")).unwrap(),
        pointer
    );
}

#[test]
fn native_windows_project_lfs_run_replaces_only_private_mounted_files() {
    use ravel::project::{ComponentSpec, Project};
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    fs::create_dir(&root).unwrap();
    let project = Project::initialize(&root, "windows-lfs").unwrap();
    let exe = fixture(temp.path());
    let oid = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    let pointer = format!("version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize 3\n");
    for (name, mount) in [("app", "apps/front"), ("data", "deps/vendor")] {
        let path = temp.path().join(name);
        fs::create_dir(&path).unwrap();
        let repo = Repository::initialize(&path).unwrap();
        fs::write(path.join("asset"), &pointer).unwrap();
        repo.stage_files(vec!["asset".parse().unwrap()]).unwrap();
        write_plan(
            &repo,
            &path,
            &format!(
                "schema=1\nname='lfs'\n[[tasks]]\nname='produce'\nargv=[{exe},'project-lfs-input']\noutputs=['result.txt']\n"
            ),
        );
        project
            .add_component(
                &repo,
                ComponentSpec {
                    name: name.into(),
                    mount: mount.into(),
                    role: "source".into(),
                    requires: vec![],
                },
            )
            .unwrap();
    }
    let main = "main".parse().unwrap();
    let intent = project
        .prepare_snapshot(&main, None, &std::collections::BTreeMap::new())
        .unwrap();
    let snapshot = project.resume_snapshot(intent.operation).unwrap().id;
    let donor = temp.path().join("donor");
    fs::create_dir_all(donor.join("ba/78")).unwrap();
    fs::write(donor.join("ba/78").join(oid), b"abc").unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(&root)
        .args([
            "--json",
            "pipeline",
            "run-lfs",
            "pipeline.toml",
            "--snapshot",
            &snapshot.to_string(),
            "--component",
            "app",
            "--hydrate",
            "apps/front/asset",
            "--hydrate",
            "deps/vendor/asset",
            "--trusted-host",
            "--lfs-byte-budget",
            "6",
        ])
        .arg("--lfs-objects")
        .arg(donor)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let output: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(output["run"]["state"], "succeeded");
    assert_eq!(output["run"]["impact"]["lfs_inputs"]["bytes"], 6);
    assert_eq!(output["run"]["full_coverage"], false);
    let store = ravel::run_store::RunStore::open_read_only(&root.join(".ravel-project")).unwrap();
    let run = output["run"]["id"].as_str().unwrap().parse().unwrap();
    let outputs = store.run_artifacts(run).unwrap();
    let at = temp.path().join("output");
    store
        .materialize_artifact(outputs[0].1.id.parse().unwrap(), &at)
        .unwrap();
    assert_eq!(fs::read(at.join("result.txt")).unwrap(), b"abcabc");
    assert_eq!(
        fs::read_to_string(temp.path().join("app/asset")).unwrap(),
        pointer
    );
    assert_eq!(
        fs::read_to_string(temp.path().join("data/asset")).unwrap(),
        pointer
    );
    assert_eq!(project.snapshot_ref(&main).unwrap(), Some(snapshot));
}

#[test]
fn native_windows_focused_project_runs_keep_exact_task_scope_and_skip_unchanged_capture() {
    use ravel::{
        project::{ComponentSpec, Project},
        selector::Revision,
    };
    use std::collections::BTreeMap;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    fs::create_dir(&root).unwrap();
    let project = Project::initialize(&root, "impact").unwrap();
    let exe = fixture(temp.path());
    let definition = format!(
        "schema=1\nname='windows-focus'\nisolated_jobs=2\n         [[tasks]]\nname='app'\nargv=[{exe},'focused-copy','app/input.txt']\ninputs=['app/input.txt']\noutputs=['result.txt']\n         [[tasks]]\nname='docs'\nargv=[{exe},'focused-copy','docs/input.txt']\ninputs=['docs/input.txt']\noutputs=['result.txt']\n"
    );
    let main = "main".parse().unwrap();
    let mut app = None;
    for name in ["app", "docs"] {
        let path = temp.path().join(name);
        fs::create_dir(&path).unwrap();
        let repo = Repository::initialize(&path).unwrap();
        fs::write(path.join("input.txt"), b"old").unwrap();
        repo.stage_files(vec!["input.txt".parse().unwrap()])
            .unwrap();
        write_plan(&repo, &path, &definition);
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
        if name == "app" {
            app = Some((path, repo));
        }
    }
    let capture = |before, overrides: &BTreeMap<String, Revision>| {
        let intent = project.prepare_snapshot(&main, before, overrides).unwrap();
        project.resume_snapshot(intent.operation).unwrap().id
    };
    let baseline = capture(None, &BTreeMap::new());
    let (path, repo) = app.unwrap();
    fs::write(path.join("input.txt"), b"only changed app").unwrap();
    repo.stage_files(vec!["input.txt".parse().unwrap()])
        .unwrap();
    write_plan(&repo, &path, &definition);
    let tip = repo.inspect_revision(&Revision::Current).unwrap().id;
    let target = capture(
        Some(baseline),
        &BTreeMap::from([("app".into(), Revision::Commit(tip))]),
    );
    let run = |base: ravel::object::ObjectId| {
        let raw = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(&root)
            .args([
                "--json",
                "pipeline",
                "run",
                "pipeline.toml",
                "--snapshot",
                &target.to_string(),
                "--component",
                "app",
                "--focus-from",
                &base.to_string(),
                "--trusted-host",
            ])
            .output()
            .unwrap();
        assert!(raw.status.success(), "{raw:?}");
        serde_json::from_slice::<Value>(&raw.stdout).unwrap()["run"].clone()
    };
    let selected = run(baseline);
    assert_eq!(selected["state"], "succeeded");
    assert_eq!(selected["full_coverage"], false);
    let selected_id = selected["id"].as_str().unwrap().parse().unwrap();
    let store = ravel::run_store::RunStore::open_read_only(&root.join(".ravel-project")).unwrap();
    let artifacts = store.run_artifacts(selected_id).unwrap();
    assert_eq!(artifacts.len(), 1);
    assert_eq!(artifacts[0].0, "app");
    let into = temp.path().join("export");
    store
        .materialize_artifact(artifacts[0].1.id.parse().unwrap(), &into)
        .unwrap();
    assert_eq!(
        fs::read(into.join("result.txt")).unwrap(),
        b"only changed app"
    );
    assert!(
        selected["attempts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| { row["task"] == "docs" && row["state"] == "skipped" })
    );

    fs::rename(temp.path().join("docs"), temp.path().join("docs-offline")).unwrap();
    let unchanged = run(target);
    assert_eq!(unchanged["state"], "succeeded");
    assert_eq!(unchanged["full_coverage"], false);
    assert!(
        unchanged["attempts"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["state"] == "skipped")
    );
    let unchanged_id = unchanged["id"].as_str().unwrap().parse().unwrap();
    assert!(store.run_artifacts(unchanged_id).unwrap().is_empty());
    assert_eq!(project.snapshot_ref(&main).unwrap(), Some(target));
}

#[test]
fn windows_launches_the_exact_declared_native_task_program() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("owner");
    fs::create_dir(&root).unwrap();
    let repo = Repository::initialize(&root).unwrap();
    let exe = fixture(temp.path());
    write_plan(
        &repo,
        &root,
        &format!(
            "schema=1\nname='platform-program'\n[[tasks]]\nname='write'\nargv=['/bin/false']\nargv_by_platform.windows=[{exe},'write']\noutputs=['result.txt']\n"
        ),
    );
    let receipt = run(&root, true);
    assert_eq!(receipt["state"], "succeeded");
    assert_eq!(receipt["full_coverage"], true);
    assert_eq!(receipt["native_programs"]["os"], "windows");
    assert_eq!(receipt["native_programs"]["arch"], std::env::consts::ARCH);
    assert_eq!(
        receipt["native_programs"]["program_set"]
            .as_str()
            .unwrap()
            .len(),
        64
    );
    let runtime = ravel::run_store::RunStore::open_read_only(&root.join(".ravel")).unwrap();
    let id = receipt["id"].as_str().unwrap().parse().unwrap();
    let artifacts = runtime.run_artifacts(id).unwrap();
    let destination = temp.path().join("selected");
    runtime
        .materialize_artifact(artifacts[0].1.id.parse().unwrap(), &destination)
        .unwrap();
    assert_eq!(
        fs::read(destination.join("result.txt")).unwrap(),
        b"candidate\r\n"
    );
}

#[test]
fn native_windows_trusted_sources_keep_checked_links_without_broadening_declared_views() {
    use ravel::{
        project::{ComponentSpec, Project},
        run_store::RunStore,
    };
    use std::{
        collections::BTreeMap,
        os::windows::fs::{symlink_dir, symlink_file},
    };
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let exe = fixture(home);
    let app = home.join("app");
    fs::create_dir_all(app.join("assets")).unwrap();
    fs::create_dir_all(app.join("view/deep")).unwrap();
    fs::write(app.join("assets/item.txt"), b"pinned app\r\n").unwrap();
    let can_create = symlink_file("assets\\item.txt", app.join("direct"))
        .and_then(|()| symlink_dir("assets", app.join("relative-dir")))
        .and_then(|()| symlink_file("..\\..\\assets\\item.txt", app.join("view/deep/nested")));
    if let Err(error) = can_create {
        if error.raw_os_error() == Some(1314)
            && std::env::var_os("RAVEL_REQUIRE_WINDOWS_LINKS").is_none()
        {
            return;
        }
        panic!("Windows link qualification could not create both link kinds: {error}");
    }
    let owner = Repository::initialize(&app).unwrap();
    let main = "main".parse().unwrap();
    let author = Identity {
        name: b"Windows Link Fixture".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let plan = |path: &str, variant: &str, prefix: &str, options: &str| {
        fs::write(app.join(path), format!(
            "schema=1\nname='checked-link-source'\n{variant}[[tasks]]\nname='consume'\nargv=[{exe},'checked-relative-links','{prefix}'{options}\noutputs=['result.txt']\n"
        )).unwrap();
    };
    plan("native.toml", "", ".", "]");
    plan("project-serial.toml", "", "app", "]");
    plan("project-full.toml", "isolated_jobs=2\n", "app", "]");
    plan(
        "project-projected.toml",
        "isolated_jobs=2\n",
        "app",
        ",'ordinary-only']\ninputs=['app/assets/item.txt','lib/pin.txt']\ninputs_only=true",
    );
    plan(
        "project-projected-links.toml",
        "isolated_jobs=2\n",
        "app",
        "]\ninputs=['app/assets','app/direct','app/relative-dir','app/view/deep/nested','lib/pin.txt']\ninputs_only=true",
    );
    plan(
        "project-unadmitted.toml",
        "isolated_jobs=2\n",
        "app",
        ",'ordinary-only']\ninputs=['app/direct','lib/pin.txt']\ninputs_only=true",
    );
    owner
        .stage_files_and_links(
            [
                "assets/item.txt",
                "direct",
                "relative-dir",
                "view/deep/nested",
                "native.toml",
                "project-serial.toml",
                "project-full.toml",
                "project-projected.toml",
                "project-projected-links.toml",
                "project-unadmitted.toml",
            ]
            .map(|p| p.parse().unwrap())
            .to_vec(),
        )
        .unwrap();
    let app_pin = owner
        .commit_staged(
            &main,
            author.clone(),
            b"checked pinned app and pipelines".to_vec(),
        )
        .unwrap();

    let lib = home.join("lib");
    fs::create_dir(&lib).unwrap();
    let companion = Repository::initialize(&lib).unwrap();
    fs::write(lib.join("pin.txt"), b"independent lib\r\n").unwrap();
    companion
        .stage_files(vec!["pin.txt".parse().unwrap()])
        .unwrap();
    let lib_pin = companion
        .commit_staged(&main, author, b"checked companion pin".to_vec())
        .unwrap();
    let location = home.join("project");
    fs::create_dir(&location).unwrap();
    let project = Project::initialize(&location, "checked-windows-sources").unwrap();
    for (name, repo) in [("app", &owner), ("lib", &companion)] {
        project
            .add_component(
                repo,
                ComponentSpec {
                    name: name.to_owned(),
                    mount: name.to_owned(),
                    role: "source".to_owned(),
                    requires: vec![],
                },
            )
            .unwrap();
    }
    let tip = project
        .prepare_snapshot(&main, None, &BTreeMap::new())
        .and_then(|intent| project.resume_snapshot(intent.operation))
        .unwrap()
        .id;
    fs::write(app.join("assets/item.txt"), b"uncommitted app\r\n").unwrap();
    fs::remove_file(app.join("direct")).unwrap();
    fs::write(lib.join("pin.txt"), b"uncommitted lib\r\n").unwrap();
    let command = |at: &Path, args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(at)
            .arg("--json")
            .args(args)
            .output()
            .unwrap()
    };
    let native = command(&app, &["pipeline", "run", "native.toml", "--trusted-host"]);
    assert!(native.status.success(), "{native:?}");
    let native: Value = serde_json::from_slice(&native.stdout).unwrap();
    assert_eq!(native["run"]["history"], app_pin.to_string());

    let id = tip.to_string();
    let mut accepted_artifact = None;
    for (i, file) in [
        "project-serial.toml",
        "project-full.toml",
        "project-projected.toml",
        "project-projected-links.toml",
    ]
    .iter()
    .enumerate()
    {
        let out = command(
            &location,
            &[
                "pipeline",
                "run",
                file,
                "--trusted-host",
                "--snapshot",
                &id,
                "--component",
                "app",
            ],
        );
        assert!(out.status.success(), "{file}: {out:?}");
        let value: Value = serde_json::from_slice(&out.stdout).unwrap();
        let run = &value["run"];
        assert_eq!(run["history"], id);
        assert_eq!(run["full_coverage"], false);
        let store = RunStore::open_read_only(&location.join(".ravel-project")).unwrap();
        let outputs = store
            .run_artifacts(run["id"].as_str().unwrap().parse().unwrap())
            .unwrap();
        assert_eq!(outputs.len(), 1);
        let artifact = &outputs[0].1.id;
        assert_eq!(
            accepted_artifact.get_or_insert_with(|| artifact.clone()),
            artifact
        );
        let read = home.join(format!("verified-result-{i}"));
        store
            .materialize_artifact(artifact.parse().unwrap(), &read)
            .unwrap();
        assert_eq!(
            fs::read(read.join("result.txt")).unwrap(),
            b"pinned app\r\nindependent lib\r\n"
        );
    }
    let store = RunStore::open_read_only(&location.join(".ravel-project")).unwrap();
    let previous = store
        .recent(10)
        .unwrap()
        .into_iter()
        .map(|run| run.id)
        .collect::<std::collections::BTreeSet<_>>();
    let refused = command(
        &location,
        &[
            "pipeline",
            "run",
            "project-unadmitted.toml",
            "--trusted-host",
            "--snapshot",
            &id,
            "--component",
            "app",
        ],
    );
    assert!(!refused.status.success(), "{refused:?}");
    let store = RunStore::open_read_only(&location.join(".ravel-project")).unwrap();
    let rejected: Vec<_> = store
        .recent(10)
        .unwrap()
        .into_iter()
        .filter(|run| !previous.contains(&run.id))
        .collect();
    assert_eq!(rejected.len(), 1);
    let rejected = &rejected[0];
    assert_eq!(rejected.state, "failed");
    assert!(store.run_artifacts(rejected.id).unwrap().is_empty());
    assert_eq!(owner.read_branch(&main).unwrap(), Some(app_pin));
    assert_eq!(companion.read_branch(&main).unwrap(), Some(lib_pin));
    assert_eq!(project.snapshot_ref(&main).unwrap(), Some(tip));
}
