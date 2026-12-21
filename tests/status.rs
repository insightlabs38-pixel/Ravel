use ravel::{repository::Repository, status::Change};
use std::fs;

#[test]
fn status_distinguishes_staged_working_and_untracked_state() {
    let dir = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(dir.path()).unwrap();
    let main = "main".parse().unwrap();
    fs::write(dir.path().join("staged"), b"before").unwrap();
    repo.stage_files(vec!["staged".parse().unwrap()]).unwrap();
    fs::write(dir.path().join("staged"), b"after").unwrap();
    fs::write(dir.path().join("stray"), b"untracked").unwrap();
    let rows = repo.status(&main, true).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(
        (&rows[0].path[..], rows[0].staged, rows[0].working),
        ("staged", Some(Change::Added), Some(Change::Modified))
    );
    assert_eq!(
        (&rows[1].path[..], rows[1].staged, rows[1].working),
        ("stray", None, Some(Change::Untracked))
    );
    assert_eq!(repo.status(&main, false).unwrap().len(), 1);
    fs::remove_file(dir.path().join("staged")).unwrap();
    assert_eq!(
        repo.status(&main, false).unwrap()[0].working,
        Some(Change::Deleted)
    );
}

#[cfg(unix)]
#[test]
fn status_does_not_follow_a_replacement_of_a_staged_ancestor() {
    let dir = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(dir.path()).unwrap();
    let main = "main".parse().unwrap();
    let sub = dir.path().join("sub");
    fs::create_dir(&sub).unwrap();
    fs::write(sub.join("file"), b"x").unwrap();
    repo.stage_files(vec!["sub/file".parse().unwrap()]).unwrap();
    fs::remove_file(sub.join("file")).unwrap();
    fs::remove_dir(&sub).unwrap();
    std::os::unix::fs::symlink(elsewhere.path(), sub).unwrap();
    let entries = repo.status(&main, false).unwrap();
    assert_eq!(entries[0].working, Some(Change::TypeChanged));
}

#[test]
fn native_ignore_prunes_only_untracked_paths_and_explains_ignored_roots() {
    use ravel::format::Identity;
    use std::process::Command;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let repo = Repository::initialize(root).unwrap();
    let branch = "main".parse().unwrap();
    fs::create_dir(root.join("cache")).unwrap();
    fs::create_dir(root.join("sub")).unwrap();
    fs::write(root.join("cache/tracked"), b"old").unwrap();
    repo.stage_files(vec!["cache/tracked".parse().unwrap()])
        .unwrap();
    repo.commit_staged(
        &branch,
        Identity {
            name: b"A".to_vec(),
            email: b"a@example.test".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        },
        b"base".to_vec(),
    )
    .unwrap();
    fs::write(
        root.join(".ravelignore"),
        "# portable literals\ncache/\n/build.log\n",
    )
    .unwrap();
    fs::write(root.join("cache/tracked"), b"new").unwrap();
    fs::write(root.join("cache/generated"), b"ignore").unwrap();
    fs::write(root.join("build.log"), b"ignore").unwrap();
    fs::write(root.join("sub/build.log"), b"not ignored").unwrap();
    let paths = repo.workspace_status(true).unwrap();
    assert!(
        paths
            .iter()
            .any(|v| v.path == "cache/tracked" && v.working == Some(Change::Modified))
    );
    assert!(
        paths
            .iter()
            .any(|v| v.path == "sub/build.log" && v.working == Some(Change::Untracked))
    );
    assert!(
        !paths
            .iter()
            .any(|v| v.path == "cache/generated" || v.path == "build.log")
    );
    let show = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--json")
        .arg("--at")
        .arg(root)
        .args(["status", "--ignored"])
        .output()
        .unwrap();
    assert!(show.status.success(), "{show:?}");
    let result: serde_json::Value = serde_json::from_slice(&show.stdout).unwrap();
    let rows = result["paths"].as_array().unwrap();
    assert!(
        rows.iter()
            .any(|v| v["path"] == "cache" && v["working"] == "ignored")
    );
    assert!(
        rows.iter()
            .any(|v| v["path"] == "build.log" && v["working"] == "ignored")
    );
    assert!(!rows.iter().any(|v| v["path"] == "cache/generated"));

    repo.stage_removals(&branch, vec!["cache/tracked".parse().unwrap()])
        .unwrap();
    let ordinary = repo.workspace_status(true).unwrap();
    let removed = ordinary.iter().find(|v| v.path == "cache/tracked").unwrap();
    assert_eq!(removed.staged, Some(Change::Deleted));
    assert_eq!(removed.working, None);
    let shown = repo.workspace_status_including_ignored().unwrap();
    let removed = shown.iter().find(|v| v.path == "cache/tracked").unwrap();
    assert_eq!(removed.staged, Some(Change::Deleted));
    assert_eq!(removed.working, Some(Change::Ignored));

    fs::write(root.join(".ravelignore"), "prefix*.log\n").unwrap();
    assert!(
        repo.workspace_status(true)
            .unwrap_err()
            .to_string()
            .contains("literal portable")
    );
    assert_eq!(repo.workspace_status(false).unwrap().len(), 1);
    assert!(root.join("cache/generated").is_file());
}

