#![cfg(any(target_os = "linux", target_os = "macos", windows))]
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn git(repo: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.test")
        .env("GIT_COMMITTER_NAME", "Fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.test")
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?} {out:?}");
    String::from_utf8(out.stdout).unwrap().trim().into()
}

fn run(root: &Path, cmd: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(root)
        .args(["--json", "git"])
        .args(cmd)
        .output()
        .unwrap()
}

#[test]
fn offline_git_checkout_preserves_exact_links_and_reviewed_object_tags() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    #[cfg(windows)]
    {
        fs::write(root.join("link-probe-target"), b"native capability").unwrap();
        if let Err(err) =
            std::os::windows::fs::symlink_file("link-probe-target", root.join("link-probe"))
        {
            if err.raw_os_error() == Some(1314)
                && std::env::var_os("RAVEL_REQUIRE_WINDOWS_LINKS").is_none()
            {
                return;
            }
            panic!("native Git checkout fixture needs file-link permission: {err}");
        }
    }
    let src = root.join("sender");
    fs::create_dir_all(src.join("docs")).unwrap();
    git(
        &src,
        &[
            "init",
            "-q",
            "--initial-branch=main",
            "--object-format",
            "sha256",
        ],
    );
    fs::write(src.join("docs/data"), b"exact ordinary target").unwrap();
    git(&src, &["add", "docs/data"]);
    for (leaf, target) in [("file-link", "docs/data"), ("directory-link", "docs")] {
        let literal = src.join("target-bytes");
        fs::write(&literal, target).unwrap();
        let id = git(&src, &["hash-object", "-w", "target-bytes"]);
        git(
            &src,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("120000,{id},{leaf}"),
            ],
        );
        fs::remove_file(literal).unwrap();
    }
    git(&src, &["commit", "-qm", "pinned native links"]);
    let tip = git(&src, &["rev-parse", "HEAD"]);
    let target = git(&src, &["rev-parse", "HEAD:docs/data"]);
    git(
        &src,
        &[
            "tag",
            "-a",
            "selected-blob",
            "-m",
            "exact ordinary target annotation",
            &target,
        ],
    );
    let tag = git(&src, &["rev-parse", "refs/tags/selected-blob"]);
    let shared = root.join("approved-shared.git");
    git(
        root,
        &[
            "clone",
            "-q",
            "--bare",
            "--shared",
            src.to_str().unwrap(),
            shared.to_str().unwrap(),
        ],
    );
    let archive = root.join("offline.bundle");
    git(
        &src,
        &[
            "bundle",
            "create",
            archive.to_str().unwrap(),
            "refs/heads/main",
            "refs/tags/selected-blob",
        ],
    );
    let reviewed = run(
        root,
        &[
            "capture-ref-set",
            src.to_str().unwrap(),
            "--head",
            "main",
            "--tag",
            "selected-blob",
        ],
    );
    assert!(reviewed.status.success(), "{reviewed:?}");
    let manifest = root.join("reviewed.json");
    fs::write(&manifest, reviewed.stdout).unwrap();
    let donor = root.join("approved-donor");
    fs::rename(src, &donor).unwrap(); // The shared clone's discovered original path is offline.

    let variants = [
        (
            "one",
            vec![
                "import-bundle",
                archive.to_str().unwrap(),
                "--branch",
                "main",
                "--expect-git",
                &tip,
            ],
        ),
        (
            "reviewed",
            vec![
                "import-bundle",
                archive.to_str().unwrap(),
                "--ref-set",
                manifest.to_str().unwrap(),
            ],
        ),
        (
            "borrowed",
            vec![
                "import-borrowed",
                shared.to_str().unwrap(),
                "--donor",
                donor.to_str().unwrap(),
                "--ref-set",
                manifest.to_str().unwrap(),
            ],
        ),
    ];
    for (case, mut args) in variants {
        let into = root.join(case);
        args.extend(["--checkout", "--into", into.to_str().unwrap()]);
        let plain = run(root, &args);
        assert!(!plain.status.success() && !into.exists(), "{plain:?}");
        args.push("--checkout-safe-links");
        let accepted = run(root, &args);
        assert!(accepted.status.success(), "{accepted:?}");
        for (name, target) in [("file-link", "docs/data"), ("directory-link", "docs")] {
            let path = into.join(name);
            assert!(path.symlink_metadata().unwrap().is_symlink());
            assert_eq!(
                fs::read_link(path)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/"),
                target
            );
        }
        assert_eq!(
            fs::read(into.join("directory-link/data")).unwrap(),
            b"exact ordinary target"
        );
        let exported = root.join(format!("reverse-{case}"));
        let result = run(
            &into,
            &[
                "export",
                "--packed",
                "--algorithm",
                "sha256",
                "--into",
                exported.to_str().unwrap(),
            ],
        );
        assert!(result.status.success(), "{result:?}");
        assert_eq!(git(&exported, &["rev-parse", "HEAD"]), tip);
        if case != "one" {
            assert_eq!(
                git(&exported, &["rev-parse", "refs/tags/selected-blob"]),
                tag
            );
            assert_eq!(
                git(&exported, &["rev-parse", "refs/tags/selected-blob^{}"]),
                target
            );
        }
        git(&exported, &["fsck", "--full", "--strict"]);
    }
}
