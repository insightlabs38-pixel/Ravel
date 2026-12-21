#![cfg(unix)]

use ravel::{
    format::Identity,
    pipeline::{Pipeline, PipelinePlan},
    repository::Repository,
    run_store::{RunReceipt, RunStore},
    selector::Revision,
};
use std::{fs, process::Command};

struct Fixture {
    _temp: tempfile::TempDir,
    repo: Repository,
    store: RunStore,
    plan: PipelinePlan,
}
impl Fixture {
    fn new(input: &str) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let repo = Repository::initialize(temp.path()).unwrap();
        fs::write(temp.path().join("source"), b"pinned source").unwrap();
        fs::write(temp.path().join("pipeline.toml"), input).unwrap();
        repo.stage_files(vec![
            "source".parse().unwrap(),
            "pipeline.toml".parse().unwrap(),
        ])
        .unwrap();
        let head = repo
            .commit_staged(
                &"main".parse().unwrap(),
                Identity {
                    name: b"Fixture".to_vec(),
                    email: b"fixture@example.test".to_vec(),
                    seconds: 9234,
                    offset_minutes: 0,
                },
                b"isolated workspaces fixture".to_vec(),
            )
            .unwrap();
        let plan = repo
            .pipeline_plan(&Revision::Commit(head), &"pipeline.toml".parse().unwrap())
            .unwrap();
        let store = RunStore::open(&temp.path().join(".ravel"), true).unwrap();
        Self {
            _temp: temp,
            repo,
            store,
            plan,
        }
    }
    fn run(&self) -> RunReceipt {
        self.store
            .run_trusted_host(&self.plan, |path| {
                self.repo
                    .materialize(&Revision::Commit(self.plan.history), path)
                    .map(|_| ())
            })
            .unwrap()
    }
    fn command(&self) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_ravel"));
        c.arg("--at").arg(&self.repo.info().root).arg("--json");
        c
    }
}

#[test]
fn fresh_native_tasks_with_platform_programs_can_receive_declared_inputs_only() {
    let spec = r#"schema=1
name="fresh-inputs"
isolated_jobs=2
[isolated_checkout]
entries=30
bytes=80
[[tasks]]
name="build"
argv=["/bin/sh","-c","test ! -e pipeline.toml && cp source tmp.out"]
argv_by_platform={windows=['C:\Windows\System32\cmd.exe','/c','exit /b 1']}
inputs=["source"]
inputs_only=true
outputs=["tmp.out"]
[[tasks]]
name="join"
needs=["build"]
argv=["/bin/sh","-c","test ! -e pipeline.toml && test ! -e source && cat tmp.out > result"]
inputs_only=true
outputs=["result"]
"#;
    let enabled = Pipeline::parse(spec).unwrap();
    let disabled = spec.replace("inputs_only=true", "inputs_only=false");
    assert_ne!(
        enabled.identity().unwrap(),
        Pipeline::parse(&disabled).unwrap().identity().unwrap()
    );
    assert!(Pipeline::parse(&spec.replace("isolated_jobs=2\n", "")).is_err());
    let fixture = Fixture::new(spec);
    let report = fixture.run();
    assert_eq!(report.state, "succeeded", "{:?}", report.attempts);
    assert!(report.full_coverage && report.task_replays.is_empty());
    let result = fixture
        .store
        .run_artifacts(report.id)
        .unwrap()
        .into_iter()
        .find(|(name, _)| name == "join")
        .unwrap()
        .1;
    let out = fixture._temp.path().join("final");
    fixture
        .store
        .materialize_artifact(result.id.parse().unwrap(), &out)
        .unwrap();
    assert_eq!(fs::read(out.join("result")).unwrap(), b"pinned source");
    assert_eq!(Fixture::new(&disabled).run().state, "failed");
}