#[cfg(unix)]
#[test]
fn native_ignore_does_not_follow_a_symlink_configuration() {
    let root = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(root.path()).unwrap();
    fs::write(elsewhere.path().join("secret-config"), "do-not-read\n").unwrap();
    std::os::unix::fs::symlink(
        elsewhere.path().join("secret-config"),
        root.path().join(".ravelignore"),
    )
    .unwrap();
    let err = repo.workspace_status(true).unwrap_err();
    assert!(err.to_string().contains("ordinary root file"));
    assert!(repo.workspace_status(false).unwrap().is_empty());
}

#[cfg(unix)]
#[test]
fn status_treats_a_tracked_leaf_replaced_by_a_link_as_a_type_change() {
    let repo_dir = tempfile::tempdir().unwrap();
    let extra = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(repo_dir.path()).unwrap();
    let main = "main".parse().unwrap();
    let file = repo_dir.path().join("tracked");
    fs::write(&file, b"same bytes").unwrap();
    repo.stage_files(vec!["tracked".parse().unwrap()]).unwrap();
    fs::remove_file(&file).unwrap();
    fs::write(extra.path().join("ordinary"), b"same bytes").unwrap();
    std::os::unix::fs::symlink(extra.path().join("ordinary"), &file).unwrap();
    let rows = repo.status(&main, false).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].working, Some(Change::TypeChanged));
    assert!(fs::symlink_metadata(file).unwrap().is_symlink());
}

#[test]
fn clean_index_overlap_does_not_become_untracked_or_hide_edits() {
    use ravel::format::Identity;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let repo = Repository::initialize(root).unwrap();
    let branch = "main".parse().unwrap();
    fs::create_dir(root.join("src")).unwrap();
    let tracked = root.join("src/file");
    let removed = root.join("src/removed");
    fs::write(&tracked, b"before").unwrap();
    fs::write(&removed, b"old").unwrap();
    repo.stage_files(vec![
        "src/file".parse().unwrap(),
        "src/removed".parse().unwrap(),
    ])
    .unwrap();
    repo.commit_staged(
        &branch,
        Identity {
            name: b"A".to_vec(),
            email: b"a@example.test".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        },
        b"base".to_vec(),
    )
    .unwrap();
    repo.stage_files(vec!["src/file".parse().unwrap()]).unwrap();
    assert!(repo.workspace_status(false).unwrap().is_empty());
    assert!(repo.workspace_status(true).unwrap().is_empty());

    fs::write(&tracked, b"edited").unwrap(); // same file length as the exact indexed input
    repo.stage_removals(&branch, vec!["src/removed".parse().unwrap()])
        .unwrap();
    let tracked_only = repo.workspace_status(false).unwrap();
    let full = repo.workspace_status(true).unwrap();
    assert_eq!(tracked_only.len(), 2);
    assert_eq!(full.len(), 2);
    for rows in [&tracked_only, &full] {
        assert_eq!(rows[0].path, "src/file");
        assert_eq!(rows[0].staged, None);
        assert_eq!(rows[0].working, Some(Change::Modified));
        assert_eq!(rows[1].path, "src/removed");
        assert_eq!(rows[1].staged, Some(Change::Deleted));
    }
    assert_eq!(tracked_only[1].working, None);
    assert_eq!(full[1].working, Some(Change::Untracked));
}

