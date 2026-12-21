#![cfg(any(target_os = "linux", target_os = "macos", windows))]
use serde_json::Value;
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

fn git(repo: &Path, args: &[&str]) -> String {
    let result = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.test")
        .env("GIT_COMMITTER_NAME", "Fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.test")
        .output()
        .unwrap();
    assert!(result.status.success(), "{args:?}: {result:?}");
    String::from_utf8(result.stdout).unwrap().trim().into()
}

#[test]
fn wide_file_ref_export_packs_names_without_changing_annotated_targets() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let original = root.join("ordinary");
    fs::create_dir(&original).unwrap();
    git(
        &original,
        &[
            "init",
            "-q",
            "--initial-branch=main",
            "--object-format",
            "sha256",
        ],
    );
    fs::write(original.join("file"), b"verified native content").unwrap();
    git(&original, &["add", "file"]);
    git(&original, &["commit", "-qm", "ordinary content"]);
    let tip = git(&original, &["rev-parse", "HEAD"]);
    let expected_tag_target = git(&original, &["rev-parse", "HEAD:file"]);
    git(
        &original,
        &[
            "tag",
            "-a",
            "reviewed",
            "-m",
            "Exact tag",
            &expected_tag_target,
        ],
    );
    for start in (0..1030).step_by(65) {
        let mut child = Command::new("git")
            .arg("-C")
            .arg(&original)
            .args(["update-ref", "--stdin"])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let mut pipe = child.stdin.take().unwrap();
        for idx in start..(start + 65).min(1030) {
            writeln!(pipe, "create refs/heads/series/{idx:04} {tip}").unwrap();
        }
        drop(pipe);
        assert!(child.wait().unwrap().success());
    }
    git(&original, &["pack-refs", "--all"]);
    let expected = git(
        &original,
        &["for-each-ref", "--format=%(refname) %(objectname)"],
    );
    let native = root.join("native");
    let import = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .args(["git", "import"])
        .arg(original)
        .args(["--preserve-object-tags", "--into"])
        .arg(&native)
        .output()
        .unwrap();
    assert!(import.status.success(), "{import:?}");
    for (style, flags) in [
        ("automatic", &[][..]),
        ("packed", &["--packed"][..]),
        ("loose", &["--loose"][..]),
    ] {
        let result = root.join(style);
        let export = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(&native)
            .args(["--json", "git", "export", "--algorithm", "sha256"])
            .args(flags)
            .args(["--durable", "--into"])
            .arg(&result)
            .output()
            .unwrap();
        assert!(export.status.success(), "{export:?}");
        let report: Value = serde_json::from_slice(&export.stdout).unwrap();
        assert_eq!(result.join("packed-refs").exists(), style != "loose");
        if style != "loose" {
            assert_eq!(report["export"]["ref_storage"], "packed-refs");
            assert!(!result.join("refs/heads/main").exists());
        } else {
            assert!(result.join("refs/heads/main").is_file());
        }
        if style == "automatic" {
            // The small object graph stays loose even though its large
            // collection of independent names is automatically packed.
            assert!(report["export"].get("object_storage").is_none());
        }
        assert_eq!(git(&result, &["rev-parse", "HEAD"]), tip);
        assert_eq!(
            git(&result, &["rev-parse", "refs/tags/reviewed^{}"]),
            expected_tag_target
        );
        assert_eq!(
            git(
                &result,
                &["for-each-ref", "--format=%(refname) %(objectname)"]
            ),
            expected
        );
        git(&result, &["fsck", "--full", "--strict"]);
    }
}
