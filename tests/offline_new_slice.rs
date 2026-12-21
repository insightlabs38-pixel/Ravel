use ravel::{
    format::Identity,
    project::{ComponentSpec, Project},
    repository::Repository,
    selector::Revision,
    snapshots::SnapshotSelector,
};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

fn cli(at: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(at)
        .arg("--json")
        .args(args)
        .output()
        .unwrap()
}

fn result(out: Output) -> Value {
    assert!(out.status.success(), "{out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

fn identity() -> Identity {
    Identity {
        name: b"Fixture".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 0,
        offset_minutes: 0,
    }
}

fn owner(root: &Path, name: &str) -> (PathBuf, Repository) {
    let local = root.join(name);
    fs::create_dir(&local).unwrap();
    let repo = Repository::initialize(&local).unwrap();
    fs::create_dir(local.join("src")).unwrap();
    fs::write(local.join("src/Keep.txt"), b"baseline").unwrap();
    repo.stage_files(vec!["src/Keep.txt".parse().unwrap()])
        .unwrap();
    repo.commit_staged(
        &"main".parse().unwrap(),
        identity(),
        b"checked baseline".to_vec(),
    )
    .unwrap();
    (local, repo)
}

#[test]
fn exact_additions_are_optional_offline_files_never_subtrees() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let (repo_dir, repo) = owner(root, "owner");
    let branch = "main".parse().unwrap();
    let base = repo.read_branch(&branch).unwrap().unwrap().to_string();
    let slice = root.join("slice");
    let request = [
        "patch",
        "slice",
        "--from",
        &base,
        "--path",
        "src/new.txt",
        "--path",
        "optional.txt",
        "--into",
        slice.to_str().unwrap(),
        "--portable",
    ];
    assert!(!cli(&repo_dir, &request).status.success());
    assert!(!slice.exists());
    for paths in [
        vec!["src/keep.TXT"],
        vec!["src/Keep.txt/blocked"],
        vec!["absent-parent/new"],
        vec!["src/New.txt", "src/new.TXT"],
    ] {
        let mut bad = vec![
            "patch",
            "slice",
            "--from",
            &base,
            "--allow-missing",
            "--into",
            slice.to_str().unwrap(),
        ];
        for path in paths {
            bad.extend(["--path", path]);
        }
        let failure = cli(&repo_dir, &bad);
        assert!(!failure.status.success(), "{failure:?}");
        assert!(!slice.exists());
    }
    let mut request = request.to_vec();
    request.push("--allow-missing");
    let made = result(cli(&repo_dir, &request))["edit_slice"].clone();
    assert_eq!(
        made["absent_paths"],
        serde_json::json!(["optional.txt", "src/new.txt"])
    );
    assert!(slice.join("files/src").is_dir());
    assert!(!slice.join("files/src/Keep.txt").exists());
    let offline = root.join("owner-offline");
    fs::rename(&repo_dir, &offline).unwrap();
    let file = root.join("addition.rvp");
    let capture = [
        "patch",
        "capture-slice",
        slice.to_str().unwrap(),
        "--expect-slice",
        made["id"].as_str().unwrap(),
        "--offline",
        "--into",
        file.to_str().unwrap(),
    ];
    let new = slice.join("files/src/new.txt");
    fs::create_dir(&new).unwrap();
    fs::write(new.join("unexpected"), b"not authorized").unwrap();
    assert!(!cli(root, &capture).status.success());
    assert!(!file.exists());
    fs::remove_dir_all(&new).unwrap();
    fs::write(&new, b"an exact offline addition\n").unwrap();
    let patch = result(cli(root, &capture));
    assert_eq!(patch["patch"]["paths"], 1);
    fs::rename(&offline, &repo_dir).unwrap();
    let patch_id = patch["patch"]["id"].as_str().unwrap();
    let checked = [
        "patch",
        "stage",
        file.to_str().unwrap(),
        "--expect",
        &base,
        "--expect-patch",
        patch_id,
        "--selected-only",
        "--check",
    ];
    result(cli(&repo_dir, &checked));
    assert!(repo.staged_entries().unwrap().is_empty());
    result(cli(&repo_dir, &checked[..checked.len() - 1]));
    let new_tip = repo
        .commit_staged(&branch, identity(), b"record explicit addition".to_vec())
        .unwrap();
    let destination = root.join("checked");
    repo.materialize(&Revision::Commit(new_tip), &destination)
        .unwrap();
    assert_eq!(
        fs::read(destination.join("src/new.txt")).unwrap(),
        b"an exact offline addition\n"
    );
    assert_eq!(
        fs::read(destination.join("src/Keep.txt")).unwrap(),
        b"baseline"
    );
    assert!(!destination.join("optional.txt").exists());
}

#[test]
fn project_explicit_new_paths_adopt_together_with_no_owner_writes() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let project_dir = root.join("project");
    fs::create_dir(&project_dir).unwrap();
    let project = Project::initialize(&project_dir, "new-portable-files").unwrap();
    let branch = "main".parse().unwrap();
    let mut owners = Vec::new();
    for name in ["app", "lib"] {
        let (path, repo) = owner(root, name);
        project
            .add_component(
                &repo,
                ComponentSpec {
                    name: name.to_owned(),
                    mount: format!("work/{name}"),
                    role: "source".to_owned(),
                    requires: Vec::new(),
                },
            )
            .unwrap();
        let head = repo.read_branch(&branch).unwrap().unwrap();
        owners.push((name, path, repo, head));
    }
    let base = project
        .prepare_snapshot(&branch, None, &BTreeMap::new())
        .and_then(|proposal| project.resume_snapshot(proposal.operation))
        .unwrap();
    let base_id = base.id.to_string();
    let paths = root.join("paths.txt");
    fs::write(&paths, b"work/app/src/new.txt\r\nwork/lib/new.txt\r\n").unwrap();
    let slice = root.join("edit");
    let value = result(cli(
        &project_dir,
        &[
            "patch",
            "project-slice",
            "--snapshot",
            &base_id,
            "--paths-from",
            paths.to_str().unwrap(),
            "--allow-missing",
            "--into",
            slice.to_str().unwrap(),
        ],
    ));
    let selection = &value["project_edit_slice"];
    assert_eq!(selection["schema"], 2);
    for row in selection["components"].as_array().unwrap() {
        let name = row["name"].as_str().unwrap();
        let path = row["absent_paths"][0].as_str().unwrap();
        assert_eq!(
            path,
            if name == "app" {
                "src/new.txt"
            } else {
                "new.txt"
            }
        );
        let workspace = slice.join(row["component"].as_str().unwrap()).join("files");
        fs::write(workspace.join(path), name.as_bytes()).unwrap();
    }
    let moves: Vec<_> = owners
        .iter()
        .map(|(name, path, _, _)| (path.clone(), root.join(format!("{name}-offline"))))
        .chain([(project_dir.clone(), root.join("project-offline"))])
        .collect();
    for (path, offline) in &moves {
        fs::rename(path, offline).unwrap();
    }
    let patches = root.join("exact-additions");
    let sealed = result(cli(
        root,
        &[
            "patch",
            "capture-project-slice",
            slice.to_str().unwrap(),
            "--expect-slice",
            selection["id"].as_str().unwrap(),
            "--compact",
            "--into",
            patches.to_str().unwrap(),
        ],
    ));
    for (path, offline) in &moves {
        fs::rename(offline, path).unwrap();
    }
    let set = &sealed["project_patches"];
    assert_eq!(set["patches"].as_array().unwrap().len(), 2);
    let intent = result(cli(
        &project_dir,
        &[
            "patch",
            "prepare-project-set",
            patches.to_str().unwrap(),
            "--expect",
            &base_id,
            "--expect-set",
            set["id"].as_str().unwrap(),
            "--author-name",
            "Fixture",
            "--author-email",
            "fixture@example.test",
            "--message",
            "Adopt both independently authored additions",
        ],
    ))["intent"]
        .clone();
    assert_eq!(project.snapshot_ref(&branch).unwrap(), Some(base.id));
    let published = project
        .resume_snapshot(intent["operation"].as_str().unwrap().parse().unwrap())
        .unwrap();
    let chosen = root.join("published");
    project
        .materialize_snapshot(&SnapshotSelector::Id(published.id), &chosen)
        .unwrap();
    assert_eq!(
        fs::read(chosen.join("work/app/src/new.txt")).unwrap(),
        b"app"
    );
    assert_eq!(fs::read(chosen.join("work/lib/new.txt")).unwrap(), b"lib");
    assert_eq!(
        fs::read(chosen.join("work/lib/src/Keep.txt")).unwrap(),
        b"baseline"
    );
    for (_, path, repo, head) in &owners {
        assert_eq!(repo.read_branch(&branch).unwrap(), Some(*head));
        assert!(repo.staged_entries().unwrap().is_empty());
        assert!(!path.join("src/new.txt").exists());
        assert!(!path.join("new.txt").exists());
    }
}