#[test]
fn literal_scopes_match_exact_tracked_subset_without_exposing_other_rows() {
    use ravel::format::Identity;
    use std::process::Command;
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let repo = Repository::initialize(root).unwrap();
    let main = "main".parse().unwrap();
    for group in ["pkg", "pkg-other"] {
        fs::create_dir(root.join(group)).unwrap();
        fs::write(root.join(group).join("file"), b"before").unwrap();
        fs::write(root.join(group).join("removed"), b"retained").unwrap();
    }
    repo.stage_files(
        [
            "pkg/file",
            "pkg/removed",
            "pkg-other/file",
            "pkg-other/removed",
        ]
        .into_iter()
        .map(|path| path.parse().unwrap())
        .collect(),
    )
    .unwrap();
    repo.commit_staged(
        &main,
        Identity {
            name: b"Fixture".to_vec(),
            email: b"fixture@example.test".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        },
        b"scopes".to_vec(),
    )
    .unwrap();
    fs::write(root.join("pkg/file"), b"edited").unwrap();
    fs::write(root.join("pkg-other/file"), b"edited").unwrap();
    fs::write(root.join("pkg/added"), b"staged only").unwrap();
    fs::write(root.join("pkg/untracked"), b"untracked").unwrap();
    repo.stage_files(vec!["pkg/added".parse().unwrap()])
        .unwrap();
    repo.stage_removals(&main, vec!["pkg/removed".parse().unwrap()])
        .unwrap();
    let ordinary = repo.workspace_status(false).unwrap();
    let expected = serde_json::to_value(
        ordinary
            .iter()
            .filter(|p| p.path.starts_with("pkg/"))
            .collect::<Vec<_>>(),
    )
    .unwrap();
    let selection = ["pkg", "pkg/file", "pkg/added", "pkg"].map(|p| p.parse().unwrap());
    let result = repo.tracked_status_under(&selection).unwrap();
    assert_eq!(serde_json::to_value(&result).unwrap(), expected);
    assert_eq!(result.len(), 3);
    assert!(
        repo.tracked_status_under(&["pkg/missing".parse().unwrap()])
            .unwrap()
            .is_empty()
    );
    assert!(repo.tracked_status_under(&[]).is_err());
    let literal = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .args(["--json", "--at"])
        .arg(root)
        .args([
            "status",
            "--tracked-only",
            "--path",
            "pkg",
            "--path",
            "pkg/added",
        ])
        .output()
        .unwrap();
    assert!(literal.status.success());
    let reported: serde_json::Value = serde_json::from_slice(&literal.stdout).unwrap();
    assert_eq!(reported["paths"], expected);
    let scoped = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .args(["--json", "--at"])
        .arg(root)
        .args(["status", "--path", "pkg"])
        .output()
        .unwrap();
    assert!(scoped.status.success(), "{scoped:?}");
    let scanned: serde_json::Value = serde_json::from_slice(&scoped.stdout).unwrap();
    let complete = repo.workspace_status(true).unwrap();
    let expected = serde_json::to_value(
        complete
            .iter()
            .filter(|p| p.path.starts_with("pkg/"))
            .collect::<Vec<_>>(),
    )
    .unwrap();
    assert_eq!(scanned["paths"], expected);
    assert!(
        scanned["paths"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| { row["path"] == "pkg/untracked" && row["working"] == "untracked" })
    );
}