#[test]
fn isolated_pipeline_runs_real_independent_tasks_together_and_hands_off_only_artifacts() {
    let sync = tempfile::tempdir().unwrap();
    let a = serde_json::to_string(sync.path().join("a").to_str().unwrap()).unwrap();
    let b = serde_json::to_string(sync.path().join("b").to_str().unwrap()).unwrap();
    let spec = format!(
        r#"schema=1
name="scoped-dag"
isolated_jobs=2
[[tasks]]
name="alpha"
argv=["/bin/sh","-c","set -e; test \"$(cat source)\" = 'pinned source'; printf 'alpha-only\n' >source; : >\"$MINE\"; while [ ! -f \"$PEER\" ]; do sleep .01; done; cat source > a.out"]
environment={{ MINE={a}, PEER={b} }}
outputs=["a.out"]
timeout_seconds=5
[[tasks]]
name="beta"
argv=["/bin/sh","-c","set -e; test \"$(cat source)\" = 'pinned source'; printf 'beta-only\n' >source; : >\"$MINE\"; while [ ! -f \"$PEER\" ]; do sleep .01; done; cat source > b.out"]
environment={{ MINE={b}, PEER={a} }}
outputs=["b.out"]
timeout_seconds=5
[[tasks]]
name="join"
needs=["beta","alpha"]
argv=["/bin/sh","-c","set -e; test \"$(cat source)\" = 'pinned source'; cat a.out b.out > result"]
outputs=["result"]
timeout_seconds=5
"#
    );
    let serial = Pipeline::parse(&spec.replace("isolated_jobs=2\n", "")).unwrap();
    let f = Fixture::new(&spec);
    assert_ne!(serial.identity().unwrap(), f.plan.pipeline);
    assert_eq!(f.plan.order, ["alpha", "beta", "join"]);
    let result = f.run();
    assert_eq!(result.state, "succeeded", "{:?}", result.attempts);
    assert!(result.full_coverage);
    assert!(result.attempts.iter().all(|a| a.state == "succeeded"));
    let artifacts = f.store.run_artifacts(result.id).unwrap();
    let joined = artifacts
        .into_iter()
        .find(|(task, _)| task == "join")
        .unwrap()
        .1;
    let into = sync.path().join("result");
    f.store
        .materialize_artifact(joined.id.parse().unwrap(), &into)
        .unwrap();
    assert_eq!(
        fs::read(into.join("result")).unwrap(),
        b"alpha-only\nbeta-only\n"
    );
    assert_eq!(
        fs::read(f.repo.info().root.join("source")).unwrap(),
        b"pinned source"
    );
}

#[test]
fn isolated_failure_blocks_only_dependants_and_output_collision_fails_before_launch() {
    let f = Fixture::new(
        r#"schema=1
name="isolated-refusal"
isolated_jobs=2
[[tasks]]
name="bad"
argv=["/bin/sh","-c","exit 19"]
[[tasks]]
name="left"
argv=["/bin/sh","-c","printf first > duplicate"]
outputs=["duplicate"]
[[tasks]]
name="right"
argv=["/bin/sh","-c","printf second > duplicate"]
outputs=["duplicate"]
[[tasks]]
name="blocked"
needs=["bad"]
argv=["/bin/sh","-c","printf never"]
[[tasks]]
name="conflict"
needs=["left","right"]
argv=["/bin/sh","-c","printf never"]
[[tasks]]
name="only-left"
needs=["left"]
argv=["/bin/sh","-c","cat duplicate > forwarded"]
outputs=["forwarded"]
"#,
    );
    let receipt = f.run();
    assert_eq!(receipt.state, "failed");
    let status = |name: &str| receipt.attempts.iter().find(|a| a.task == name).unwrap();
    assert_eq!(status("bad").exit_code, Some(19));
    assert_eq!(status("blocked").state, "blocked");
    assert_eq!(status("conflict").state, "failed");
    assert!(
        status("conflict")
            .reason
            .as_deref()
            .unwrap()
            .contains("disagree")
    );
    assert_eq!(status("only-left").state, "succeeded");
    assert_eq!(f.store.run_artifacts(receipt.id).unwrap().len(), 3);
}

