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