#[test]
fn scoped_untracked_status_preserves_literal_boundaries_and_ancestor_ignore_rules() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let repo = Repository::initialize(root).unwrap();
    for path in [
        "pkg/nested/file",
        "pkg/hidden/data",
        "pkg-other/file",
        "pkg/nested/ignore.log",
        "outside/data",
    ] {
        let target = root.join(path);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(target, path).unwrap();
    }
    fs::write(root.join(".ravelignore"), b"/pkg/hidden/\n**/ignore.log\n").unwrap();
    let view = |path: &str, ignored| {
        repo.workspace_status_under(&[path.parse().unwrap()], ignored)
            .unwrap()
            .into_iter()
            .map(|row| (row.path, row.working))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        view("pkg", false),
        [("pkg/nested/file".to_owned(), Some(Change::Untracked))]
    );
    assert_eq!(
        view("pkg", true),
        [
            ("pkg/hidden".to_owned(), Some(Change::Ignored)),
            ("pkg/nested/file".to_owned(), Some(Change::Untracked)),
            ("pkg/nested/ignore.log".to_owned(), Some(Change::Ignored)),
        ]
    );
    assert!(view("pkg/hidden/data", true).is_empty());
    assert_eq!(view("pkg/nested/file", true), view("pkg", false));
    assert!(view("pkg/missing", true).is_empty());
}

#[cfg(unix)]
#[test]
fn scoped_untracked_status_never_descends_aliases() {
    use std::os::unix::fs::symlink;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let repo = Repository::initialize(root).unwrap();
    fs::create_dir(root.join("good")).unwrap();
    fs::create_dir(root.join("bad")).unwrap();
    fs::write(root.join("good/file"), b"here").unwrap();
    fs::write(root.join("bad/nested"), b"elsewhere").unwrap();
    symlink("../bad", root.join("good/alias")).unwrap();
    let statuses = repo
        .workspace_status_under(&["good".parse().unwrap()], false)
        .unwrap();
    assert_eq!(
        statuses
            .iter()
            .map(|row| row.path.as_str())
            .collect::<Vec<_>>(),
        ["good/alias", "good/file"]
    );
    assert!(
        repo.workspace_status_under(&["good/alias/nested".parse().unwrap()], false)
            .unwrap()
            .is_empty()
    );
}

#[cfg(target_os = "linux")]
#[test]
fn scoped_untracked_status_refuses_invalid_selected_paths() {
    use std::{ffi::OsString, os::unix::ffi::OsStringExt};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let repo = Repository::initialize(root).unwrap();
    fs::create_dir(root.join("good")).unwrap();
    fs::create_dir(root.join("bad")).unwrap();
    fs::write(root.join("good/file"), b"here").unwrap();
    fs::write(
        root.join("bad").join(OsString::from_vec(vec![0xff])),
        b"elsewhere",
    )
    .unwrap();
    let rows = repo
        .workspace_status_under(&["good".parse().unwrap()], false)
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].path, "good/file");
    assert!(
        repo.workspace_status_under(&["bad".parse().unwrap()], false)
            .is_err()
    );
    assert!(repo.workspace_status(true).is_err());
}

