#![cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, feature = "windows-host")
))]

use serde_json::Value;
use std::{fs, path::Path, process::Command};

#[test]
fn trusted_host_rebuilds_selected_service_of_a_verified_linux_release_with_native_programs() {
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/portable-archive-selective");
    let archive = fixture.join("archive");
    let expected: Value =
        serde_json::from_slice(&fs::read(fixture.join("receipt.json")).unwrap()).unwrap();
    let id = expected["id"].as_str().unwrap();
    let invoke = |mode: &str| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ravel"));
        command
            .args(["--json", "project", "rebuild-release-archive"])
            .arg(&archive)
            .args(["--expect", id, "--service", "page", mode]);
        if mode == "--trusted-host" {
            command.arg("--failure-logs");
        }
        let out = command.output().unwrap();
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    let plan = invoke("--plan");
    let plan = &plan["archive_rebuild_plan"];
    assert_eq!(plan["execution_supported_on_platform"], true);
    assert_eq!(plan["target_platform"], std::env::consts::OS);
    let for_target = |os: &str, mode: &str| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .args(["--json", "project", "rebuild-release-archive"])
            .arg(&archive)
            .args([
                "--expect",
                id,
                "--service",
                "page",
                "--target-platform",
                os,
                mode,
            ])
            .output()
            .unwrap()
    };
    for (target, program) in [
        ("linux", "/bin/sh"),
        ("macos", "/bin/sh"),
        ("windows", "powershell"),
    ] {
        let outcome = for_target(target, "--plan");
        assert!(outcome.status.success(), "{outcome:?}");
        let remote = serde_json::from_slice::<Value>(&outcome.stdout).unwrap();
        let remote = &remote["archive_rebuild_plan"];
        assert_eq!(remote["target_platform"], target);
        assert_eq!(remote["prerequisites"][0]["program"], program);
        assert_eq!(remote["prerequisites"][1]["program"], program);
        assert_eq!(remote["publication_eligible"], false);
        assert!(remote.get("rebuilt").is_none());
    }
    assert!(!for_target("windows", "--trusted-host").status.success());
    assert_eq!(plan["archive"]["archived_native_programs"]["os"], "linux");
    let phases: Vec<_> = plan["prerequisites"]
        .as_array()
        .unwrap()
        .iter()
        .map(|task| {
            (
                task["task"].as_str().unwrap(),
                task["program"].as_str().unwrap(),
            )
        })
        .collect();
    let program = if cfg!(windows) {
        "powershell"
    } else {
        "/bin/sh"
    };
    assert_eq!(phases, [("prepare", program), ("page", program)]);
    let proof = invoke("--trusted-host");
    let proof = &proof["archive_rebuild"];
    assert_eq!(proof["matches"], true, "inexact release rebuild: {proof:#}");
    assert_eq!(proof["selected_services"], serde_json::json!(["page"]));
    assert_eq!(proof["publication_eligible"], false);
    assert_eq!(proof["rebuilt"]["full_coverage"], false);
    assert_eq!(proof["rebuilt"]["history"], expected["snapshot"]);
    let actual = &proof["rebuilt"]["native_programs"];
    let archived = &plan["archive"]["archived_native_programs"];
    assert_eq!(actual["os"], std::env::consts::OS);
    assert_eq!(actual["arch"], std::env::consts::ARCH);
    if actual["os"] == archived["os"] && actual["arch"] == archived["arch"] {
        assert_eq!(actual["program_set"], archived["program_set"]);
    } else {
        assert_ne!(actual["program_set"], archived["program_set"]);
    }
    assert_eq!(
        proof["services"][0]["rebuilt_artifact"],
        proof["services"][0]["expected_artifact"]
    );
    assert!(
        proof["rebuilt"]["attempts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|task| {
                task["task"] == "other"
                    && task["state"] == "blocked"
                    && task["reason"] == "outside selected archived services"
            })
    );
}

#[test]
fn source_only_rebuild_compares_exact_output_without_reading_the_original_bodies() {
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/portable-archive-selective");
    let expected: Value =
        serde_json::from_slice(&fs::read(fixture.join("receipt.json")).unwrap()).unwrap();
    let id = expected["id"].as_str().unwrap();
    let temp = tempfile::tempdir().unwrap();
    for name in ["REPRODUCTION.json", "source.rvp"] {
        fs::copy(fixture.join("archive").join(name), temp.path().join(name)).unwrap();
    }
    let invoke = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .args(["--json", "project", "rebuild-release-archive"])
            .arg(temp.path())
            .args(["--service", "page"])
            .args(args)
            .output()
            .unwrap()
    };
    let full = invoke(&["--expect", id, "--plan"]);
    assert!(!full.status.success(), "{full:?}");
    let plan = invoke(&["--expect", id, "--source-only", "--plan"]);
    assert!(plan.status.success(), "{plan:?}");
    let plan: Value = serde_json::from_slice(&plan.stdout).unwrap();
    assert_eq!(
        plan["archive_rebuild_plan"]["archived_outputs"],
        "manifest_only"
    );
    let out = invoke(&[
        "--expect",
        id,
        "--source-only",
        "--trusted-host",
        "--failure-logs",
    ]);
    assert!(out.status.success(), "{out:?}");
    let rebuilt: Value = serde_json::from_slice(&out.stdout).unwrap();
    let rebuilt = &rebuilt["archive_rebuild"];
    assert_eq!(
        rebuilt["matches"], true,
        "inexact source-only rebuild: {rebuilt:#}"
    );
    assert_eq!(rebuilt["archived_outputs"], "manifest_only");
    assert_eq!(rebuilt["publication_eligible"], false);
    assert_eq!(rebuilt["rebuilt"]["full_coverage"], false);
    assert_eq!(rebuilt["archive"]["id"], id);
    assert_eq!(
        rebuilt["services"][0]["expected_artifact"],
        rebuilt["services"][0]["rebuilt_artifact"]
    );

    let wrong_id = "01".repeat(32);
    let wrong = invoke(&["--expect", &wrong_id, "--source-only", "--plan"]);
    assert!(!wrong.status.success(), "{wrong:?}");
    assert!(String::from_utf8_lossy(&wrong.stderr).contains("independently expected ID"));

    let limit = (fs::metadata(temp.path().join("source.rvp")).unwrap().len() - 1).to_string();
    let short = invoke(&[
        "--expect",
        id,
        "--source-only",
        "--plan",
        "--source-wire-budget",
        &limit,
    ]);
    assert!(!short.status.success(), "{short:?}");
    assert!(String::from_utf8_lossy(&short.stderr).contains("wire byte budget"));

    let source = temp.path().join("source.rvp");
    let mut bytes = fs::read(&source).unwrap();
    let offset = bytes.len() / 2;
    bytes[offset] ^= 1;
    fs::write(&source, bytes).unwrap();
    let altered = invoke(&["--expect", id, "--source-only", "--plan"]);
    assert!(!altered.status.success(), "{altered:?}");
}
