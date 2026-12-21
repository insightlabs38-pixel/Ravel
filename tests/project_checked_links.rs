#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::{fs, path::Path, process::Command};

fn cli(at: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_ravel"))
        .args(["--at", at.to_str().unwrap()])
        .args(args)
        .output()
        .unwrap()
}

fn ok(at: &Path, args: &[&str]) {
    let out = cli(at, args);
    assert!(out.status.success(), "{args:?}: {out:?}");
}

fn json(at: &Path, args: &[&str]) -> serde_json::Value {
    let out = cli(at, &[&["--json"], args].concat());
    assert!(out.status.success(), "{args:?}: {out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

/// A component imported with a checked link can still be composed into a
/// Project CI workspace; the link is recreated inside its component mount.
#[test]
fn project_ci_materializes_a_component_with_a_checked_link() {
    if Command::new("git").arg("--version").output().is_err() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("upstream");
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(&source)
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
    };
    fs::create_dir_all(source.join("pkg")).unwrap();
    git(&["init", "-q", "--initial-branch=main"]);
    fs::write(source.join("pkg/data"), b"linked bytes\n").unwrap();
    std::os::unix::fs::symlink("pkg/data", source.join("alias")).unwrap();
    fs::write(
        source.join("ci.toml"),
        "schema=1\nname='ci'\n[[tasks]]\nname='read'\nargv=['/bin/sh','-c','test -L tool/alias && cat tool/alias | grep -q linked && cat tool/alias > out.txt']\noutputs=['out.txt']\n",
    )
    .unwrap();
    git(&["add", "-A"]);
    git(&[
        "-c",
        "user.name=U",
        "-c",
        "user.email=u@example.test",
        "commit",
        "-qm",
        "link",
    ]);
    let tool = tmp.path().join("tool");
    ok(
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
    let project = tmp.path().join("project");
    fs::create_dir(&project).unwrap();
    ok(&project, &["project", "init", "linked"]);
    ok(
        &project,
        &[
            "project",
            "component",
            "add",
            "tool",
            "--repo",
            tool.to_str().unwrap(),
            "--mount",
            "tool",
        ],
    );
    ok(&project, &["project", "snapshot", "create"]);
    let run = json(
        &project,
        &[
            "pipeline",
            "run",
            "ci.toml",
            "--snapshot",
            "main",
            "--component",
            "tool",
            "--trusted-host",
        ],
    );
    assert_eq!(run["run"]["state"], "succeeded", "{run}");
}

/// A fresh standalone Run independently verifies the pinned link-bearing source.
#[test]
fn isolated_ci_preserves_file_and_directory_links_in_each_task_copy() {
    if Command::new("git").arg("--version").output().is_err() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("upstream");
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(&source)
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
    };
    fs::create_dir_all(source.join("pkg")).unwrap();
    git(&["init", "-q", "--initial-branch=main"]);
    fs::write(source.join("pkg/data"), b"linked bytes\n").unwrap();
    std::os::unix::fs::symlink("pkg/data", source.join("alias")).unwrap();
    fs::create_dir_all(source.join("pkg/dir")).unwrap();
    fs::write(source.join("pkg/dir/page"), b"linked bytes\n").unwrap();
    std::os::unix::fs::symlink("pkg/dir", source.join("directory-alias")).unwrap();
    fs::write(
        source.join("ci.toml"),
        concat!("schema=1\nname='ci'\nisolated_jobs=2\n",
          "[[tasks]]\nname='left'\nargv=['/bin/sh','-ec','test -L alias && cat alias | grep -q linked && cat alias > file.txt']\noutputs=['file.txt']\n",
          "[[tasks]]\nname='right'\nargv=['/bin/sh','-ec','test -L directory-alias && cat directory-alias/page > directory.txt']\noutputs=['directory.txt']\n",
          "[[tasks]]\nname='combine'\nneeds=['left','right']\nargv=['/bin/sh','-ec','cmp file.txt directory.txt && cp file.txt combined.txt']\noutputs=['combined.txt']\n"
        ),
    )
    .unwrap();
    git(&["add", "-A"]);
    git(&[
        "-c",
        "user.name=U",
        "-c",
        "user.email=u@example.test",
        "commit",
        "-qm",
        "link",
    ]);
    let tool = tmp.path().join("tool");
    ok(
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
    fs::write(tool.join("pkg/data"), b"dirty worktree bytes\n").unwrap();
    let run = json(&tool, &["pipeline", "run", "ci.toml", "--trusted-host"]);
    assert_eq!(run["run"]["state"], "succeeded", "{run}");
}

/// A fresh standalone Run independently verifies the pinned link-bearing source.
#[test]
fn standalone_ci_materializes_checked_links_without_using_worktree_bytes() {
    if Command::new("git").arg("--version").output().is_err() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("upstream");
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(&source)
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
    };
    fs::create_dir_all(source.join("pkg")).unwrap();
    git(&["init", "-q", "--initial-branch=main"]);
    fs::write(source.join("pkg/data"), b"linked bytes\n").unwrap();
    std::os::unix::fs::symlink("pkg/data", source.join("alias")).unwrap();
    fs::write(
        source.join("ci.toml"),
        "schema=1\nname='ci'\n[[tasks]]\nname='read'\nargv=['/bin/sh','-c','test -L alias && cat alias | grep -q linked && cat alias > out.txt']\noutputs=['out.txt']\n",
    )
    .unwrap();
    git(&["add", "-A"]);
    git(&[
        "-c",
        "user.name=U",
        "-c",
        "user.email=u@example.test",
        "commit",
        "-qm",
        "link",
    ]);
    let tool = tmp.path().join("tool");
    ok(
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
    fs::write(tool.join("pkg/data"), b"dirty worktree bytes\n").unwrap();
    let run = json(&tool, &["pipeline", "run", "ci.toml", "--trusted-host"]);
    assert_eq!(run["run"]["state"], "succeeded", "{run}");
}
