#![cfg(any(target_os = "linux", target_os = "macos", windows))]

use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn git(at: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(at)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", at.join("absent-global-config"))
        .env("GIT_AUTHOR_NAME", "Fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.test")
        .env("GIT_COMMITTER_NAME", "Fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.test")
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim().into()
}

fn ravel(at: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ravel"))
        .args(["--json", "--at", at.to_str().unwrap()])
        .args(args)
        .output()
        .unwrap()
}

fn success(at: &Path, args: &[&str]) -> serde_json::Value {
    let out = ravel(at, args);
    assert!(out.status.success(), "{args:?}: {out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn adopts_complete_git_bundles_by_exact_sha1_and_sha256_branch() {
    if Command::new("git").arg("--version").output().is_err() {
        return;
    }
    for algorithm in ["sha1", "sha256"] {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        let source = root.join("source");
        fs::create_dir(&source).unwrap();
        git(
            &source,
            &[
                "init",
                "-q",
                "--initial-branch=main",
                &format!("--object-format={algorithm}"),
            ],
        );
        fs::write(source.join("readme"), b"base\n").unwrap();
        git(&source, &["add", "readme"]);
        git(
            &source,
            &["-c", "commit.gpgSign=false", "commit", "-qm", "base"],
        );
        let base = git(&source, &["rev-parse", "HEAD"]);
        fs::write(source.join("readme"), b"exact historical bytes\n").unwrap();
        git(&source, &["add", "readme"]);
        git(
            &source,
            &["-c", "commit.gpgSign=false", "commit", "-qm", "preferred"],
        );
        let tip = git(&source, &["rev-parse", "HEAD"]);
        let bundle = root.join("complete.bundle");
        let thin = root.join("thin.bundle");
        git(
            &source,
            &["bundle", "create", bundle.to_str().unwrap(), "main"],
        );
        git(
            &source,
            &[
                "bundle",
                "create",
                thin.to_str().unwrap(),
                "main",
                &format!("^{base}"),
            ],
        );
        fs::rename(&source, root.join("offline")).unwrap();

        let into = root.join("native");
        let ordinary = [
            "git",
            "import-bundle",
            bundle.to_str().unwrap(),
            "--branch",
            "main",
            "--into",
            into.to_str().unwrap(),
        ];
        let verified = [ordinary.as_slice(), &["--expect-git", &tip]].concat();
        let wrong = [ordinary.as_slice(), &["--expect-git", &base]].concat();
        assert!(!ravel(root, &wrong).status.success());
        assert!(!into.exists());
        let unsupported = [
            "git",
            "import-bundle",
            thin.to_str().unwrap(),
            "--branch",
            "main",
            "--expect-git",
            &tip,
            "--into",
            into.to_str().unwrap(),
        ];
        let refusal = ravel(root, &unsupported);
        assert!(!refusal.status.success());
        assert!(String::from_utf8_lossy(&refusal.stderr).contains("prerequisite history"));
        assert!(!into.exists());

        let length = fs::metadata(&bundle).unwrap().len().to_string();
        let short = (fs::metadata(&bundle).unwrap().len() - 1).to_string();
        let too_small = [verified.as_slice(), &["--bundle-byte-budget", &short]].concat();
        assert!(!ravel(root, &too_small).status.success());
        assert!(!into.exists());
        let extra = [
            verified.as_slice(),
            &["--bundle-byte-budget", &length, "--checkout"],
        ]
        .concat();
        let receipt = success(root, &extra);
        assert_eq!(receipt["git_bundle_import"]["exact_git_commit"], tip);
        assert_eq!(
            fs::read(into.join("readme")).unwrap(),
            b"exact historical bytes\n"
        );
        success(&into, &["verify", "--deep"]);
        let again = root.join("reverse");
        success(
            &into,
            &[
                "git",
                "export",
                "--algorithm",
                algorithm,
                "--packed",
                "--into",
                again.to_str().unwrap(),
            ],
        );
        git(&again, &["fsck", "--full", "--strict"]);
        assert_eq!(git(&again, &["rev-parse", "HEAD"]), tip);
    }
}
