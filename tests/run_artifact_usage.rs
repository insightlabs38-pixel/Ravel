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

#[cfg(target_os = "linux")]
#[test]
fn wide_output_capture_retains_files_without_exhausting_directory_handles() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("repo");
    fs::create_dir(&root).unwrap();
    run(&root, &["init"]);

    let paths: Vec<_> = (0..128).map(|i| format!("tree-{i:03}/file.txt")).collect();
    let mut pipeline =
        String::from("schema=1\nname='wide-output'\nisolated_jobs=2\n[[tasks]]\nname='produce'\n");
    let body = concat!(
        r#"i=0; while [ "$i" -lt 128 ]; do "#,
        r#"d=$(printf tree-%03d "$i"); mkdir "$d"; "#,
        r#"printf 'output-%03d' "$i" > "$d/file.txt"; i=$((i + 1)); done"#,
    );
    pipeline.push_str(&format!(
        "argv={}\noutputs={}\n",
        serde_json::to_string(&["/bin/sh", "-ec", body]).unwrap(),
        serde_json::to_string(&paths).unwrap(),
    ));
    fs::write(root.join("wide.toml"), pipeline).unwrap();
    run(&root, &["add", "wide.toml"]);
    run(
        &root,
        &[
            "commit",
            "-m",
            "wide output fixture",
            "--author-name",
            "Fixture",
            "--author-email",
            "fixture@example.test",
        ],
    );

    let out = Command::new("/bin/sh")
        .args(["-ec", r#"ulimit -n 192; exec "$@""#, "ravel-fd-test"])
        .arg(env!("CARGO_BIN_EXE_ravel"))
        .args(["--json", "--at"])
        .arg(&root)
        .args(["pipeline", "run", "wide.toml", "--trusted-host"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let receipt: Value = serde_json::from_slice(&out.stdout).unwrap();
    let id = receipt["run"]["id"].as_str().unwrap();
    let report = run(&root, &["pipeline", "artifacts", id]);
    let artifact = &report["artifacts"][0]["artifact"];
    let entries = artifact["entries"].as_array().unwrap();
    assert_eq!(entries.len(), paths.len());
    for (entry, path) in entries.iter().zip(&paths) {
        assert_eq!(entry["path"], *path);
    }

    let into = temp.path().join("export");
    run(
        &root,
        &[
            "pipeline",
            "export-artifact",
            artifact["id"].as_str().unwrap(),
            "--into",
            into.to_str().unwrap(),
        ],
    );
    for (i, path) in paths.iter().enumerate() {
        assert_eq!(
            fs::read_to_string(into.join(path)).unwrap(),
            format!("output-{i:03}")
        );
    }
}
