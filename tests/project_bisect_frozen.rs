#![cfg(unix)]

use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

fn ravel(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ravel"));
    command.arg("--json").arg("--at").arg(root);
    command
}

fn decode(out: Output, expected_success: bool) -> Value {
    assert_eq!(out.status.success(), expected_success, "{out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

fn cli(root: &Path, args: &[&str]) -> Value {
    decode(ravel(root).args(args).output().unwrap(), true)
}

fn id(row: &Value, category: &str) -> String {
    row[category]["id"].as_str().unwrap().to_owned()
}

#[test]
fn project_bisect_keeps_its_exact_bracket_when_the_named_tip_advances() {
    let t = tempfile::tempdir().unwrap();
    let app = t.path().join("app");
    let project = t.path().join("project");
    let barrier = t.path().join("probe-barrier");
    for path in [&app, &project, &barrier] {
        fs::create_dir(path).unwrap();
    }
    cli(&app, &["init"]);
    cli(&project, &["project", "init", "probes"]);
    let pipeline = format!(
        r#"schema=1
name='regression'
[[tasks]]
name='check'
argv=['/bin/sh','-ec','if test -f "$BARRIER/arm"; then rm "$BARRIER/arm"; touch "$BARRIER/busy"; n=0; while test "$n" -lt 1000 && ! test -f "$BARRIER/resume"; do n=$((n + 1)); sleep 0.02; done; test -f "$BARRIER/resume"; fi; grep -qx good app/value']
inputs=['app/value']
[tasks.environment]
BARRIER={:?}
"#,
        barrier.to_str().unwrap()
    );
    fs::write(app.join("pipeline.toml"), pipeline).unwrap();
    fs::write(app.join("value"), "good\n").unwrap();
    cli(&app, &["add", "pipeline.toml", "value"]);
    let commit = |message: &str| {
        cli(
            &app,
            &[
                "commit",
                "-m",
                message,
                "--author-name",
                "Fixture",
                "--author-email",
                "fixture@example.invalid",
            ],
        );
    };
    commit("Healthy baseline");
    cli(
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
    let default = ["project", "snapshot", "create"];
    let first = id(&cli(&project, &default), "snapshot");
    let second = id(&cli(&project, &default), "snapshot");
    fs::write(app.join("value"), "bad\n").unwrap();
    cli(&app, &["add", "value"]);
    commit("Controlled regression");
    let third = id(
        &cli(
            &project,
            &["project", "snapshot", "create", "--pin", "app=@"],
        ),
        "snapshot",
    );
    let fourth = id(&cli(&project, &default), "snapshot");

    let observe = |from: &str, pass: bool| {
        let out = ravel(&project)
            .args([
                "pipeline",
                "run",
                "pipeline.toml",
                "--snapshot",
                from,
                "--component",
                "app",
                "--trusted-host",
            ])
            .output()
            .unwrap();
        id(&decode(out, pass), "run")
    };
    let good = observe(&first, true);
    let bad = observe(&fourth, false);
    let named = [
        "project", "bisect", "--good", &first, "--bad", "main", "--task", "check", "--run", &good,
        "--run", &bad,
    ];
    assert_eq!(cli(&project, &named)["bisect"]["next"], second);
    fs::write(barrier.join("arm"), b"").unwrap();
    let mut in_flight = ravel(&project)
        .args(named)
        .args([
            "--probe",
            "trusted-host",
            "--component",
            "app",
            "--pipeline",
            "pipeline.toml",
            "--probe-budget",
            "2",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let timeout = Instant::now() + Duration::from_secs(10);
    while !barrier.join("busy").is_file() {
        if in_flight.try_wait().unwrap().is_some() || Instant::now() >= timeout {
            let _ = in_flight.kill();
            panic!(
                "probe did not reach the controlled barrier: {:?}",
                in_flight.wait_with_output()
            );
        }
        thread::sleep(Duration::from_millis(10));
    }
    let advanced = id(&cli(&project, &default), "snapshot");
    assert_ne!(advanced, fourth);
    fs::write(barrier.join("resume"), b"").unwrap();
    let frozen = decode(in_flight.wait_with_output().unwrap(), true);
    assert_eq!(frozen["probes"]["runs"].as_array().unwrap().len(), 2);
    assert_eq!(frozen["bisect"]["status"], "adjacent_observed_boundary");
    assert_eq!(frozen["bisect"]["latest_good"], second);
    assert_eq!(frozen["bisect"]["earliest_bad"], third);
    let fresh = cli(&project, &named);
    assert_eq!(fresh["bisect"]["status"], "missing_boundary_evidence");
    assert_eq!(fresh["bisect"]["snapshots"], 5);
    assert_eq!(
        id(
            &cli(&project, &["project", "snapshot", "show", "main"]),
            "snapshot"
        ),
        advanced
    );
}