#[test]
fn basename_ignore_keeps_tracked_files_and_recursive_stage_exact() {
    use ravel::format::Identity;
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    let repo = Repository::initialize(root).unwrap();
    let main = "main".parse().unwrap();
    let save = |path: &str, bytes: &[u8]| {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    };
    save("packages/core/target/checked", b"old");
    repo.stage_files(vec!["packages/core/target/checked".parse().unwrap()])
        .unwrap();
    repo.commit_staged(
        &main,
        Identity {
            name: b"Test".to_vec(),
            email: b"test@example.invalid".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        },
        b"base".to_vec(),
    )
    .unwrap();
    save(".ravelignore", b"**/target/\n**/.DS_Store\n");
    save("packages/core/target/checked", b"new");
    save("packages/core/target/cache", b"generated");
    save("packages/tools/.DS_Store", b"generated");
    save("packages/tools/target", b"a plain file");
    save("packages/ui/target/deep/a", b"generated");
    save("packages/ui/target-output/visible", b"source");
    // An ignored subtree can have a changed tracked entry, but status must
    // not enumerate its untracked leaves or hide that tracked entry.
    let shown = repo.workspace_status_including_ignored().unwrap();
    let paths: Vec<_> = shown
        .iter()
        .filter(|row| row.path.starts_with("packages/"))
        .map(|row| (row.path.as_str(), row.working))
        .collect();
    assert_eq!(
        paths,
        [
            ("packages/core/target", Some(Change::Ignored)),
            ("packages/core/target/checked", Some(Change::Modified)),
            ("packages/tools/.DS_Store", Some(Change::Ignored)),
            ("packages/tools/target", Some(Change::Untracked)),
            ("packages/ui/target", Some(Change::Ignored)),
            ("packages/ui/target-output/visible", Some(Change::Untracked)),
        ]
    );
    repo.stage_recursive(ravel::index::RecursiveAdd::Directories(vec![
        "packages".parse().unwrap(),
    ]))
    .unwrap();
    let staged = || {
        repo.staged_entries()
            .unwrap()
            .into_iter()
            .map(|row| row.path.as_str().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        staged(),
        [
            "packages/core/target/checked",
            "packages/tools/target",
            "packages/ui/target-output/visible",
        ]
    );
    repo.stage_files(vec!["packages/core/target/cache".parse().unwrap()])
        .unwrap();
    assert!(staged().iter().any(|p| p == "packages/core/target/cache"));
}

#[test]
fn opted_in_gitignore_matches_git_for_nested_rules_and_recursive_staging() {
    use ravel::{format::Identity, index::RecursiveAdd};
    use std::{collections::BTreeSet, process::Command};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    if !Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|r| r.status.success())
    {
        eprintln!("Git unavailable: ignore interoperability was not exercised.");
        return;
    }
    let git = |args: &[&str]| {
        Command::new("git")
            .current_dir(root)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", root.join("unused-git-config"))
            .args(["-c", "core.ignoreCase=false"])
            .args(args)
            .output()
            .unwrap()
    };
    assert!(git(&["init", "--quiet"]).status.success());
    let repo = Repository::initialize(root).unwrap();
    let main = "main".parse().unwrap();
    let files = [
        "drop.tmp",
        "keep.tmp",
        "sub/drop.tmp",
        "sub/keep.tmp",
        "sub/recover.tmp",
        "sub/deep/scratch3.txt",
        "root-only.log",
        "sub/root-only.log",
        "trimmed.log",
        "#tag",
        "generated/rescue.txt",
        "native-only.log",
        "tracked.tmp",
    ];
    for file in files {
        let path = root.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"fixture").unwrap();
    }
    fs::write(root.join(".gitignore"), b".ravel/\n*.tmp\n!keep.tmp\n/sub/**/scratch?.txt\n/root-only.log\ntrimmed.log   \n\\#tag\ngenerated/\n!generated/rescue.txt\n").unwrap();
    fs::write(root.join("sub/.gitignore"), b"keep.tmp\r\n!recover.tmp\r\n").unwrap();
    assert!(
        repo.status(&main, true)
            .unwrap()
            .iter()
            .any(|row| row.path == "sub/drop.tmp" && row.working == Some(Change::Untracked))
    );
    fs::write(root.join(".ravelignore"), b":gitignore\n/native-only.log\n").unwrap();

    repo.stage_files(vec!["tracked.tmp".parse().unwrap()])
        .unwrap();
    repo.commit_staged(
        &main,
        Identity {
            name: b"Fixture".to_vec(),
            email: b"fixture@example.test".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        },
        b"explicit tracked path".to_vec(),
    )
    .unwrap();
    fs::write(root.join("tracked.tmp"), b"tracked modification").unwrap();
    let status = repo.status(&main, true).unwrap();
    assert!(
        status
            .iter()
            .any(|row| row.path == "tracked.tmp" && row.working == Some(Change::Modified))
    );
    let mut expected = BTreeSet::new();
    for file in files {
        if matches!(file, "native-only.log" | "tracked.tmp") {
            continue;
        }
        let result = git(&["check-ignore", "--no-index", "--quiet", "--", file]);
        match result.status.code() {
            Some(0) => (),
            Some(1) => {
                expected.insert(file.to_owned());
            }
            _ => panic!("git check-ignore failed: {result:?}"),
        }
    }
    assert_eq!(
        expected,
        ["keep.tmp", "sub/recover.tmp", "sub/root-only.log"]
            .into_iter()
            .map(str::to_owned)
            .collect()
    );
    assert_eq!(
        status
            .iter()
            .filter(
                |row| row.working == Some(Change::Untracked) && files.contains(&row.path.as_str())
            )
            .map(|row| row.path.clone())
            .collect::<BTreeSet<_>>(),
        expected
    );

    let scoped = repo.stage_recursive(RecursiveAdd::Directories(vec![
        "generated".parse().unwrap(),
    ]));
    assert!(scoped.unwrap().is_empty());
    repo.stage_recursive(RecursiveAdd::Root).unwrap();
    expected.insert("tracked.tmp".into());
    assert_eq!(
        repo.staged_entries()
            .unwrap()
            .into_iter()
            .filter(|row| files.contains(&row.path.as_str()))
            .map(|row| row.path.as_str().to_owned())
            .collect::<BTreeSet<_>>(),
        expected
    );
}

