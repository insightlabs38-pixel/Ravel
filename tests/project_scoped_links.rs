#![cfg(any(target_os = "linux", target_os = "macos", windows))]

use ravel::{
    format::Identity,
    project::{ComponentSpec, Project},
    repository::Repository,
};
use serde_json::Value;
use std::{collections::BTreeMap, fs, path::Path, process::Command};

#[test]
fn scoped_project_links_need_complete_owner_targets_and_publish_together() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let source = root.join("source");
    let other = root.join("other");
    let project_root = root.join("project");
    for path in [&source, &other, &project_root] {
        fs::create_dir(path).unwrap();
    }
    fs::create_dir(source.join("docs")).unwrap();
    fs::write(source.join("docs/config"), b"pinned config").unwrap();
    fs::write(source.join("docs/notes"), b"pinned notes").unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("docs/config", source.join("file-link")).unwrap();
        std::os::unix::fs::symlink("docs", source.join("directory-link")).unwrap();
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::{symlink_dir, symlink_file};
        if let Err(error) = symlink_file("docs\\config", source.join("file-link"))
            .and_then(|()| symlink_dir("docs", source.join("directory-link")))
        {
            if error.raw_os_error() == Some(1314)
                && std::env::var_os("RAVEL_REQUIRE_WINDOWS_LINKS").is_none()
            {
                return;
            }
            panic!(
                "native scoped Project fixture requires checked file and directory links: {error}"
            );
        }
    }
    let who = Identity {
        name: b"Fixture".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let main = "main".parse().unwrap();
    let app = Repository::initialize(&source).unwrap();
    app.stage_files_and_links(
        ["file-link", "directory-link", "docs/notes", "docs/config"]
            .map(|row| row.parse().unwrap())
            .to_vec(),
    )
    .unwrap();
    let head = app
        .commit_staged(&main, who.clone(), b"scoped links".to_vec())
        .unwrap();
    fs::write(other.join("readme"), b"other owner").unwrap();
    let unused = Repository::initialize(&other).unwrap();
    unused.stage_files(vec!["readme".parse().unwrap()]).unwrap();
    unused
        .commit_staged(&main, who, b"independent data".to_vec())
        .unwrap();
    let project = Project::initialize(&project_root, "scoped-links").unwrap();
    for (name, mount, repo) in [("app", "apps/editor", &app), ("lib", "deps/lib", &unused)] {
        project
            .add_component(
                repo,
                ComponentSpec {
                    name: name.into(),
                    mount: mount.into(),
                    role: "source".into(),
                    requires: vec![],
                },
            )
            .unwrap();
    }
    let draft = project
        .prepare_snapshot(&main, None, &BTreeMap::new())
        .unwrap();
    let snapshot = project.resume_snapshot(draft.operation).unwrap();
    project
        .create_workspace("review", &snapshot.id.to_string().parse().unwrap())
        .unwrap();
    drop(unused);
    fs::rename(other, root.join("other-offline")).unwrap();

    fs::write(source.join("docs/config"), b"uncommitted config").unwrap();
    fs::remove_file(source.join("file-link")).unwrap();
    let run = |destination: &Path, flags: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .args(["--json", "--at"])
            .arg(&project_root)
            .args(["project", "workspace", "materialize", "review", "--into"])
            .arg(destination)
            .args(flags)
            .output()
            .unwrap()
    };
    for (name, flags) in [
        (
            "no-policy",
            vec![
                "--select",
                "apps/editor/file-link",
                "--select",
                "apps/editor/docs/config",
            ],
        ),
        (
            "absent-file",
            vec!["--safe-links", "--select", "apps/editor/file-link"],
        ),
        (
            "partial-folder",
            vec![
                "--safe-links",
                "--select",
                "apps/editor/directory-link",
                "--select",
                "apps/editor/docs/config",
            ],
        ),
    ] {
        let path = root.join(name);
        let denied = run(&path, &flags);
        assert!(!denied.status.success() && !path.exists(), "{denied:?}");
    }
    let direct = root.join("direct");
    let flags = [
        "--safe-links",
        "--select",
        "apps/editor/file-link",
        "--select",
        "apps/editor/directory-link",
        "--select",
        "apps/editor/docs",
    ];
    let output = run(&direct, &flags);
    assert!(output.status.success(), "{output:?}");
    let parsed: Value = serde_json::from_slice(&output.stdout).unwrap();
    let report = &parsed["workspace_export"];
    assert_eq!(report["snapshot"], snapshot.id.to_string());
    assert_eq!(report["components"].as_array().unwrap().len(), 1);
    assert_eq!(report["components"][0]["checked_links"], 2);
    assert_eq!(
        report["components"][0]["materialized"]["commit"],
        head.to_string()
    );
    assert!(!direct.join("deps").exists());

    let list = root.join("manifest");
    fs::write(
        &list,
        "apps/editor/file-link\napps/editor/directory-link\napps/editor/docs\n",
    )
    .unwrap();
    let via_manifest = root.join("via-manifest");
    let verified = run(
        &via_manifest,
        &["--safe-links", "--paths-from", list.to_str().unwrap()],
    );
    assert!(verified.status.success(), "{verified:?}");
    let parsed: Value = serde_json::from_slice(&verified.stdout).unwrap();
    assert_eq!(parsed["workspace_export"]["manifest_selection"]["paths"], 3);
    for tree in [direct, via_manifest] {
        let mount = tree.join("apps/editor");
        assert!(
            mount
                .join("file-link")
                .symlink_metadata()
                .unwrap()
                .is_symlink()
        );
        assert!(
            mount
                .join("directory-link")
                .symlink_metadata()
                .unwrap()
                .is_symlink()
        );
        assert_eq!(fs::read(mount.join("file-link")).unwrap(), b"pinned config");
        assert_eq!(
            fs::read(mount.join("directory-link/notes")).unwrap(),
            b"pinned notes"
        );
        assert!(!run(&tree, &flags).status.success());
    }
    assert_eq!(app.read_branch(&main).unwrap(), Some(head));
    assert!(app.staged_entries().unwrap().is_empty());
    assert_eq!(
        fs::read(source.join("docs/config")).unwrap(),
        b"uncommitted config"
    );
    assert!(source.join("file-link").symlink_metadata().is_err());
}
