#![cfg(any(target_os = "linux", target_os = "macos", windows))]
use ravel::{
    format::Identity,
    project::{ComponentSpec, Project},
    repository::Repository,
};
use serde_json::Value;
use std::{collections::BTreeMap, fs, path::Path, process::Command};

fn invoke(root: &Path, words: &[&str], expected: bool) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .current_dir(root)
        .arg("--json")
        .args(words)
        .output()
        .unwrap();
    assert_eq!(
        output.status.success(),
        expected,
        "{words:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    if expected {
        serde_json::from_slice(&output.stdout).unwrap()
    } else {
        Value::Null
    }
}

#[test]
fn framed_paths_and_canonical_rebuild_work_with_no_original_project() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let project_root = root.join("project");
    fs::create_dir(&project_root).unwrap();
    let project = Project::initialize(&project_root, "offline-framed").unwrap();
    let branch = "main".parse().unwrap();
    let left = vec![73u8; (5 << 20) + 11];
    let right = b"two distinct owner histories";
    for (name, bytes) in [("engine", left.as_slice()), ("docs", right.as_slice())] {
        let path = root.join(name);
        fs::create_dir(&path).unwrap();
        let repo = Repository::initialize(&path).unwrap();
        fs::write(path.join("file"), bytes).unwrap();
        repo.stage_files(vec!["file".parse().unwrap()]).unwrap();
        repo.commit_staged(
            &branch,
            Identity {
                name: b"Fixture".to_vec(),
                email: b"fixture@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            b"exact pinned fixture".to_vec(),
        )
        .unwrap();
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
    let intent = project
        .prepare_snapshot(&branch, None, &BTreeMap::new())
        .unwrap();
    let snapshot = project
        .resume_snapshot(intent.operation)
        .unwrap()
        .id
        .to_string();
    let owner = project.info().id.to_string();
    drop(project);
    let raw = root.join("native");
    invoke(
        &project_root,
        &["project", "bundle-refs", "--into", raw.to_str().unwrap()],
        true,
    );
    let later = Project::open(&project_root).unwrap();
    let component = Repository::open(&root.join("docs")).unwrap();
    fs::write(root.join("docs/file"), b"independent later document").unwrap();
    component
        .stage_files(vec!["file".parse().unwrap()])
        .unwrap();
    component
        .commit_staged(
            &branch,
            Identity {
                name: b"Fixture".to_vec(),
                email: b"fixture@example.test".to_vec(),
                seconds: 2,
                offset_minutes: 0,
            },
            b"new companion commit".to_vec(),
        )
        .unwrap();
    let next = later
        .prepare_snapshot(
            &branch,
            Some(snapshot.parse().unwrap()),
            &BTreeMap::from([("docs".into(), ravel::selector::Revision::Current)]),
        )
        .unwrap();
    let next = later
        .resume_snapshot(next.operation)
        .unwrap()
        .id
        .to_string();
    drop(component);
    drop(later);
    let next_raw = root.join("later-native");
    invoke(
        &project_root,
        &[
            "project",
            "bundle-refs",
            "--into",
            next_raw.to_str().unwrap(),
        ],
        true,
    );
    for name in ["engine", "docs", "project"] {
        fs::rename(root.join(name), root.join(format!("offline-{name}"))).unwrap();
    }
    let ordinary = ["project", "frame-bundle", "native", "--into", "framed"];
    invoke(root, &ordinary, true);
    let info = invoke(root, &["project", "inspect-bundle", "framed"], true);
    assert_eq!(info["project_archive_inspection"]["family_framed"], true);
    assert_eq!(
        info["project_archive_inspection"]["payload_verified"],
        false
    );
    assert_eq!(info["project_archive_inspection"]["snapshot"], snapshot);
    let full = invoke(root, &["project", "check-bundle", "framed"], true);
    assert_eq!(
        full["project_archive_stream_check"]["archive"]["snapshot"],
        snapshot
    );
    invoke(
        root,
        &["project", "verify-bundle-refs", "framed", "--packed"],
        true,
    );
    invoke(
        root,
        &[
            "project",
            "restore-refs",
            "framed",
            "--packed",
            "--into",
            "framed-restore",
        ],
        true,
    );
    let checked = invoke(
        &root.join("framed-restore"),
        &["project", "doctor", "main", "--deep"],
        true,
    );
    assert_eq!(checked["verification"]["snapshot"], snapshot);
    invoke(
        root,
        &[
            "project",
            "bundle-delta",
            "framed",
            "later-native",
            "--into",
            "increment",
        ],
        true,
    );
    invoke(
        root,
        &[
            "project",
            "restore-refs",
            "increment",
            "--base",
            "framed",
            "--packed",
            "--into",
            "increment-restore",
        ],
        true,
    );
    let checked = invoke(
        &root.join("increment-restore"),
        &["project", "doctor", "main", "--deep"],
        true,
    );
    assert_eq!(checked["verification"]["snapshot"], next);
    let original = fs::read(root.join("framed")).unwrap();
    invoke(root, &ordinary, false);
    assert_eq!(fs::read(root.join("framed")).unwrap(), original);
    invoke(
        root,
        &["project", "unframe-bundle", "framed", "--into", "rebuilt"],
        true,
    );
    assert_eq!(
        fs::read(root.join("rebuilt")).unwrap(),
        fs::read(&raw).unwrap()
    );
    invoke(root, &["project", "check-bundle", "rebuilt"], true);

    let exact = [
        "project",
        "recover-bundle-paths",
        "framed",
        "--expect-project",
        &owner,
        "--expect-snapshot",
        &snapshot,
        "--path",
        "docs/file",
        "--path",
        "engine/file",
    ];
    let mut args = exact.to_vec();
    args.extend(["--into", "selected"]);
    let proof = invoke(root, &args, true);
    let selected = &proof["project_archive_workspace_path_export"];
    assert_eq!(selected["full_archive_verified"], false);
    assert!(
        selected["family_frame_work"]["encoded_bytes"]
            .as_u64()
            .unwrap()
            > 0
    );
    assert_eq!(fs::read(root.join("selected/engine/file")).unwrap(), left);
    assert_eq!(fs::read(root.join("selected/docs/file")).unwrap(), right);
    let exact_budget = selected["family_frame_work"]["decoded_bytes"]
        .as_u64()
        .unwrap();
    let undersized = (exact_budget - 1).to_string();
    let mut args = exact.to_vec();
    args.extend([
        "--into",
        "should-not-exist",
        "--decode-byte-budget",
        &undersized,
    ]);
    invoke(root, &args, false);
    assert!(!root.join("should-not-exist").exists());

    let exact_budget = exact_budget.to_string();
    let mut args = exact.to_vec();
    args.extend([
        "--into",
        "exact-budget",
        "--decode-byte-budget",
        &exact_budget,
    ]);
    invoke(root, &args, true);
    assert_eq!(
        fs::read(root.join("exact-budget/engine/file")).unwrap(),
        left
    );
}
