#![cfg(any(target_os = "linux", target_os = "macos", windows))]

use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

fn git(root: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", root.join("nonexistent-config"))
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
            "-c",
            "commit.gpgSign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim_end().to_owned()
}
fn cli(at: &Path, args: &[&str], okay: bool) {
    let out = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(at)
        .args(args)
        .output()
        .unwrap();
    assert_eq!(
        out.status.success(),
        okay,
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
#[ignore = "large actual Git fixture; run the dedicated bounded large-Blob lane"]
fn packed_large_git_blob_round_trips_with_an_explicit_streaming_budget() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let git_dir = root.join("source with spaces");
    fs::create_dir(&git_dir).unwrap();
    git(
        &git_dir,
        &["init", "--object-format=sha256", "--initial-branch=main"],
    );
    let size = (65 << 20) + 131;
    let mut child = Command::new("git")
        .current_dir(&git_dir)
        .args(["hash-object", "-w", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut block = vec![0; 64 << 10];
    {
        let mut input = child.stdin.take().unwrap();
        for (i, left) in (0..size).step_by(block.len()).enumerate() {
            block[..8].copy_from_slice(&(i as u64).to_le_bytes());
            input
                .write_all(&block[..(size - left).min(block.len())])
                .unwrap();
        }
    }
    let hashed = child.wait_with_output().unwrap();
    assert!(hashed.status.success());
    let object = String::from_utf8(hashed.stdout).unwrap().trim().to_owned();
    git(
        &git_dir,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("100644,{object},large.bin"),
        ],
    );
    git(&git_dir, &["commit", "-m", "oversized packed payload"]);
    git(&git_dir, &["repack", "-ad"]);
    let tip = git(&git_dir, &["rev-parse", "HEAD"]);
    let under = (size - 1).to_string();
    let exact = size.to_string();
    let refused = root.join("too-small");
    cli(
        root,
        &[
            "git",
            "import",
            git_dir.to_str().unwrap(),
            "--into",
            refused.to_str().unwrap(),
            "--large-blob-budget",
            &under,
        ],
        false,
    );
    assert!(!refused.exists());
    let native = root.join("native");
    cli(
        root,
        &[
            "git",
            "import",
            git_dir.to_str().unwrap(),
            "--into",
            native.to_str().unwrap(),
            "--large-blob-budget",
            &exact,
        ],
        true,
    );
    cli(&native, &["verify", "--deep"], true);
    let out = root.join("returned");
    cli(
        &native,
        &[
            "git",
            "export",
            "--algorithm",
            "sha256",
            "--into",
            out.to_str().unwrap(),
            "--large-blob-budget",
            &under,
        ],
        false,
    );
    assert!(!out.exists());
    cli(
        &native,
        &[
            "git",
            "export",
            "--algorithm",
            "sha256",
            "--into",
            out.to_str().unwrap(),
            "--large-blob-budget",
            &exact,
        ],
        true,
    );
    assert_eq!(git(&out, &["rev-parse", "HEAD"]), tip);
    assert_eq!(git(&out, &["rev-parse", "HEAD:large.bin"]), object);
    assert_eq!(git(&out, &["cat-file", "-s", &object]), exact);
    git(&out, &["fsck", "--strict"]);

    let packed = root.join("returned packed");
    for (budget, okay) in [(&under, false), (&exact, true)] {
        cli(
            &native,
            &[
                "git",
                "export",
                "--packed",
                "--algorithm",
                "sha256",
                "--into",
                packed.to_str().unwrap(),
                "--large-blob-budget",
                budget,
            ],
            okay,
        );
        assert_eq!(packed.exists(), okay);
    }
    assert_eq!(git(&packed, &["rev-parse", "HEAD"]), tip);
    assert_eq!(git(&packed, &["rev-parse", "HEAD:large.bin"]), object);
    assert_eq!(git(&packed, &["cat-file", "-s", &object]), exact);
    git(&packed, &["fsck", "--strict", "--full"]);

    // The same packed real Git object must also be recoverable from a
    // separately pinned child without losing either aggregate budget.
    let parent = root.join("parent");
    fs::create_dir(&parent).unwrap();
    git(
        &parent,
        &["init", "--object-format=sha256", "--initial-branch=main"],
    );
    git(
        &parent,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{tip},deps/large"),
        ],
    );
    git(&parent, &["commit", "-m", "pin oversized donor"]);
    let native_parent = root.join("native-parent");
    cli(
        root,
        &[
            "git",
            "import",
            parent.to_str().unwrap(),
            "--preserve-gitlinks",
            "--into",
            native_parent.to_str().unwrap(),
        ],
        true,
    );
    fs::rename(&parent, root.join("parent-offline")).unwrap();
    let projection = root.join("projection");
    let binding = format!("deps/large={}", git_dir.display());
    let total = (size + 65536).to_string();
    for (arguments, okay) in [
        (vec![], false),
        (
            vec!["--large-blob-budget", &under, "--donor-budget", &total],
            false,
        ),
        (
            vec!["--large-blob-budget", &exact, "--donor-budget", &exact],
            false,
        ),
        (
            vec!["--large-blob-budget", &exact, "--donor-budget", &total],
            true,
        ),
    ] {
        let mut args = vec![
            "git",
            "materialize",
            "--bind",
            &binding,
            "--into",
            projection.to_str().unwrap(),
        ];
        args.extend(arguments);
        cli(&native_parent, &args, okay);
        assert_eq!(projection.exists(), okay);
    }
    let restored = projection.join("deps/large/large.bin");
    assert_eq!(fs::metadata(&restored).unwrap().len(), size as u64);
    assert_eq!(
        git(&git_dir, &["hash-object", restored.to_str().unwrap()]),
        object
    );
}
