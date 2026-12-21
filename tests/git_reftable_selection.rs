#![cfg(any(target_os = "linux", target_os = "macos", windows))]

use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn git(at: &Path, args: &[&str]) -> Vec<u8> {
    let out = Command::new("git")
        .current_dir(at)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", at.join("absent-config"))
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
        ])
        .args(args)
        .output()
        .unwrap();
    ok(out)
}

fn ravel(at: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ravel"))
        .current_dir(at)
        .args(args)
        .output()
        .unwrap()
}

fn ok(out: Output) -> Vec<u8> {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

#[test]
#[ignore = "requires local Git with reftable support"]
fn exact_reftable_manifest_captures_pins_not_prefixes_and_restores_offline() {
    for algorithm in ["sha1", "sha256"] {
        roundtrip(algorithm);
    }
}

fn roundtrip(algorithm: &str) {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let source = home.join("source.git");
    fs::create_dir(&source).unwrap();
    git(
        &source,
        &[
            "init",
            "--bare",
            "--ref-format=reftable",
            &format!("--object-format={algorithm}"),
            "-b",
            "trunk",
        ],
    );
    let work = home.join("work");
    fs::create_dir(&work).unwrap();
    git(
        &work,
        &[
            "init",
            &format!("--object-format={algorithm}"),
            "-b",
            "trunk",
        ],
    );
    git(&work, &["commit", "--allow-empty", "-m", "first"]);
    git(&work, &["tag", "-a", "keep", "-m", "exact tag"]);
    git(&work, &["commit", "--allow-empty", "-m", "second"]);
    git(&work, &["branch", "exact-"]);
    git(&work, &["branch", "prefix/descendant"]);
    git(
        &work,
        &[
            "push",
            "../source.git",
            "trunk",
            "exact-",
            "prefix/descendant",
            "refs/tags/keep",
        ],
    );
    git(
        &source,
        &["symbolic-ref", "refs/heads/alias", "refs/heads/trunk"],
    );

    let inventory = || {
        fs::read_dir(source.join("reftable"))
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                (entry.file_name(), fs::read(entry.path()).unwrap())
            })
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let before = inventory();
    let mut select = vec!["git", "capture-ref-set", "source.git", "--head", "trunk"];
    assert!(!ravel(home, &select).status.success());
    select.extend(["--reftable", "--branch", "exact-", "--tag", "keep"]);
    let receipt = ok(ravel(home, &select));
    let selected: Value = serde_json::from_slice(&receipt).unwrap();
    assert_eq!(selected["algorithm"], algorithm);
    assert_eq!(selected["branches"].as_array().unwrap().len(), 2);
    assert_eq!(selected["tags"].as_array().unwrap().len(), 1);
    let keep = git(&source, &["rev-parse", "refs/tags/keep"]);
    assert_eq!(
        selected["tags"][0]["oid"],
        String::from_utf8_lossy(&keep).trim()
    );
    for name in ["prefix", "alias"] {
        let rejected = ravel(
            home,
            &[
                "git",
                "capture-ref-set",
                "source.git",
                "--reftable",
                "--head",
                "trunk",
                "--branch",
                name,
            ],
        );
        assert!(!rejected.status.success());
        assert!(rejected.stdout.is_empty());
    }
    assert_eq!(before, inventory());

    fs::write(home.join("pins.json"), receipt).unwrap();
    let current = git(&source, &["rev-parse", "trunk"]);
    let old = git(&source, &["rev-parse", "trunk^"]);
    git(
        &source,
        &[
            "update-ref",
            "refs/heads/trunk",
            String::from_utf8_lossy(&old).trim(),
        ],
    );
    let bridge = home.join("bridge-receiver");
    fs::create_dir(&bridge).unwrap();
    ok(ravel(&bridge, &["init"]));
    fs::write(bridge.join("local-note"), b"leave this untouched").unwrap();
    let old_git = std::str::from_utf8(&old).unwrap().trim();
    let current_git = std::str::from_utf8(&current).unwrap().trim();
    let attempt = |git_tip: &str, extra: &[&str]| {
        let mut args = vec![
            "--json",
            "git",
            "bridge-fetch",
            source.to_str().unwrap(),
            "--branch",
            "trunk",
            "--expect-git",
            git_tip,
            "--into",
            "tracking",
        ];
        args.extend_from_slice(extra);
        ravel(&bridge, &args)
    };
    let before_bridge = inventory();
    assert!(!attempt(old_git, &["--plan"]).status.success());
    let preview: Value =
        serde_json::from_slice(&ok(attempt(old_git, &["--reftable", "--plan"]))).unwrap();
    assert_eq!(preview["bridge"]["published"], false);
    let accepted: Value = serde_json::from_slice(&ok(attempt(old_git, &["--reftable"]))).unwrap();
    assert_eq!(
        accepted["bridge"]["native_tip"],
        preview["bridge"]["native_tip"]
    );
    assert_eq!(accepted["bridge"]["published"], true);
    assert_eq!(inventory(), before_bridge);
    let tracked = accepted["bridge"]["native_tip"].as_str().unwrap();
    git(&source, &["update-ref", "refs/heads/trunk", current_git]);
    let after_move = inventory();
    assert!(
        !attempt(old_git, &["--reftable", "--expect-local", tracked])
            .status
            .success()
    );
    let next: Value = serde_json::from_slice(&ok(attempt(
        current_git,
        &["--reftable", "--expect-local", tracked, "--reuse-boundary"],
    )))
    .unwrap();
    assert_eq!(next["bridge"]["git_tip"], current_git);
    assert_eq!(next["bridge"]["reused_boundary"]["git_commit"], old_git);
    assert_eq!(inventory(), after_move);
    assert_eq!(
        fs::read(bridge.join("local-note")).unwrap(),
        b"leave this untouched"
    );
    let receive = home.join("outbound.git");
    fs::create_dir(&receive).unwrap();
    git(
        &receive,
        &[
            "init",
            "--bare",
            "--ref-format=reftable",
            &format!("--object-format={algorithm}"),
            "-b",
            "target",
        ],
    );
    git(
        &receive,
        &[
            "fetch",
            "--no-tags",
            "../source.git",
            &format!("{old_git}:refs/heads/target"),
        ],
    );
    git(
        &receive,
        &["symbolic-ref", "refs/heads/alias", "refs/heads/target"],
    );
    let next_native = next["bridge"]["native_tip"].as_str().unwrap();
    let outbound = |branch: &str, extra: &[&str]| {
        let mut args = vec![
            "--json",
            "git",
            "bridge-push",
            receive.to_str().unwrap(),
            "--branch",
            branch,
            "--from",
            "branch:tracking",
            "--expect-native",
            next_native,
            "--expect-git",
            old_git,
        ];
        args.extend_from_slice(extra);
        ravel(&bridge, &args)
    };
    assert!(!outbound("target", &["--plan"]).status.success());
    assert!(
        !outbound("alias", &["--reftable", "--plan"])
            .status
            .success()
    );
    let before_objects = git(&receive, &["count-objects", "-v"]);
    let planned: Value =
        serde_json::from_slice(&ok(outbound("target", &["--reftable", "--plan"]))).unwrap();
    assert_eq!(planned["bridge"]["git_tip"], current_git);
    assert_eq!(planned["bridge"]["published"], false);
    assert_eq!(git(&receive, &["count-objects", "-v"]), before_objects);
    assert_eq!(git(&receive, &["rev-parse", "HEAD"]), old);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let hook = receive.join("hooks/reference-transaction");
        fs::write(&hook, b"#!/bin/sh\nprintf invoked > bridge-hook-ran\n").unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        let hook_refusal = outbound("target", &["--reftable"]);
        assert!(!hook_refusal.status.success());
        assert!(String::from_utf8_lossy(&hook_refusal.stderr).contains("transaction hook"));
        assert_eq!(git(&receive, &["count-objects", "-v"]), before_objects);
        assert_eq!(git(&receive, &["rev-parse", "HEAD"]), old);
        assert!(!receive.join("bridge-hook-ran").exists());
        fs::remove_file(&hook).unwrap();
        let applied: Value =
            serde_json::from_slice(&ok(outbound("target", &["--reftable"]))).unwrap();
        assert!(!receive.join("bridge-hook-ran").exists());
        assert_eq!(applied["bridge"]["published"], true);
        assert_eq!(git(&receive, &["rev-parse", "HEAD"]), current);
        assert_eq!(
            git(&receive, &["symbolic-ref", "refs/heads/alias"]),
            b"refs/heads/target\n"
        );
        assert!(!outbound("target", &["--reftable"]).status.success());
        git(&receive, &["fsck", "--strict"]);
        git(&receive, &["refs", "verify", "--strict"]);
    }

    git(&source, &["update-ref", "refs/heads/trunk", old_git]);

    ok(ravel(
        home,
        &[
            "git",
            "import",
            "source.git",
            "--ref-set",
            "pins.json",
            "--into",
            "native",
        ],
    ));
    fs::rename(&source, home.join("offline.git")).unwrap();
    ok(ravel(
        home,
        &[
            "--at",
            "native",
            "git",
            "export",
            "--algorithm",
            algorithm,
            "--into",
            "result.git",
            "--reftable",
        ],
    ));
    let result = home.join("result.git");
    assert_eq!(git(&result, &["rev-parse", "HEAD"]), current);
    assert_eq!(git(&result, &["rev-parse", "refs/tags/keep"]), keep);
    git(&result, &["fsck", "--strict"]);
    git(&result, &["refs", "verify", "--strict"]);
}

