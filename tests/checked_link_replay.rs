//! Cherry-pick and rebase apply checked link changes through the same
//! journal as an ordinary switch (Linux and macOS).
#![cfg(any(target_os = "linux", target_os = "macos"))]
use std::{fs, path::Path, process::Command};

fn ravel(at: &Path, args: &[&str]) -> serde_json::Value {
    let out = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--json")
        .arg("--at")
        .arg(at)
        .args(args)
        .env("RAVEL_AUTHOR_NAME", "Fixture")
        .env("RAVEL_AUTHOR_EMAIL", "fixture@example.test")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn git(at: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(at)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

#[test]
fn cherry_pick_reversal_and_rebase_replay_a_link_retarget() {
    if Command::new("git").arg("--version").output().is_err() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("upstream");
    fs::create_dir_all(source.join("pkg/brew")).unwrap();
    fs::create_dir_all(source.join("pkg/deb")).unwrap();
    git(&source, &["init", "-q", "--initial-branch=main"]);
    fs::write(source.join("pkg/brew/f"), b"brew\n").unwrap();
    fs::write(source.join("pkg/deb/f"), b"deb\n").unwrap();
    std::os::unix::fs::symlink("pkg/brew", source.join("Formula")).unwrap();
    let commit = |message: &str| {
        git(&source, &["-c", "core.symlinks=true", "add", "-A"]);
        git(
            &source,
            &[
                "-c",
                "user.name=U",
                "-c",
                "user.email=u@example.test",
                "commit",
                "-qm",
                message,
            ],
        );
    };
    commit("base");
    git(&source, &["checkout", "-q", "-b", "retarget"]);
    fs::remove_file(source.join("Formula")).unwrap();
    std::os::unix::fs::symlink("pkg/deb", source.join("Formula")).unwrap();
    commit("retarget");
    git(&source, &["checkout", "-q", "main"]);
    let tool = tmp.path().join("tool");
    ravel(
        tmp.path(),
        &[
            "git",
            "import",
            source.to_str().unwrap(),
            "--checkout",
            "--checkout-safe-links",
            "--into",
            tool.to_str().unwrap(),
        ],
    );
    let base = ravel(&tool, &["show", "@"])["id"]
        .as_str()
        .unwrap()
        .to_owned();
    fs::write(tool.join("notes"), b"main work\n").unwrap();
    ravel(&tool, &["add", "notes"]);
    ravel(&tool, &["commit", "-m", "main work"]);
    let picked = ravel(&tool, &["cherry-pick", "retarget"]);
    assert_eq!(picked["phase"], "completed", "{picked}");
    assert_eq!(
        fs::read_link(tool.join("Formula")).unwrap(),
        Path::new("pkg/deb")
    );
    assert!(
        ravel(&tool, &["status"])["paths"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    let undo = ravel(
        &tool,
        &["op", "undo", picked["operation"].as_str().unwrap()],
    );
    assert_eq!(
        fs::read_link(tool.join("Formula")).unwrap(),
        Path::new("pkg/brew")
    );
    ravel(&tool, &["op", "redo", undo["operation"].as_str().unwrap()]);
    assert_eq!(
        fs::read_link(tool.join("Formula")).unwrap(),
        Path::new("pkg/deb")
    );
    assert_eq!(fs::read(tool.join("notes")).unwrap(), b"main work\n");
    ravel(&tool, &["verify", "--deep"]);

    // Rebase the link change from its own branch onto the other work.
    ravel(&tool, &["branch", "moved", "--from", "retarget"]);
    ravel(&tool, &["switch", "moved"]);
    assert_eq!(
        fs::read_link(tool.join("Formula")).unwrap(),
        Path::new("pkg/deb")
    );
    ravel(
        &tool,
        &["branch", "work", "--from", &format!("commit:{base}")],
    );
    ravel(&tool, &["switch", "work"]);
    fs::write(tool.join("other"), b"other\n").unwrap();
    ravel(&tool, &["add", "other"]);
    ravel(&tool, &["commit", "-m", "other work"]);
    ravel(&tool, &["switch", "moved"]);
    ravel(
        &tool,
        &[
            "rebase",
            "--base",
            &format!("commit:{base}"),
            "--onto",
            "work",
        ],
    );
    assert_eq!(
        fs::read_link(tool.join("Formula")).unwrap(),
        Path::new("pkg/deb")
    );
    assert_eq!(fs::read(tool.join("other")).unwrap(), b"other\n");
    assert!(
        ravel(&tool, &["status"])["paths"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let exported = tmp.path().join("exported.git");
    ravel(
        &tool,
        &[
            "git",
            "export",
            "--packed",
            "--into",
            exported.to_str().unwrap(),
        ],
    );
    git(&exported, &["fsck", "--strict"]);
    assert_eq!(git(&exported, &["show", "moved:Formula"]), "pkg/deb");
}