#[test]
fn path_manifest_projects_one_snapshot_across_many_literal_scopes() {
    use std::io::Write as _;
    use std::process::{Command, Stdio};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let repo = ravel::repository::Repository::initialize(root).unwrap();
    fs::create_dir(root.join("a")).unwrap();
    fs::create_dir(root.join("a-else")).unwrap();
    let mut selected = Vec::new();
    for i in 0..80 {
        let name = format!("pick-{i:03}");
        fs::write(root.join(&name), b"original index bytes").unwrap();
        selected.push(name);
    }
    repo.stage_files(selected.iter().map(|s| s.parse().unwrap()).collect())
        .unwrap();
    fs::write(root.join("a/extra"), b"selected untracked").unwrap();
    fs::write(root.join("a-else/extra"), b"unselected untracked").unwrap();
    fs::write(root.join("pick-001"), b"changed after stage").unwrap();
    let mut manifest = selected.iter().rev().cloned().collect::<Vec<_>>();
    manifest.extend([
        "a".to_string(),
        "a/extra".to_string(),
        "pick-001".to_string(),
    ]);
    let bytes = manifest.join("\r\n");
    let run = |args: &[&str], input: &[u8]| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(root)
            .arg("--json")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        cmd.stdin.take().unwrap().write_all(input).unwrap();
        cmd.wait_with_output().unwrap()
    };
    let budget = bytes.len().to_string();
    let good = run(
        &[
            "status",
            "--paths-from",
            "-",
            "--paths-byte-budget",
            &budget,
        ],
        bytes.as_bytes(),
    );
    assert!(
        good.status.success(),
        "{}",
        String::from_utf8_lossy(&good.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&good.stdout).unwrap();
    let rows = report["paths"].as_array().unwrap();
    assert_eq!(rows.len(), 81);
    assert!(rows.iter().any(|p| p["path"] == "a/extra"));
    assert!(
        rows.iter()
            .any(|p| p["path"] == "pick-001" && !p["working"].is_null())
    );
    assert!(!rows.iter().any(|p| p["path"] == "a-else/extra"));

    let short = (bytes.len() - 1).to_string();
    for (args, input) in [
        (
            vec!["status", "--paths-from", "-", "--paths-byte-budget", &short],
            bytes.as_bytes(),
        ),
        (vec!["status", "--paths-from", "-"], &b"a\n../outside"[..]),
        (vec!["status", "--paths-from", "-"], &b""[..]),
    ] {
        let failed = run(&args, input);
        assert!(!failed.status.success());
        assert!(!failed.stdout.windows(7).any(|bytes| bytes == b"\"paths\""));
    }
}

