//! Bare operating-system errors name the path the user supplied.
use std::{path::Path, process::Command};

fn stderr(at: &Path, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .current_dir(at)
        .args(args)
        .output()
        .unwrap();
    assert!(!out.status.success(), "{args:?}");
    String::from_utf8(out.stderr).unwrap()
}

#[test]
fn missing_and_existing_paths_are_named_in_errors() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let missing = root.join("missing-dir");
    let missing = missing.to_str().unwrap();
    assert!(stderr(root, &["--at", missing, "status"]).contains(missing));
    assert!(
        stderr(root, &["git", "import", missing, "--into", "out"])
            .contains(&format!("Git source {missing}"))
    );
    let repo = root.join("repo");
    std::fs::create_dir(&repo).unwrap();
    assert!(
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(&repo)
            .arg("init")
            .status()
            .unwrap()
            .success()
    );
    assert!(
        stderr(&repo, &["add", "absent.txt"]).contains("absent.txt: not found in the working tree")
    );
    std::fs::write(repo.join("taken"), b"x").unwrap();
    for args in [&["add", "taken"][..], &["commit", "-m", "one"][..]] {
        assert!(
            Command::new(env!("CARGO_BIN_EXE_ravel"))
                .current_dir(&repo)
                .args(args)
                .env("RAVEL_AUTHOR_NAME", "Fixture")
                .env("RAVEL_AUTHOR_EMAIL", "fixture@example.test")
                .status()
                .unwrap()
                .success()
        );
    }
    let taken = repo.join("taken");
    assert!(
        stderr(&repo, &["materialize", "--into", taken.to_str().unwrap()])
            .contains(taken.to_str().unwrap())
    );
}

#[cfg(unix)]
#[test]
fn human_run_output_keeps_exit_code_and_blocked_dependency_reason() {
    let temp = tempfile::tempdir().unwrap();
    let at = temp.path();
    let command = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_ravel"))
            .args(["--at", at.to_str().unwrap()])
            .args(args)
            .output()
            .unwrap()
    };
    assert!(command(&["init"]).status.success());
    std::fs::write(
        at.join("pipeline.toml"),
        concat!(
            "schema=1\nname='failure-details'\n[[tasks]]\nname='builder'\n",
            "argv=['/bin/sh','-c','exit 9']\n[[tasks]]\nname='consumer'\n",
            "needs=['builder']\nargv=['/bin/sh','-c','exit 0']\n"
        ),
    )
    .unwrap();
    assert!(command(&["add", "pipeline.toml"]).status.success());
    assert!(
        command(&[
            "commit",
            "-m",
            "fixture",
            "--author-name",
            "Demo",
            "--author-email",
            "demo@example.test"
        ])
        .status
        .success()
    );
    let failed = command(&["pipeline", "run", "pipeline.toml", "--trusted-host"]);
    assert!(!failed.status.success());
    let text = String::from_utf8(failed.stdout).unwrap();
    assert!(text.contains("builder: failed (exit 9"), "{text}");
    assert!(text.contains("consumer: blocked ("), "{text}");
}
