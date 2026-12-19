#![cfg(unix)]

use serde_json::Value;
use std::{collections::BTreeMap, fs, os::unix::fs::MetadataExt, path::Path, process::Command};

fn run(root: &Path, args: &[&str]) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--json")
        .arg("--at")
        .arg(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn native_run_artifact_footprint_counts_each_named_payload_once_and_never_follows_links() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("repo");
    fs::create_dir(&root).unwrap();
    run(&root, &["init"]);
    fs::write(
        root.join("pipeline.toml"),
        r#"
schema=1
name='observed-file-footprint'
[[tasks]]
name='alpha'
argv=['/bin/sh','-c','printf same > left']
outputs=['left']
[[tasks]]
name='beta'
argv=['/bin/sh','-c','printf same > right']
outputs=['right']
[[tasks]]
name='gamma'
argv=['/bin/sh','-c','printf another > unique']
outputs=['unique']
"#,
    )
    .unwrap();
    run(&root, &["add", "pipeline.toml"]);
    run(
        &root,
        &[
            "commit",
            "-m",
            "observed outputs",
            "--author-name",
            "Fixture",
            "--author-email",
            "fixture@example.test",
        ],
    );
    let receipt = run(
        &root,
        &["pipeline", "run", "pipeline.toml", "--trusted-host"],
    );
    assert_eq!(receipt["run"]["state"], "succeeded");
    let id = receipt["run"]["id"].as_str().unwrap();
    let old = run(&root, &["pipeline", "artifacts", id]);
    assert!(!old.as_object().unwrap().contains_key("usage"));
    let report = run(&root, &["pipeline", "artifacts", id, "--usage"]);
    assert_eq!(old["artifacts"], report["artifacts"]);
    let counter = &report["usage"];
    assert_eq!(counter["artifact_links"], 3);
    assert_eq!(counter["output_paths"], 3);
    assert_eq!(counter["logical_output_bytes"], 15);
    assert_eq!(counter["distinct_payloads"], 2);
    assert_eq!(counter["unique_payload_bytes"], 11);
    assert_eq!(counter["observed_files"], 2);
    assert_eq!(counter["unavailable_files"], 0);
    let blobs: BTreeMap<_, _> = old["artifacts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            let entry = &row["artifact"]["entries"][0];
            let blob = entry["blob"].as_str().unwrap();
            let path = root
                .join(".ravel/runtime/artifact-pool/objects")
                .join(&blob[..2])
                .join(&blob[2..]);
            (entry["bytes"].as_u64().unwrap(), path)
        })
        .collect();
    assert_eq!(blobs.len(), 2);
    let measured: Vec<_> = blobs
        .values()
        .map(|path| fs::metadata(path).unwrap())
        .collect();
    assert_eq!(
        counter["observed_file_bytes"],
        measured.iter().map(fs::Metadata::len).sum::<u64>()
    );
    assert_eq!(
        counter["allocated_file_bytes"],
        measured.iter().map(|m| m.blocks() * 512).sum::<u64>()
    );

    let duplicate = &blobs[&4];
    let relocated = temp.path().join("external-record");
    fs::rename(duplicate, &relocated).unwrap();
    std::os::unix::fs::symlink(&relocated, duplicate).unwrap();
    let after = run(&root, &["pipeline", "artifacts", id, "--usage"]);
    assert_eq!(after["artifacts"], old["artifacts"]);
    assert_eq!(after["usage"]["logical_output_bytes"], 15);
    assert_eq!(after["usage"]["unique_payload_bytes"], 11);
    assert_eq!(after["usage"]["observed_files"], 1);
    assert_eq!(after["usage"]["unavailable_files"], 1);
    assert_eq!(
        after["usage"]["observed_file_bytes"],
        fs::metadata(&blobs[&7]).unwrap().len()
    );
    assert!(after["usage"]["allocated_file_bytes"].is_null());
    assert!(fs::symlink_metadata(duplicate).unwrap().is_symlink());
    assert!(relocated.is_file());
}
