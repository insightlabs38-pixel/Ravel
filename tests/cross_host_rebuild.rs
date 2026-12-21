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
        let out = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .args(["--json", "project", "rebuild-release-archive"])
            .arg(&archive)
            .args(["--expect", id, "--service", "page", mode])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    let plan = invoke("--plan");
    let plan = &plan["archive_rebuild_plan"];
    assert_eq!(plan["execution_supported_on_platform"], true);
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
    let program = if cfg!(windows) { "cmd" } else { "/bin/sh" };
    assert_eq!(phases, [("prepare", program), ("page", program)]);
    let proof = invoke("--trusted-host");
    let proof = &proof["archive_rebuild"];
    assert_eq!(proof["matches"], true);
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
