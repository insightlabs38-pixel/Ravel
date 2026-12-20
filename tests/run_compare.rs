#![cfg(unix)]
use ravel::{format::Identity, repository::Repository, run_store::RunStore, selector::Revision};
use std::{fs, process::Command};

#[test]
fn compares_actual_output_receipts_without_reading_payloads_or_starting_runs() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let repo = Repository::initialize(root).unwrap();
    let store = RunStore::open(&root.join(".ravel"), true).unwrap();
    let branch = "main".parse().unwrap();
    let author = Identity {
        name: b"A".to_vec(),
        email: b"a@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let spec = "schema=1\nname='page'\n[[tasks]]\nname='build'\nargv=['cp','body','index.html']\noutputs=['index.html']\n[[tasks]]\nname='check'\nargv=['true']\n";
    fs::write(root.join("pipeline.toml"), spec).unwrap();
    let run = |bytes: &[u8]| {
        fs::write(root.join("body"), bytes).unwrap();
        repo.stage_files(vec![
            "pipeline.toml".parse().unwrap(),
            "body".parse().unwrap(),
        ])
        .unwrap();
        let id = repo
            .commit_staged(&branch, author.clone(), bytes.to_vec())
            .unwrap();
        let revision = Revision::Commit(id);
        let plan = repo
            .pipeline_plan(&revision, &"pipeline.toml".parse().unwrap())
            .unwrap();
        let run = store
            .run_trusted_host(&plan, |into| repo.materialize(&revision, into).map(|_| ()))
            .unwrap();
        assert_eq!(run.state, "succeeded");
        assert!(run.full_coverage);
        run.id
    };
    let before = run(b"first");
    let after = run(b"second");
    let first = store.run_artifacts(before).unwrap()[0].1.id.to_string();
    let second = store.run_artifacts(after).unwrap()[0].1.id.to_string();
    assert_ne!(first, second);
    // Removing bodies only in this disposable fixture distinguishes metadata
    // comparison from deep artifact verification.
    let bodies = store.root().join("artifact-pool");
    assert!(bodies.is_dir());
    fs::rename(&bodies, store.root().join("artifact-pool.unreachable")).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .current_dir(root)
        .args([
            "--json",
            "pipeline",
            "compare",
            &before.to_string(),
            &after.to_string(),
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let report = &value["comparison"];
    assert_eq!(report["same_history"], false);
    assert_eq!(report["same_content"], false);
    assert_eq!(report["same_configuration"], true);
    assert_eq!(report["unchanged_attempts"], 1);
    assert_eq!(report["changed_attempts"].as_array().unwrap().len(), 1);
    assert_eq!(report["changed_attempts"][0]["task"], "build");
    assert_eq!(
        report["changed_attempts"][0]["before"]["recorded_artifact"],
        first
    );
    assert_eq!(
        report["changed_attempts"][0]["after"]["recorded_artifact"],
        second
    );
    assert_eq!(store.recent(100).unwrap().len(), 2);
    assert!(!bodies.exists());
}
