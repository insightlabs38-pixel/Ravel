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

    fs::write(root.join(".ravelignore"), "*.log\n").unwrap();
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
    let require = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(root)
        .args(["status", "--path", "pkg"])
        .output()
        .unwrap();
    assert!(!require.status.success());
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