#[test]
fn human_status_keeps_staged_and_working_columns_distinct() {
    use std::{fs, process::Command};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let run = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .current_dir(root)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    run(&["init"]);
    fs::write(root.join("tracked"), b"committed").unwrap();
    run(&["add", "tracked"]);
    run(&[
        "commit",
        "-m",
        "base",
        "--author-name",
        "A",
        "--author-email",
        "a@example.test",
    ]);
    fs::write(root.join("tracked"), b"staged").unwrap();
    run(&["add", "tracked"]);
    fs::write(root.join("tracked"), b"working").unwrap();
    fs::write(root.join("new"), b"new").unwrap();
    fs::write(root.join(".ravelignore"), b"ignored\n").unwrap();
    fs::write(root.join("ignored"), b"not discovered normally").unwrap();
    let human = run(&["status", "--ignored"]);
    assert!(human.lines().any(|line| line == "MM tracked"), "{human:?}");
    assert!(human.lines().any(|line| line == "?? new"), "{human:?}");
    assert!(human.lines().any(|line| line == "!! ignored"), "{human:?}");
    let json: serde_json::Value =
        serde_json::from_str(&run(&["--json", "status", "--ignored"])).unwrap();
    let tracked = json["paths"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["path"] == "tracked")
        .unwrap();
    assert_eq!(tracked["staged"], "modified");
    assert_eq!(tracked["working"], "modified");
}

#[test]
fn human_status_groups_wholly_untracked_directories_without_changing_json() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let run = |args: &[&str]| {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_ravel"))
            .current_dir(root)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    run(&["init"]);
    fs::create_dir_all(root.join("src/nested")).unwrap();
    fs::write(root.join("src/lib.rs"), b"tracked").unwrap();
    fs::write(root.join(".gitignore"), b"target\n").unwrap();
    run(&["add", "src/lib.rs", ".gitignore"]);
    run(&[
        "commit",
        "-m",
        "base",
        "--author-name",
        "A",
        "--author-email",
        "a@example.test",
    ]);
    for n in 0..50 {
        fs::create_dir_all(root.join(format!("target/debug/d{n}"))).unwrap();
        fs::write(root.join(format!("target/debug/d{n}/out")), b"build").unwrap();
    }
    fs::write(root.join("src/new.rs"), b"new").unwrap();
    fs::write(root.join("src/nested/a.rs"), b"a").unwrap();
    fs::write(root.join("src/nested/b.rs"), b"b").unwrap();
    let human = run(&["status"]);
    let lines: Vec<_> = human.lines().collect();
    assert_eq!(
        lines,
        ["?? src/nested/", "?? src/new.rs", "?? target/",],
        "{human}"
    );
    // A tracked directory with a new file is never folded into one row.
    assert!(!human.contains("?? src/\n"));
    // Machine output keeps every exact path.
    let json: serde_json::Value = serde_json::from_str(&run(&["--json", "status"])).unwrap();
    assert_eq!(json["paths"].as_array().unwrap().len(), 53);
    fs::write(root.join(".ravelignore"), b":gitignore\n").unwrap();
    let applied = run(&["status"]);
    assert!(!applied.contains("target"), "{applied}");
}
