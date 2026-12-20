//! A protected Project refuses one-step `snapshot create` before preparing
//! anything, so each refusal no longer leaves another pending proposal.
use std::{fs, path::Path, process::Command};

fn ravel(at: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(at)
        .args(args)
        .output()
        .unwrap()
}

fn json(output: std::process::Output) -> serde_json::Value {
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

fn pending(project: &Path) -> usize {
    json(ravel(
        project,
        &["--json", "project", "snapshot", "pending"],
    ))["operations"]
        .as_array()
        .map_or(0, Vec::len)
}

#[test]
fn protected_create_refuses_without_preparing_and_prepare_still_works() {
    let temp = tempfile::tempdir().unwrap();
    let app = temp.path().join("app");
    let project = temp.path().join("project");
    fs::create_dir(&app).unwrap();
    fs::create_dir(&project).unwrap();
    assert!(ravel(&app, &["init"]).status.success());
    fs::write(
        app.join("pipeline.toml"),
        "schema=1\nname='check'\n[[tasks]]\nname='check'\nargv=['true']\n",
    )
    .unwrap();
    assert!(ravel(&app, &["add", "pipeline.toml"]).status.success());
    let commit = ravel(
        &app,
        &[
            "commit",
            "-m",
            "pipeline",
            "--author-name",
            "Fixture",
            "--author-email",
            "fixture@example.test",
        ],
    );
    assert!(commit.status.success(), "{commit:?}");
    assert!(
        ravel(&project, &["project", "init", "demo"])
            .status
            .success()
    );
    let added = ravel(
        &project,
        &[
            "project",
            "component",
            "add",
            "app",
            "--repo",
            app.to_str().unwrap(),
            "--mount",
            "app",
        ],
    );
    assert!(added.status.success(), "{added:?}");

    // Unprotected: the one-step create publishes as before.
    let first = json(ravel(
        &project,
        &["--json", "project", "snapshot", "create"],
    ));
    assert!(first["snapshot"]["id"].is_string());

    let pipeline = json(ravel(
        &app,
        &["--json", "pipeline", "validate", "pipeline.toml"],
    ))["pipeline"]
        .as_str()
        .unwrap()
        .to_owned();
    let manifest = json(ravel(&project, &["--json", "project", "manifest"]))["manifest_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let text = String::from_utf8(ravel(&project, &["project", "manifest"]).stdout).unwrap();
    let edited = temp.path().join("manifest.toml");
    fs::write(
        &edited,
        format!("required_pipeline = \"{pipeline}\"\n{text}"),
    )
    .unwrap();
    let applied = ravel(
        &project,
        &[
            "project",
            "apply",
            edited.to_str().unwrap(),
            "--expect",
            &manifest,
        ],
    );
    assert!(applied.status.success(), "{applied:?}");

    for _ in 0..3 {
        let refused = ravel(&project, &["project", "snapshot", "create"]);
        assert!(!refused.status.success());
        let message = String::from_utf8_lossy(&refused.stderr);
        assert!(message.contains("requires a successful Run"), "{message}");
        assert!(message.contains("snapshot prepare"), "{message}");
    }
    assert_eq!(pending(&project), 0);
    let current = json(ravel(
        &project,
        &["--json", "project", "snapshot", "show", "main"],
    ));
    assert_eq!(current["snapshot"]["id"], first["snapshot"]["id"]);

    // The explicit protected workflow is unchanged.
    let intent = json(ravel(
        &project,
        &["--json", "project", "snapshot", "prepare"],
    ));
    assert_eq!(intent["intent"]["phase"], "prepared");
    assert_eq!(pending(&project), 1);
}
