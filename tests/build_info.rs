use std::process::Command;

#[test]
fn build_info_reports_only_compiled_identity_without_needing_a_repository() {
    let temp = tempfile::tempdir().unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .current_dir(temp.path())
        .env("RAVEL_PACKAGE_REVISION", "not-the-compilation-revision")
        .args(["--json", "build-info"])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let info: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(info["schema"], 1);
    assert_eq!(info["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(
        info["revision"],
        serde_json::json!(option_env!("RAVEL_PACKAGE_REVISION"))
    );
    assert_eq!(info["os"], std::env::consts::OS);
    assert_eq!(info["arch"], std::env::consts::ARCH);
    assert_eq!(info["sqlite"], rusqlite::version());
    assert!(
        rusqlite::version_number() >= 3_051_003,
        "the linked SQLite must include the upstream WAL integrity fix: {}",
        rusqlite::version()
    );
    assert_eq!(
        info["features"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            (cfg!(feature = "backend"), "backend"),
            (cfg!(feature = "s3"), "s3"),
            (cfg!(feature = "signing"), "signing"),
            (cfg!(all(windows, feature = "windows-host")), "windows-host"),
            (
                cfg!(all(
                    target_os = "linux",
                    target_arch = "x86_64",
                    feature = "linux-static-policy"
                )),
                "linux-static-policy"
            ),
        ]
        .into_iter()
        .filter_map(|(compiled, feature)| compiled.then_some(feature))
        .collect::<Vec<_>>()
    );
    assert!(std::fs::read_dir(temp.path()).unwrap().next().is_none());
}