#[test]
fn cancelling_an_isolated_run_stops_both_workers_and_never_dispatches_the_join() {
    use std::time::{Duration, Instant};
    let scratch = tempfile::tempdir().unwrap();
    let encoded =
        |name: &str| serde_json::to_string(scratch.path().join(name).to_str().unwrap()).unwrap();
    let a = encoded("alpha-active");
    let b = encoded("beta-active");
    let late = encoded("late");
    let join = encoded("joined");
    let spec = format!(
        r#"schema=1
name="isolated-cancel"
isolated_jobs=2
[[tasks]]
name="alpha"
argv=["/bin/sh","-c","set -e; : >\"$STARTED\"; sleep 8; : >\"$LATE\""]
environment={{ STARTED={a}, LATE={late} }}
timeout_seconds=10
[[tasks]]
name="beta"
argv=["/bin/sh","-c","set -e; : >\"$STARTED\"; sleep 8; : >\"$LATE\""]
environment={{ STARTED={b}, LATE={late} }}
timeout_seconds=10
[[tasks]]
name="join"
needs=["alpha","beta"]
argv=["/bin/sh","-c",": >\"$JOINED\""]
environment={{ JOINED={join} }}
"#
    );
    let f = Fixture::new(&spec);
    let child = f
        .command()
        .args(["pipeline", "run", "pipeline.toml", "--trusted-host"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    struct Guard(std::process::Child);
    impl Drop for Guard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let mut child = Guard(child);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !scratch.path().join("alpha-active").is_file()
        || !scratch.path().join("beta-active").is_file()
    {
        assert!(
            Instant::now() < deadline,
            "isolated tasks did not both launch"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let active = f.store.recent(1).unwrap().remove(0);
    assert_eq!(active.state, "running");
    assert!(f.store.request_cancel(active.id).unwrap());
    let deadline = Instant::now() + Duration::from_secs(5);
    while child.0.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "isolated tasks did not cancel");
        std::thread::sleep(Duration::from_millis(10));
    }
    let stopped = f.store.receipt(active.id).unwrap();
    assert_eq!(stopped.state, "cancelled");
    assert!(stopped.attempts.iter().all(|a| a.state == "cancelled"));
    assert!(!scratch.path().join("late").exists());
    assert!(!scratch.path().join("joined").exists());
}

#[test]
fn per_task_cache_reuses_only_unchanged_declared_inputs_and_exact_dependencies() {
    let f = Fixture::new(
        r#"schema=1
name="cached-isolated-dag"
isolated_jobs=2
[[tasks]]
name="alpha"
argv=["/bin/sh","-c","set -e; test ! -e beta.txt; test ! -e unrelated; cat alpha.txt > alpha.out"]
inputs=["alpha.txt"]
outputs=["alpha.out"]
deterministic_host_cache=true
[[tasks]]
name="beta"
argv=["/bin/sh","-c","set -e; test ! -e alpha.txt; test ! -e unrelated; cat beta.txt > beta.out"]
inputs=["beta.txt"]
outputs=["beta.out"]
deterministic_host_cache=true
[[tasks]]
name="join"
needs=["alpha","beta"]
argv=["/bin/sh","-c","set -e; test ! -e alpha.txt; cat prefix alpha.out beta.out > final"]
inputs=["prefix"]
outputs=["final"]
deterministic_host_cache=true
"#,
    );
    let source = &f.repo.info().root;
    let stage = |entries: &[(&str, &[u8])]| {
        let mut paths = Vec::new();
        for (path, bytes) in entries {
            fs::write(source.join(path), bytes).unwrap();
            paths.push(path.parse().unwrap());
        }
        f.repo.stage_files(paths).unwrap();
        let id = f
            .repo
            .commit_staged(
                &"main".parse().unwrap(),
                Identity {
                    name: b"Fixture".to_vec(),
                    email: b"fixture@example.test".to_vec(),
                    seconds: 37819,
                    offset_minutes: 0,
                },
                b"isolated source fixture".to_vec(),
            )
            .unwrap();
        f.repo
            .pipeline_plan(&Revision::Commit(id), &"pipeline.toml".parse().unwrap())
            .unwrap()
    };
    let get = |plan: &PipelinePlan, label: &str| {
        f.store
            .run_cached_host(plan, label, |path| {
                f.repo
                    .materialize(&Revision::Commit(plan.history), path)
                    .map(|_| ())
            })
            .unwrap()
    };
    let first = stage(&[
        ("alpha.txt", b"A"),
        ("beta.txt", b"B"),
        ("prefix", b"prefix:"),
        ("unrelated", b"x"),
    ]);
    let fresh = get(&first, "local-test-toolchain");
    assert_eq!(fresh.state, "succeeded", "{:?}", fresh.attempts);
    assert!(fresh.full_coverage);
    assert!(fresh.task_replays.is_empty());
    let before = f.store.run_artifacts(fresh.id).unwrap();

    let second = stage(&[("unrelated", b"new unrelated file")]);
    let replay = get(&second, "local-test-toolchain");
    assert_ne!(fresh.history, replay.history);
    assert_eq!(replay.state, "succeeded", "{:?}", replay.attempts);
    assert!(!replay.full_coverage);
    assert_eq!(replay.task_replays.len(), 3);
    let captured = |run: &RunReceipt| f.store.root().join(run.id.to_string()).join("source");
    assert!(captured(&fresh).is_dir());
    assert!(!captured(&replay).exists());
    assert!(
        replay
            .task_replays
            .iter()
            .all(|row| row.producer == fresh.id)
    );
    assert_eq!(before, f.store.run_artifacts(replay.id).unwrap());

    let third = stage(&[("alpha.txt", b"new-A")]);
    let partial = get(&third, "local-test-toolchain");
    assert_eq!(partial.state, "succeeded", "{:?}", partial.attempts);
    assert!(!partial.full_coverage);
    assert_eq!(partial.task_replays.len(), 1);
    assert!(captured(&partial).is_dir());
    assert_eq!(partial.task_replays[0].task, "beta");
    assert_eq!(partial.task_replays[0].producer, fresh.id);
    let joined = f
        .store
        .run_artifacts(partial.id)
        .unwrap()
        .into_iter()
        .find(|(task, _)| task == "join")
        .unwrap()
        .1;
    let output = source.join("partial-proof");
    f.store
        .materialize_artifact(joined.id.parse().unwrap(), &output)
        .unwrap();
    assert_eq!(fs::read(output.join("final")).unwrap(), b"prefix:new-AB");

    let standalone = f
        .store
        .run_trusted_host(&third, |path| {
            f.repo
                .materialize(&Revision::Commit(third.history), path)
                .map(|_| ())
        })
        .unwrap();
    assert_eq!(standalone.state, "succeeded");
    assert!(standalone.full_coverage);
    assert!(standalone.task_replays.is_empty());
    let policy_miss = get(&third, "changed-toolchain-contract");
    assert_eq!(policy_miss.state, "succeeded");
    assert!(policy_miss.full_coverage);
    assert!(policy_miss.task_replays.is_empty());

    let beta = before.iter().find(|(task, _)| task == "beta").unwrap();
    let id = &beta.1.entries[0].blob;
    let blob = f
        .store
        .root()
        .join("artifact-pool/objects")
        .join(&id[..2])
        .join(&id[2..]);
    let original = fs::read(&blob).unwrap();
    let mut altered = original.clone();
    *altered.last_mut().unwrap() ^= 1;
    fs::write(&blob, altered).unwrap();
    let refused = get(&third, "local-test-toolchain");
    fs::write(blob, original).unwrap();
    assert_eq!(refused.state, "failed");
    assert!(!refused.task_replays.iter().any(|task| task.task == "beta"));
    assert_eq!(
        refused
            .attempts
            .iter()
            .find(|a| a.task == "join")
            .unwrap()
            .state,
        "blocked"
    );
}

#[test]
fn protected_proposal_execution_requires_fresh_isolated_tasks() {
    use ravel::project::{ComponentSpec, Project};
    use std::collections::BTreeMap;
    let f = Fixture::new(
        r#"schema=1
name="isolated-project-check"
isolated_jobs=2
[[tasks]]
name="build"
directory="app"
argv=["/bin/sh","-c","cat source > artifact"]
inputs=["source"]
outputs=["artifact"]
deterministic_host_cache=true
"#,
    );
    let tmp = tempfile::tempdir().unwrap();
    let project = Project::initialize(tmp.path(), "protected-isolated").unwrap();
    project
        .add_component(
            &f.repo,
            ComponentSpec {
                name: "app".into(),
                mount: "app".into(),
                role: "source".into(),
                requires: vec![],
            },
        )
        .unwrap();
    let proposal = project
        .prepare_snapshot(&"main".parse().unwrap(), None, &BTreeMap::new())
        .unwrap();
    let operation = proposal.operation.to_string();
    let args = [
        "--json",
        "pipeline",
        "run",
        "pipeline.toml",
        "--proposal",
        &operation,
        "--component",
        "app",
        "--trusted-host",
    ];
    let refused = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(tmp.path())
        .args(args)
        .args(["--host-cache-scope", "trusted-test"])
        .output()
        .unwrap();
    assert!(!refused.status.success());
    let refusal = String::from_utf8_lossy(&refused.stderr);
    assert!(
        refusal.contains("--host-cache-scope") && refusal.contains("--proposal"),
        "{refusal}"
    );
    assert!(!tmp.path().join(".ravel-project/runtime").exists());
    let allowed = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(tmp.path())
        .args(args)
        .output()
        .unwrap();
    assert!(
        allowed.status.success(),
        "{}",
        String::from_utf8_lossy(&allowed.stderr)
    );
    let run: serde_json::Value = serde_json::from_slice(&allowed.stdout).unwrap();
    assert_eq!(run["run"]["history"], proposal.snapshot.id.to_string());
    assert_eq!(run["run"]["full_coverage"], true);
    assert!(run["run"].get("task_replays").is_none());
}

#[test]
fn focused_isolated_graph_overlaps_only_selected_workers_and_keeps_exact_artifact_edges() {
    let markers = tempfile::tempdir().unwrap();
    let quote = |name| serde_json::to_string(markers.path().join(name).to_str().unwrap()).unwrap();
    let a = quote("alpha");
    let b = quote("beta");
    let excluded = quote("excluded");
    let spec = format!(
        r#"
schema=1
name='scoped-focus'
isolated_jobs=2
[[tasks]]
name='alpha'
argv=["/bin/sh","-c","set -e; test \"$(cat source)\" = revised; echo alpha > source; : >\"$MINE\"; while [ ! -f \"$PEER\" ]; do sleep .01; done; cat source > a.out"]
environment={{MINE={a},PEER={b}}}
inputs=['source']
outputs=['a.out']
timeout_seconds=5
[[tasks]]
name='beta'
argv=["/bin/sh","-c","set -e; test \"$(cat source)\" = revised; echo beta > source; : >\"$MINE\"; while [ ! -f \"$PEER\" ]; do sleep .01; done; cat source > b.out"]
environment={{MINE={b},PEER={a}}}
inputs=['source']
outputs=['b.out']
timeout_seconds=5
[[tasks]]
name='combine'
needs=['alpha','beta']
inputs=['combine-config']
outputs=['result']
argv=["/bin/sh","-c","set -e; test \"$(cat source)\" = revised; cat a.out b.out > result"]
[[tasks]]
name='unrelated'
inputs=['unused']
argv=["/bin/sh","-c","touch \"$MINE\""]
environment={{MINE={excluded}}}
"#
    );
    let f = Fixture::new(&spec);
    fs::write(f.repo.info().root.join("source"), b"revised").unwrap();
    f.repo.stage_files(vec!["source".parse().unwrap()]).unwrap();
    let end = f
        .repo
        .commit_staged(
            &"main".parse().unwrap(),
            Identity {
                name: b"Fixture".to_vec(),
                email: b"fixture@example.test".to_vec(),
                seconds: 5,
                offset_minutes: 0,
            },
            b"literal impacted source".to_vec(),
        )
        .unwrap();
    let result = f
        .command()
        .args([
            "pipeline",
            "run",
            "pipeline.toml",
            "--trusted-host",
            "--from",
            &end.to_string(),
            "--focus-from",
            &f.plan.history.to_string(),
        ])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let result: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    let id = result["run"]["id"].as_str().unwrap().parse().unwrap();
    let receipt = f.store.receipt(id).unwrap();
    assert!(!receipt.full_coverage);
    assert_eq!(
        receipt
            .attempts
            .iter()
            .filter(|a| a.state == "succeeded")
            .count(),
        3
    );
    assert_eq!(
        receipt
            .attempts
            .iter()
            .find(|a| a.task == "unrelated")
            .unwrap()
            .state,
        "skipped"
    );
    assert!(markers.path().join("alpha").is_file());
    assert!(markers.path().join("beta").is_file());
    assert!(!markers.path().join("excluded").exists());
    let results = f.store.run_artifacts(id).unwrap();
    let joined = results
        .iter()
        .find(|(task, _)| task == "combine")
        .unwrap()
        .1
        .id
        .parse()
        .unwrap();
    let outside = markers.path().join("verified-output");
    f.store.materialize_artifact(joined, &outside).unwrap();
    assert_eq!(fs::read(outside.join("result")).unwrap(), b"alpha\nbeta\n");
    assert_eq!(
        fs::read(f.repo.info().root.join("source")).unwrap(),
        b"revised"
    );

    let empty = f
        .command()
        .args([
            "pipeline",
            "run",
            "pipeline.toml",
            "--trusted-host",
            "--from",
            &end.to_string(),
            "--focus-from",
            &end.to_string(),
        ])
        .output()
        .unwrap();
    assert!(
        empty.status.success(),
        "{}",
        String::from_utf8_lossy(&empty.stderr)
    );
    let empty: serde_json::Value = serde_json::from_slice(&empty.stdout).unwrap();
    let id = empty["run"]["id"].as_str().unwrap();
    let receipt = f.store.receipt(id.parse().unwrap()).unwrap();
    assert!(!receipt.full_coverage);
    assert!(receipt.attempts.iter().all(|a| a.state == "skipped"));
    assert!(!f.store.root().join(id).join("source").exists());

    let path = "pipeline.toml".parse().unwrap();
    let plan = f.repo.pipeline_plan(&Revision::Commit(end), &path).unwrap();
    let mut invalid = f
        .repo
        .pipeline_impact(
            &Revision::Commit(end),
            &Revision::Commit(f.plan.history),
            &path,
        )
        .unwrap();
    invalid
        .tasks
        .iter_mut()
        .find(|r| r.name == "alpha")
        .unwrap()
        .selected = false;
    assert!(
        invalid
            .tasks
            .iter()
            .any(|r| r.name == "combine" && r.selected)
    );
    let count = f.store.recent(10).unwrap().len();
    let result = f.store.run_focused(&plan, &invalid, false, |_| {
        panic!("invalid scope materialized source")
    });
    assert!(result.is_err());
    assert_eq!(f.store.recent(10).unwrap().len(), count);
}

#[test]
fn isolated_cache_can_reuse_fresh_success_from_a_terminal_failed_sibling_run() {
    let f = Fixture::new(
        r#"schema=1
name="recover-sibling"
isolated_jobs=2
[[tasks]]
name="alpha"
argv=["/bin/sh","-ec","cat data > alpha.out"]
inputs=["data"]
outputs=["alpha.out"]
deterministic_host_cache=true
[[tasks]]
name="gate"
argv=["/bin/sh","-ec","grep -qx pass gate.txt"]
inputs=["gate.txt"]
"#,
    );
    let source = &f.repo.info().root;
    let commit_source = |stage: &[&str]| {
        f.repo
            .stage_files(stage.iter().map(|path| path.parse().unwrap()).collect())
            .unwrap();
        let revision = f
            .repo
            .commit_staged(
                &"main".parse().unwrap(),
                Identity {
                    name: b"Fixture".to_vec(),
                    email: b"fixture@example.test".to_vec(),
                    seconds: 2468,
                    offset_minutes: 0,
                },
                b"fix independent local gate".to_vec(),
            )
            .unwrap();
        f.repo
            .pipeline_plan(
                &Revision::Commit(revision),
                &"pipeline.toml".parse().unwrap(),
            )
            .unwrap()
    };
    let execute = |plan: &PipelinePlan| {
        f.store
            .run_cached_host(plan, "sibling-control", |into| {
                f.repo
                    .materialize(&Revision::Commit(plan.history), into)
                    .map(|_| ())
            })
            .unwrap()
    };
    fs::write(source.join("data"), b"unchanged verified output\n").unwrap();
    fs::write(source.join("gate.txt"), b"fail\n").unwrap();
    let first = execute(&commit_source(&["data", "gate.txt"]));
    assert_eq!(first.state, "failed");
    assert!(first.task_replays.is_empty());
    let first_output = f.store.run_artifacts(first.id).unwrap();
    assert_eq!(first_output.len(), 1);
    assert_eq!(first_output[0].0, "alpha");

    fs::write(source.join("gate.txt"), b"pass\n").unwrap();
    let second = execute(&commit_source(&["gate.txt"]));
    assert_eq!(second.state, "succeeded");
    assert!(!second.full_coverage);
    assert_eq!(second.task_replays.len(), 1);
    assert_eq!(second.task_replays[0].task, "alpha");
    assert_eq!(second.task_replays[0].producer, first.id);
    assert_eq!(f.store.run_artifacts(second.id).unwrap(), first_output);
}

#[test]
fn recorded_cache_basis_distinguishes_inputs_from_an_exact_executable_change() {
    use std::os::unix::fs::PermissionsExt;
    let tools = tempfile::tempdir().unwrap();
    let executable = tools.path().join("produce");
    fs::write(&executable, "#!/bin/sh\ncat source > result\n").unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let f = Fixture::new(&format!(
        "schema=1\nname='basis'\nisolated_jobs=2\n[[tasks]]\nname='build'\nargv=[{:?}]\ninputs=['source']\noutputs=['result']\ndeterministic_host_cache=true\n",
        executable.to_str().unwrap(),
    ));
    let repo = &f.repo;
    let root = &repo.info().root;
    let store = RunStore::open(&root.join(".ravel"), false)
        .unwrap()
        .with_isolated_cache_observations();
    let run = |plan: &PipelinePlan| {
        store
            .run_cached_host(plan, "cache-basis-test", |path| {
                repo.materialize(&Revision::Commit(plan.history), path)
                    .map(|_| ())
            })
            .unwrap()
    };
    let first = run(&f.plan);
    assert!(first.full_coverage);
    fs::write(root.join("source"), b"new pinned input").unwrap();
    repo.stage_files(vec!["source".parse().unwrap()]).unwrap();
    let id = repo
        .commit_staged(
            &"main".parse().unwrap(),
            Identity {
                name: b"Fixture".to_vec(),
                email: b"fixture@example.test".to_vec(),
                seconds: 9235,
                offset_minutes: 0,
            },
            b"change only source".to_vec(),
        )
        .unwrap();
    let plan = repo
        .pipeline_plan(&Revision::Commit(id), &"pipeline.toml".parse().unwrap())
        .unwrap();
    let second = run(&plan);
    assert!(second.full_coverage);
    let compared = |previous: &RunReceipt, current: &RunReceipt| {
        let out = f
            .command()
            .args([
                "pipeline",
                "cache-report",
                &current.id.to_string(),
                "--against",
                &previous.id.to_string(),
            ])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(
            json["isolated_cache"]["compared_to"],
            previous.id.to_string()
        );
        let miss = &json["isolated_cache"]["misses"][0];
        assert_eq!(miss["reason"], "no_matching_evidence");
        miss["changed_basis"].clone()
    };
    assert_eq!(compared(&first, &second), serde_json::json!(["inputs"]));
    fs::write(
        &executable,
        "#!/bin/sh\n# only the executable bytes changed\ncat source > result\n",
    )
    .unwrap();
    let third = run(&plan);
    assert!(third.full_coverage);
    assert_eq!(compared(&second, &third), serde_json::json!(["executable"]));
    let before = store.run_artifacts(second.id).unwrap()[0].1.id.clone();
    let after = store.run_artifacts(third.id).unwrap()[0].1.id.clone();
    assert_eq!(before, after);
    let replay = run(&plan);
    assert!(!replay.full_coverage);
    assert_eq!(replay.task_replays[0].producer, third.id);
}

#[test]
fn isolated_checkout_budget_covers_source_bytes_and_dependency_directories() {
    let definition = |entries, bytes| {
        format!(
            r#"schema=1
name="budgeted-dag"
isolated_jobs=2
[isolated_checkout]
entries={entries}
bytes={bytes}
[[tasks]]
name="producer"
argv=["/bin/sh","-c","mkdir -p new/nested && cp source new/nested/body"]
outputs=["new/nested/body"]
[[tasks]]
name="consumer"
needs=["producer"]
argv=["/bin/sh","-c","cmp source new/nested/body && cp new/nested/body actual"]
outputs=["actual"]
"#
        )
    };
    let narrow = Fixture::new(&definition(4, 4096));
    let admitted = Fixture::new(&definition(5, 4096));
    let input_too_large = Fixture::new(&definition(5, 1));
    assert_ne!(narrow.plan.pipeline, admitted.plan.pipeline);
    let budget = admitted.plan.definition.isolated_checkout.unwrap();
    assert_eq!(budget.entries, 5);
    assert_eq!(budget.bytes, 4096);
    let roundtrip = admitted.plan.definition.canonical().unwrap();
    assert_eq!(
        Pipeline::parse(&roundtrip).unwrap().identity().unwrap(),
        admitted.plan.pipeline
    );
    let failure = narrow.run();
    assert_eq!(failure.state, "failed");
    let consumer = failure
        .attempts
        .iter()
        .find(|a| a.task == "consumer")
        .unwrap();
    assert_eq!(consumer.state, "failed");
    assert!(
        consumer
            .reason
            .as_deref()
            .is_some_and(|reason| reason.contains("checkout entry limit"))
    );
    assert_eq!(narrow.store.run_artifacts(failure.id).unwrap().len(), 1);
    let failure = input_too_large.run();
    assert_eq!(failure.state, "failed");
    assert!(failure.attempts.iter().any(|a| {
        a.task == "producer"
            && a.reason
                .as_deref()
                .is_some_and(|reason| reason.contains("checkout byte limit"))
    }));
    assert!(
        input_too_large
            .store
            .run_artifacts(failure.id)
            .unwrap()
            .is_empty()
    );
    let success = admitted.run();
    assert_eq!(success.state, "succeeded", "{:?}", success.attempts);
    let artifacts = admitted.store.run_artifacts(success.id).unwrap();
    let artifact = artifacts
        .iter()
        .find(|(task, _)| task == "consumer")
        .unwrap();
    let output = admitted.repo.info().root.join("checked");
    admitted
        .store
        .materialize_artifact(artifact.1.id.parse().unwrap(), &output)
        .unwrap();
    assert_eq!(fs::read(output.join("actual")).unwrap(), b"pinned source");
    assert!(Pipeline::parse(&definition(0, 4096)).is_err());
    assert!(Pipeline::parse(&definition(5, 4096).replace("isolated_jobs=2\n", "")).is_err());
}

#[test]
fn native_task_program_variants_preserve_plan_identity_and_record_actual_host_selection() {
    let plan = r#"schema=1
name="native-programs"
isolated_jobs=2
[[tasks]]
name="show"
argv=["/bin/false"]
argv_by_platform.linux=["/bin/sh","-ec","printf linux > artifact"]
argv_by_platform.macos=["/bin/sh","-ec","printf macos > artifact"]
outputs=["artifact"]
"#;
    if !matches!(std::env::consts::OS, "linux" | "macos") {
        return;
    }
    let fixture = Fixture::new(plan);
    let alternative = Pipeline::parse(&plan.replace("printf macos", "printf darwin")).unwrap();
    assert_ne!(fixture.plan.pipeline, alternative.identity().unwrap());
    assert_eq!(
        fixture.plan.definition,
        Pipeline::parse(&fixture.plan.definition.canonical().unwrap()).unwrap()
    );
    assert!(
        Pipeline::parse(&plan.replace("argv_by_platform.macos", "argv_by_platform.unknown"))
            .is_err()
    );
    assert!(
        Pipeline::parse(&plan.replace(
            "outputs",
            "deterministic_host_cache=true\ninputs=['source']\noutputs"
        ))
        .is_err()
    );
    assert!(Pipeline::parse(&plan.replace("outputs",
        "image='registry.test/example@sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'\noutputs")).is_err());
    let run = fixture.run();
    assert_eq!(run.state, "succeeded");
    assert!(run.full_coverage);
    assert_eq!(run.pipeline, fixture.plan.pipeline.to_string());
    let proof = run.native_programs.unwrap();
    assert_eq!(proof.os, std::env::consts::OS);
    assert_eq!(proof.arch, std::env::consts::ARCH);
    assert_eq!(proof.program_set.len(), 64);
    let path = fixture.repo.info().root.join("verified");
    let receipts = fixture.store.run_artifacts(run.id).unwrap();
    fixture
        .store
        .materialize_artifact(receipts[0].1.id.parse().unwrap(), &path)
        .unwrap();
    assert_eq!(
        fs::read(path.join("artifact")).unwrap(),
        std::env::consts::OS.as_bytes()
    );
}
