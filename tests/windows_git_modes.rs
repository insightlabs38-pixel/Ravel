#![cfg(windows)]

use ravel::{format::Mode, repository::Repository};
use std::{fs, path::Path, process::Command};

fn git(at: &Path, args: &[&str]) -> String {
    let result = Command::new("git")
        .current_dir(at)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", at.join("absent-config"))
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout)
        .unwrap()
        .trim_end()
        .to_owned()
}

fn ravel(at: &Path, args: &[&str]) -> serde_json::Value {
    let result = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--json")
        .arg("--at")
        .arg(at)
        .args(args)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    serde_json::from_slice(&result.stdout).unwrap()
}

#[test]
fn windows_import_stage_and_git_export_preserve_logical_executability() {
    assert!(
        Command::new("git")
            .arg("--version")
            .status()
            .unwrap()
            .success()
    );
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let source = home.join("git-origin");
    fs::create_dir(&source).unwrap();
    git(
        &source,
        &["init", "--object-format=sha1", "--initial-branch=main"],
    );
    fs::write(source.join("build.sh"), b"echo original\n").unwrap();
    git(&source, &["add", "build.sh"]);
    git(&source, &["update-index", "--chmod=+x", "build.sh"]);
    git(&source, &["commit", "-m", "track POSIX executable"]);
    let original = git(&source, &["rev-parse", "HEAD"]);
    let native = home.join("native-windows");
    ravel(
        home,
        &[
            "git",
            "import",
            source.to_str().unwrap(),
            "--checkout",
            "--into",
            native.to_str().unwrap(),
        ],
    );
    assert_eq!(
        fs::read(native.join("build.sh")).unwrap(),
        b"echo original\n"
    );
    let loaded = ravel(&native, &["git", "map", &original]);
    assert!(loaded["native"].is_string());
    let repo = Repository::open(&native).unwrap();
    assert!(
        repo.status(&"main".parse().unwrap(), false)
            .unwrap()
            .is_empty()
    );
    fs::write(native.join("build.sh"), b"echo windows edit\n").unwrap();
    ravel(&native, &["add", "build.sh"]);
    assert_eq!(repo.staged_entries().unwrap()[0].mode, Mode::Executable);
    ravel(
        &native,
        &[
            "commit",
            "-m",
            "preserve logical mode",
            "--author-name",
            "Fixture",
            "--author-email",
            "fixture@example.test",
        ],
    );
    let replayed = home.join("git-returned");
    ravel(
        &native,
        &["git", "export", "--into", replayed.to_str().unwrap()],
    );
    assert_eq!(git(&replayed, &["rev-parse", "HEAD^"]), original);
    assert!(git(&replayed, &["ls-tree", "HEAD", "build.sh"]).starts_with("100755 blob "));
    assert_eq!(
        git(&replayed, &["show", "HEAD:build.sh"]),
        "echo windows edit"
    );
}
