#![cfg(any(target_os = "linux", target_os = "macos", windows))]

use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn git(root: &Path, args: &[&str]) -> String {
    let result = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.test")
        .env("GIT_COMMITTER_NAME", "Fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.test")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout).unwrap().trim().to_owned()
}

fn ravel(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ravel"))
        .args(["--at"])
        .arg(root)
        .args(["--json", "git"])
        .args(args)
        .output()
        .unwrap()
}

fn check_bundle_ref_set(format: &str) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let original = root.join("sender");
    fs::create_dir(&original).unwrap();
    git(
        &original,
        &[
            "init",
            "-q",
            "--initial-branch=main",
            "--object-format",
            format,
        ],
    );
    fs::write(original.join("base"), b"common base").unwrap();
    git(&original, &["add", "base"]);
    git(&original, &["commit", "-qm", "base"]);
    let base_id = git(&original, &["rev-parse", "HEAD"]);
    git(&original, &["branch", "base-only"]);
    let base = root.join("base.bundle");
    git(
        &original,
        &[
            "bundle",
            "create",
            base.to_str().unwrap(),
            "refs/heads/base-only",
        ],
    );
    for (branch, file, content) in [
        ("main", "main-file", "ordinary main"),
        ("topic", "topic-file", "independent topic"),
        ("extra", "extra-file", "unselected branch"),
    ] {
        if branch != "main" {
            git(&original, &["checkout", "-q", "-b", branch, &base_id]);
        }
        fs::write(original.join(file), content).unwrap();
        git(&original, &["add", file]);
        git(&original, &["commit", "-qm", content]);
    }
    git(
        &original,
        &[
            "tag",
            "-a",
            "selected",
            "-m",
            "checked tag message",
            "topic",
        ],
    );
    git(&original, &["tag", "ignored", "main"]);
    let selected_names = ["refs/heads/main", "refs/heads/topic", "refs/tags/selected"];
    let expected: Vec<_> = selected_names
        .iter()
        .map(|name| git(&original, &["rev-parse", name]))
        .collect();
    let capture = ravel(
        root,
        &[
            "capture-ref-set",
            original.to_str().unwrap(),
            "--head",
            "topic",
            "--branch",
            "main",
            "--tag",
            "selected",
        ],
    );
    assert!(capture.status.success(), "{capture:?}");
    let manifest = root.join("reviewed.json");
    fs::write(&manifest, capture.stdout).unwrap();
    let absent_capture = ravel(
        root,
        &[
            "capture-ref-set",
            original.to_str().unwrap(),
            "--head",
            "topic",
            "--branch",
            "base-only",
        ],
    );
    assert!(absent_capture.status.success(), "{absent_capture:?}");
    let absent_manifest = root.join("missing-advertisement.json");
    fs::write(&absent_manifest, absent_capture.stdout).unwrap();
    let complete = root.join("all.bundle");
    let increment = root.join("latest.bundle");
    let refs = [
        "refs/heads/main",
        "refs/heads/topic",
        "refs/heads/extra",
        "refs/tags/selected",
        "refs/tags/ignored",
    ];
    for (archive, excludes) in [(&complete, None), (&increment, Some(format!("^{base_id}")))] {
        let mut args = vec!["bundle", "create", archive.to_str().unwrap()];
        args.extend(refs);
        args.extend(excludes.as_deref());
        git(&original, &args);
    }
    fs::rename(&original, root.join("sender-offline")).unwrap();

    let import = |archive: &Path, into: &Path, manifest: &Path, extra: &[&str]| {
        let mut args = vec![
            "import-bundle",
            archive.to_str().unwrap(),
            "--into",
            into.to_str().unwrap(),
            "--ref-set",
            manifest.to_str().unwrap(),
        ];
        args.extend_from_slice(extra);
        ravel(root, &args)
    };
    let rejected = root.join("not-advertised");
    let output = import(
        &increment,
        &rejected,
        &absent_manifest,
        &["--base-bundle", base.to_str().unwrap()],
    );
    assert!(!output.status.success() && !rejected.exists(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("absent from the final bundle"));

    let wrong = root.join("wrong-id.json");
    let edited = fs::read_to_string(&manifest)
        .unwrap()
        .replace(&expected[0], &expected[1]);
    fs::write(&wrong, edited).unwrap();
    let rejected = root.join("wrong-id");
    let output = import(&complete, &rejected, &wrong, &[]);
    assert!(!output.status.success() && !rejected.exists(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("disagrees with its exact reviewed object")
    );

    for (archive, suffix, extra) in [
        (&complete, "complete", vec!["--checkout"]),
        (
            &increment,
            "incremental",
            vec!["--base-bundle", base.to_str().unwrap(), "--checkout"],
        ),
    ] {
        let native = root.join(format!("native-{suffix}"));
        let result = import(archive, &native, &manifest, &extra);
        assert!(result.status.success(), "{result:?}");
        let receipt: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(receipt["git_bundle_import"]["active_branch"], "topic");
        assert_eq!(receipt["git_bundle_import"]["branches"], 2);
        assert_eq!(receipt["git_bundle_import"]["tags"], 1);
        assert_eq!(
            fs::read(native.join("topic-file")).unwrap(),
            b"independent topic"
        );
        assert!(!native.join("main-file").exists() && !native.join("extra-file").exists());
        let exported = root.join(format!("reverse-{suffix}"));
        let output = ravel(
            &native,
            &[
                "export",
                "--algorithm",
                format,
                "--packed",
                "--into",
                exported.to_str().unwrap(),
            ],
        );
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            git(&exported, &["symbolic-ref", "HEAD"]),
            "refs/heads/topic"
        );
        assert_eq!(
            git(&exported, &["for-each-ref", "--format=%(refname)"])
                .lines()
                .collect::<Vec<_>>(),
            selected_names
        );
        assert_eq!(
            selected_names
                .iter()
                .map(|name| git(&exported, &["rev-parse", name]))
                .collect::<Vec<_>>(),
            expected
        );
        git(&exported, &["fsck", "--full", "--strict"]);
    }
}
#[test]
fn exact_offline_bundle_ref_sets_in_both_object_formats() {
    for format in ["sha1", "sha256"] {
        check_bundle_ref_set(format);
    }
}
