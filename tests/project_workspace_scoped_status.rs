#![cfg(any(target_os = "linux", target_os = "macos", windows))]
use ravel::{
    format::Identity,
    project::{ComponentSpec, Project},
    repository::Repository,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};

fn status(
    project: &Path,
    name: &str,
    args: &[&str],
    manifest: Option<&[u8]>,
    json: bool,
) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ravel"));
    command.arg("--at").arg(project);
    if json {
        command.arg("--json");
    }
    let mut child = command
        .args(["project", "workspace", "status", name])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    if let Some(bytes) = manifest {
        if let Err(error) = input.write_all(bytes) {
            assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);
        }
    }
    drop(input);
    child.wait_with_output().unwrap()
}

fn report(out: Output) -> Value {
    assert!(out.status.success(), "{out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn scoped_workspace_status_observes_only_named_mounts_and_literal_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let project_root = root.join("project");
    fs::create_dir(&project_root).unwrap();
    let project = Project::initialize(&project_root, "workspace-status").unwrap();
    let main = "main".parse().unwrap();
    let who = Identity {
        name: b"Status Fixture".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let mut repos = Vec::new();
    for (name, mount) in [("app", "products/site"), ("lib", "products/codec")] {
        let source = root.join(name);
        fs::create_dir_all(source.join("src")).unwrap();
        fs::write(source.join("src/selected"), b"pinned output").unwrap();
        fs::write(source.join("src/other"), b"pinned second path").unwrap();
        let repo = Repository::initialize(&source).unwrap();
        repo.stage_files(
            ["src/selected", "src/other"]
                .map(|p| p.parse().unwrap())
                .to_vec(),
        )
        .unwrap();
        let tip = repo
            .commit_staged(&main, who.clone(), b"independent initial state".to_vec())
            .unwrap();
        project
            .add_component(
                &repo,
                ComponentSpec {
                    name: name.into(),
                    mount: mount.into(),
                    role: "source".into(),
                    requires: vec![],
                },
            )
            .unwrap();
        repos.push((repo, source, tip));
    }
    let draft = project
        .prepare_snapshot(&main, None, &BTreeMap::new())
        .unwrap();
    let snapshot = project.resume_snapshot(draft.operation).unwrap();
    let pin = snapshot.id.to_string().parse().unwrap();
    project.create_workspace("inspect", &pin).unwrap();
    let work = project
        .provision_components(
            "edit",
            &pin,
            &root.join("checkouts"),
            &["app".into()],
            false,
        )
        .unwrap();
    let (app, app_root, _) = &repos[0];
    fs::write(app_root.join("src/selected"), b"staged version").unwrap();
    app.stage_files(vec!["src/selected".parse().unwrap()])
        .unwrap();
    fs::write(
        app_root.join("src/selected"),
        b"uncommitted version after staging",
    )
    .unwrap();
    fs::write(app_root.join("src/other"), b"unrelated uncommitted version").unwrap();
    fs::write(app_root.join("src/new"), b"untracked literal").unwrap();
    fs::write(
        app_root.join("src/excluded"),
        b"untracked outside selection",
    )
    .unwrap();
    fs::write(
        work.components["app"].join("src/other"),
        b"only independent checkout state",
    )
    .unwrap();

    let all = report(status(&project_root, "inspect", &[], None, true));
    let full_app = all["components"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "app")
        .unwrap();
    assert_eq!(full_app["paths"].as_array().unwrap().len(), 4);
    assert!(all.get("selected_prefixes").is_none());
    let mut picked = b"products/site/src/selected\r\nproducts/site/src/new\r\n".to_vec();
    for n in 0..2200 {
        picked.extend(format!("products/site/src/absent/{n:04}\r\n").as_bytes());
    }
    let (lib, lib_root, _) = repos.pop().unwrap();
    drop(lib);
    fs::rename(lib_root, root.join("codec-offline")).unwrap();
    let exact = picked.len().to_string();
    let output = report(status(
        &project_root,
        "inspect",
        &["--paths-from", "-", "--paths-byte-budget", &exact],
        Some(&picked),
        true,
    ));
    assert_eq!(output["workspace"]["snapshot"], snapshot.id.to_string());
    assert_eq!(output["selected_prefixes"], 2202);
    let path_rows: Vec<_> = full_app["paths"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["path"] == "src/selected" || row["path"] == "src/new")
        .cloned()
        .collect();
    let rows = output["components"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["name"], "app");
    assert_eq!(rows[0]["head"], repos[0].2.to_string());
    assert_eq!(rows[0]["paths"], json!(path_rows));
    assert!(rows[0]["issue"].is_null());
    let short = (picked.len() - 1).to_string();
    let denied = status(
        &project_root,
        "inspect",
        &["--paths-from", "-", "--paths-byte-budget", &short],
        Some(&picked),
        true,
    );
    assert!(!denied.status.success());
    let direct = report(status(
        &project_root,
        "inspect",
        &["--path", "products/site/src/selected"],
        None,
        true,
    ));
    assert_eq!(
        direct["components"][0]["paths"],
        json!([
            {"path":"src/selected", "staged":"modified", "working":"modified"}
        ])
    );

    let managed = report(status(
        &project_root,
        "edit",
        &["--path", "products"],
        None,
        true,
    ));
    let managed = managed["components"].as_array().unwrap();
    let independent = managed.iter().find(|row| row["name"] == "app").unwrap();
    let out_of_view = managed.iter().find(|row| row["name"] == "lib").unwrap();
    assert_eq!(
        independent["paths"],
        json!([
            {"path":"src/other", "staged":null, "working":"modified"}
        ])
    );
    assert_eq!(out_of_view["pinned_only"], true);
    assert!(out_of_view["issue"].is_null());
    let readable = status(&project_root, "inspect", &[], None, false);
    assert!(readable.status.success());
    assert!(String::from_utf8_lossy(&readable.stdout).contains("lib: unavailable; pinned"));
    assert_eq!(project.snapshot_ref(&main).unwrap(), Some(snapshot.id));
    assert_eq!(repos[0].0.read_branch(&main).unwrap(), Some(repos[0].2));
}
