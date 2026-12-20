#![cfg(any(unix, all(windows, feature = "windows-host")))]

use ravel::{format::Identity, pipeline::Pipeline, repository::Repository, run_store::RunStore};
use std::{fs, path::Path, process::Command};

const HEADER: &str = "schema=1\nname='weighted-validator'\n";
const TASK: &str = "[[tasks]]\nname='work'\nargv=['placeholder']\n";

#[test]
fn weighted_admission_is_canonical_and_refuses_nonisolated_or_impossible_workers() {
    let source = format!("{HEADER}isolated_jobs=3\nresource_capacity=2\n{TASK}resource_weight=2\n");
    let plan = Pipeline::parse(&source).unwrap();
    let canonical = plan.canonical().unwrap();
    assert_eq!(Pipeline::parse(&canonical).unwrap(), plan);
    let old = Pipeline::parse(&format!("{HEADER}isolated_jobs=3\n{TASK}")).unwrap();
    assert_ne!(plan.identity().unwrap(), old.identity().unwrap());
    assert_ne!(
        plan.identity().unwrap(),
        Pipeline::parse(&source.replace("resource_weight=2", "resource_weight=1"))
            .unwrap()
            .identity()
            .unwrap()
    );
    for bad in [
        source.replace("isolated_jobs=3\n", ""),
        source.replace("resource_capacity=2\n", ""),
        source.replace("resource_weight=2", "resource_weight=0"),
        source.replace("resource_weight=2", "resource_weight=3"),
        source.replace("resource_capacity=2", "resource_capacity=0"),
    ] {
        assert!(Pipeline::parse(&bad).is_err(), "{bad}");
    }
}

#[test]
fn weighted_dag_backfills_light_work_and_waits_for_heavy_capacity() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("repo");
    let state = temp.path().join("coordination");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&state).unwrap();
    let exe = temp.path().join("weighted fixture.exe");
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/windows-pipeline-task.rs");
    let output = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
        .args(["--edition", "2024", "--crate-name", "weighted_fixture"])
        .arg(fixture)
        .arg("-o")
        .arg(&exe)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let exe = toml::Value::String(exe.to_str().unwrap().into());
    let marker = toml::Value::String(state.to_str().unwrap().into());
    let def = format!(
        "{HEADER}isolated_jobs=3\nresource_capacity=3\n\
        [[tasks]]\nname='a-heavy'\nresource_weight=2\nargv=[{exe},'weighted','a']\noutputs=['a.part']\n[tasks.environment]\nRAVEL_WEIGHTED_STATE={marker}\n\
        [[tasks]]\nname='b-heavy'\nresource_weight=2\nargv=[{exe},'weighted','b']\noutputs=['b.part']\n[tasks.environment]\nRAVEL_WEIGHTED_STATE={marker}\n\
        [[tasks]]\nname='c-light'\nargv=[{exe},'weighted','light']\noutputs=['c.part']\n[tasks.environment]\nRAVEL_WEIGHTED_STATE={marker}\n\
        [[tasks]]\nname='join'\nneeds=['a-heavy','b-heavy','c-light']\nargv=[{exe},'weighted','join']\noutputs=['result.txt']\n[tasks.environment]\nRAVEL_WEIGHTED_STATE={marker}\n"
    );
    let repo = Repository::initialize(&root).unwrap();
    fs::write(root.join("pipeline.toml"), def).unwrap();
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
        b"weighted fixture".to_vec(),
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(&root)
        .args([
            "--json",
            "pipeline",
            "run",
            "pipeline.toml",
            "--trusted-host",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}; {}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["run"]["full_coverage"], true);
    let id = report["run"]["id"].as_str().unwrap().parse().unwrap();
    let store = RunStore::open_read_only(&root.join(".ravel")).unwrap();
    let joined = store
        .run_artifacts(id)
        .unwrap()
        .into_iter()
        .find(|(task, _)| task == "join")
        .unwrap()
        .1;
    let into = temp.path().join("export");
    store
        .materialize_artifact(joined.id.parse().unwrap(), &into)
        .unwrap();
    assert_eq!(fs::read(into.join("result.txt")).unwrap(), b"abc");
    assert!(!root.join("a.part").exists());
}
