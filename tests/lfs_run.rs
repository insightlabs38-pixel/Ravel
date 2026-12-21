#![cfg(any(target_os = "linux", target_os = "macos"))]

use ravel::{format::Identity, repository::Repository, run_store::RunStore};
use std::{fs, process::Command};

#[test]
fn pinned_lfs_run_hydrates_only_named_paths_and_never_grants_full_coverage() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("repository");
    fs::create_dir(&root).unwrap();
    let repo = Repository::initialize(&root).unwrap();
    let oid = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    let pointer = format!("version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize 3\n");
    for name in ["selected.bin", "also-a-pointer.bin"] {
        fs::write(root.join(name), &pointer).unwrap();
    }
    fs::write(root.join("ordinary.txt"), b"pinned\n").unwrap();
    fs::write(root.join("build.toml"), r#"schema=1
name="lfs"
isolated_jobs=2
[[tasks]]
name="prepare"
argv=["/bin/sh","-ec","test \"$(cat selected.bin)\" = abc; grep -q '^version ' also-a-pointer.bin; cmp ordinary.txt - <<'END'\npinned\nEND\ncp selected.bin part"]
outputs=["part"]
[[tasks]]
name="assemble"
needs=["prepare"]
argv=["/bin/sh","-ec","cat part ordinary.txt > result"]
outputs=["result"]
"#).unwrap();
    repo.stage_files(
        [
            "selected.bin",
            "also-a-pointer.bin",
            "ordinary.txt",
            "build.toml",
        ]
        .into_iter()
        .map(|name| name.parse().unwrap())
        .collect(),
    )
    .unwrap();
    let pin = repo
        .commit_staged(
            &"main".parse().unwrap(),
            Identity {
                name: b"Tester".to_vec(),
                email: b"t@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            b"exact input".to_vec(),
        )
        .unwrap();
    fs::write(root.join("ordinary.txt"), b"uncommitted\n").unwrap();

    let donor = temp.path().join("only-local");
    let part = donor.join("ba/78");
    fs::create_dir_all(&part).unwrap();
    let body = part.join(oid);
    fs::write(&body, b"abc").unwrap();
    let run = |byte_budget: u64, trust: bool| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ravel"));
        command
            .arg("--at")
            .arg(&root)
            .args([
                "--json",
                "pipeline",
                "run-lfs",
                "build.toml",
                "--from",
                &pin.to_string(),
            ])
            .arg("--lfs-objects")
            .arg(&donor)
            .args([
                "--hydrate",
                "selected.bin",
                "--lfs-byte-budget",
                &byte_budget.to_string(),
            ]);
        if trust {
            command.arg("--trusted-host");
        }
        command.output().unwrap()
    };
    assert!(!run(3, false).status.success());
    assert!(!run(2, true).status.success());
    assert!(!root.join(".ravel/runtime").exists());

    let launched = run(3, true);
    assert!(launched.status.success(), "{launched:?}");
    let receipt: serde_json::Value = serde_json::from_slice(&launched.stdout).unwrap();
    let receipt = &receipt["run"];
    assert_eq!(receipt["history"], pin.to_string());
    assert_eq!(receipt["state"], "succeeded");
    assert_eq!(receipt["full_coverage"], false);
    let scope = &receipt["impact"]["lfs_inputs"];
    assert_eq!(scope["bytes"], 3);
    assert_eq!(scope["paths"][0]["path"], "selected.bin");
    assert_eq!(scope["paths"][0]["sha256"], oid);
    assert_eq!(scope["paths"].as_array().unwrap().len(), 1);
    assert_eq!(scope["identity"].as_str().unwrap().len(), 64);
    assert_eq!(
        fs::read_to_string(root.join("selected.bin")).unwrap(),
        pointer
    );
    assert_eq!(
        fs::read(root.join("ordinary.txt")).unwrap(),
        b"uncommitted\n"
    );

    let store = RunStore::open_read_only(&root.join(".ravel")).unwrap();
    let artifacts = store
        .run_artifacts(receipt["id"].as_str().unwrap().parse().unwrap())
        .unwrap();
    let artifact = artifacts
        .iter()
        .find(|(task, _)| task == "assemble")
        .unwrap();
    let result = temp.path().join("checked-result");
    store
        .materialize_artifact(artifact.1.id.parse().unwrap(), &result)
        .unwrap();
    assert_eq!(fs::read(result.join("result")).unwrap(), b"abcpinned\n");

    fs::write(body, b"xyz").unwrap();
    let refused = run(3, true);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("differs from its exact pointer"));
    assert_eq!(store.recent(10).unwrap().len(), 1);
}