#[test]
#[ignore = "requires local Git with reftable support"]
fn linked_reftable_bridge_checks_the_logical_worktree_head_not_the_stub() {
    let tmp = tempfile::tempdir().unwrap();
    for algorithm in ["sha1", "sha256"] {
        let at = tmp.path().join(algorithm);
        let source = at.join("source");
        let linked = at.join("linked");
        let native = at.join("native");
        fs::create_dir_all(&source).unwrap();
        fs::create_dir(&native).unwrap();
        git(
            &source,
            &[
                "init",
                "--ref-format=reftable",
                &format!("--object-format={algorithm}"),
                "-b",
                "main",
            ],
        );
        git(&source, &["commit", "--allow-empty", "-m", "common base"]);
        let base = String::from_utf8(git(&source, &["rev-parse", "HEAD"])).unwrap();
        git(
            &source,
            &[
                "worktree",
                "add",
                "-b",
                "linked-review",
                linked.to_str().unwrap(),
            ],
        );
        let admin = source.join(".git/worktrees/linked");
        assert_eq!(
            fs::read_to_string(admin.join("HEAD")).unwrap().trim(),
            "ref: refs/heads/.invalid"
        );
        assert_eq!(
            String::from_utf8(git(&linked, &["symbolic-ref", "HEAD"]))
                .unwrap()
                .trim(),
            "refs/heads/linked-review"
        );
        fs::write(linked.join("pinned.txt"), b"exact linked reftable body").unwrap();
        git(&linked, &["add", "pinned.txt"]);
        git(&linked, &["commit", "-m", "independent linked tip"]);
        let head = String::from_utf8(git(&linked, &["rev-parse", "HEAD"])).unwrap();
        ok(ravel(&native, &["init"]));
        let request = |branch: &str, tip: &str, previous: Option<&str>| {
            let mut args = vec![
                "--json",
                "git",
                "bridge-fetch",
                linked.to_str().unwrap(),
                "--linked-common",
                source.to_str().unwrap(),
                "--reftable",
                "--branch",
                branch,
                "--expect-git",
                tip,
                "--into",
                "incoming",
            ];
            if let Some(previous) = previous {
                args.extend(["--expect-local", previous, "--reuse-boundary"]);
            }
            ravel(&native, &args)
        };
        assert!(!request("main", base.trim(), None).status.success());
        let direct_import = |dest: &Path, selectors: &[&str]| {
            let mut args = vec![
                "--json",
                "git",
                "import",
                linked.to_str().unwrap(),
                "--linked-common",
                source.to_str().unwrap(),
                "--reftable",
                "--checkout",
                "--into",
                dest.to_str().unwrap(),
            ];
            args.extend(selectors);
            ravel(&at, &args)
        };
        let scratch = at.join("check-scratch");
        fs::create_dir(&scratch).unwrap();
        let direct_check = |selectors: &[&str]| {
            let mut args = vec![
                "--json",
                "git",
                "check",
                linked.to_str().unwrap(),
                "--linked-common",
                source.to_str().unwrap(),
                "--reftable",
                "--packed",
                "--scratch",
                scratch.to_str().unwrap(),
            ];
            args.extend(selectors);
            let result = ravel(&at, &args);
            assert_eq!(fs::read_dir(&scratch).unwrap().count(), 0);
            result
        };
        let checked: Value =
            serde_json::from_slice(&ok(direct_check(&["--branch", "linked-review"]))).unwrap();
        assert_eq!(checked["check"]["exact_ref_roundtrip"], true);
        assert_eq!(checked["check"]["selection"]["head"], "linked-review");
        assert!(!direct_check(&["--branch", "main"]).status.success());
        assert!(
            !direct_check(&["--from-commit", head.trim()])
                .status
                .success()
        );
        let wrong_branch = at.join("wrong-linked-branch");
        assert!(
            !direct_import(&wrong_branch, &["--branch", "main"])
                .status
                .success()
        );
        assert!(!wrong_branch.exists());
        let wrong_detached = at.join("attached-is-not-detached");
        assert!(
            !direct_import(&wrong_detached, &["--from-commit", head.trim()])
                .status
                .success()
        );
        assert!(!wrong_detached.exists());
        let attached = at.join("direct-attached");
        let direct: Value = serde_json::from_slice(&ok(direct_import(&attached, &[]))).unwrap();
        assert_eq!(direct["import"]["head"], "linked-review");
        assert_eq!(direct["import"]["branches"], 1);
        assert_eq!(
            fs::read(attached.join("pinned.txt")).unwrap(),
            b"exact linked reftable body"
        );

        let initial: Value =
            serde_json::from_slice(&ok(request("linked-review", head.trim(), None))).unwrap();
        assert_eq!(initial["bridge"]["git_tip"], head.trim());
        let previous = initial["bridge"]["native_tip"].as_str().unwrap();
        fs::write(linked.join("pinned.txt"), b"next exact body").unwrap();
        git(&linked, &["add", "pinned.txt"]);
        git(&linked, &["commit", "-m", "advance linked reftable"]);
        let next = String::from_utf8(git(&linked, &["rev-parse", "HEAD"])).unwrap();
        git(&linked, &["checkout", "--detach"]);
        assert!(
            !request("linked-review", next.trim(), Some(previous))
                .status
                .success()
        );
        fs::write(linked.join("pinned.txt"), b"dirty detached bytes").unwrap();
        let detached_controls = ["HEAD", "commondir", "gitdir", "index"]
            .map(|name| fs::read(admin.join(name)).unwrap());
        let implicit = at.join("implicit-detached");
        assert!(!direct_import(&implicit, &[]).status.success() && !implicit.exists());
        let wrong_pin = at.join("wrong-detached-pin");
        assert!(
            !direct_import(&wrong_pin, &["--from-commit", head.trim()])
                .status
                .success()
        );
        assert!(!wrong_pin.exists());
        assert!(!direct_check(&[]).status.success());
        assert!(
            !direct_check(&["--from-commit", head.trim()])
                .status
                .success()
        );
        let checked: Value =
            serde_json::from_slice(&ok(direct_check(&["--from-commit", next.trim()]))).unwrap();
        assert_eq!(checked["check"]["exact_ref_roundtrip"], true);
        assert_eq!(checked["check"]["exact_input_commit"], next.trim());
        let detached = at.join("direct-detached");
        let direct: Value = serde_json::from_slice(&ok(direct_import(
            &detached,
            &["--from-commit", next.trim()],
        )))
        .unwrap();
        assert_eq!(direct["import"]["head"], "main");
        assert_eq!(direct["import"]["branches"], 1);
        assert_eq!(
            fs::read(detached.join("pinned.txt")).unwrap(),
            b"next exact body"
        );
        assert_eq!(
            fs::read(linked.join("pinned.txt")).unwrap(),
            b"dirty detached bytes"
        );
        assert_eq!(
            detached_controls,
            ["HEAD", "commondir", "gitdir", "index"]
                .map(|name| fs::read(admin.join(name)).unwrap())
        );
        let roundtrip = at.join("direct-reftable-return");
        ok(ravel(
            &detached,
            &[
                "git",
                "export",
                "--algorithm",
                algorithm,
                "--reftable",
                "--into",
                roundtrip.to_str().unwrap(),
            ],
        ));
        assert_eq!(
            git(&roundtrip, &["rev-parse", "refs/heads/main"]),
            next.as_bytes()
        );
        git(&roundtrip, &["fsck", "--strict"]);
        git(&linked, &["checkout", "linked-review"]);
        let controls = ["HEAD", "commondir", "gitdir", "index"]
            .map(|name| fs::read(admin.join(name)).unwrap());
        fs::write(linked.join("pinned.txt"), b"dirty worktree body").unwrap();
        let updated: Value =
            serde_json::from_slice(&ok(request("linked-review", next.trim(), Some(previous))))
                .unwrap();
        assert_eq!(updated["bridge"]["git_tip"], next.trim());
        assert_eq!(
            updated["bridge"]["reused_boundary"]["git_commit"],
            head.trim()
        );
        assert_eq!(
            controls,
            ["HEAD", "commondir", "gitdir", "index"]
                .map(|name| fs::read(admin.join(name)).unwrap())
        );
        assert_eq!(
            fs::read(linked.join("pinned.txt")).unwrap(),
            b"dirty worktree body"
        );
        assert_eq!(git(&source, &["rev-parse", "HEAD"]), base.as_bytes());
        ok(ravel(&native, &["verify", "--deep"]));
        let exported = at.join("returned.git");
        ok(ravel(
            &native,
            &[
                "git",
                "export",
                "--from",
                "incoming",
                "--branch",
                "out",
                "--algorithm",
                algorithm,
                "--reftable",
                "--into",
                exported.to_str().unwrap(),
            ],
        ));
        assert_eq!(
            git(&exported, &["rev-parse", "refs/heads/out"]),
            next.as_bytes()
        );
        assert_eq!(
            git(&exported, &["show", "out:pinned.txt"]),
            b"next exact body"
        );
        git(&exported, &["refs", "verify", "--strict"]);
        git(&exported, &["fsck", "--strict"]);
    }
}
