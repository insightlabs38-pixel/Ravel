use ravel::{
    format::Identity,
    object::ObjectId,
    project::{ComponentSpec, Project},
    repository::Repository,
};
use std::{collections::BTreeMap, fs, path::Path, process::Command};

fn publish(repo: &Repository, text: &[u8]) -> ObjectId {
    fs::write(repo.info().root.join("version.txt"), text).unwrap();
    repo.stage_files(vec!["version.txt".parse().unwrap()])
        .unwrap();
    repo.commit_staged(
        &"main".parse().unwrap(),
        Identity {
            name: b"Reviewer".to_vec(),
            email: b"reviewer@example.test".to_vec(),
            seconds: 40,
            offset_minutes: 0,
        },
        text.to_vec(),
    )
    .unwrap()
}

#[test]
fn names_only_review_omits_unselected_owners_and_never_reads_blob_bodies() {
    let dir = tempfile::tempdir().unwrap();
    let app_path = dir.path().join("app");
    let codec_path = dir.path().join("codec");
    let project_path = dir.path().join("project");
    for path in [&app_path, &codec_path, &project_path] {
        fs::create_dir(path).unwrap();
    }
    let app = Repository::initialize(&app_path).unwrap();
    let codec = Repository::initialize(&codec_path).unwrap();
    publish(&app, b"old app version");
    publish(&codec, b"old codec version");
    let project = Project::initialize(&project_path, "path-review").unwrap();
    for (name, mount, repo) in [("app", "pack/app", &app), ("codec", "codec", &codec)] {
        project
            .add_component(
                repo,
                ComponentSpec {
                    name: name.to_owned(),
                    mount: mount.to_owned(),
                    role: "source".to_owned(),
                    requires: Vec::new(),
                },
            )
            .unwrap();
    }
    let main = "main".parse().unwrap();
    let a = project
        .prepare_snapshot(&main, None, &BTreeMap::new())
        .unwrap();
    let a = project.resume_snapshot(a.operation).unwrap();
    let changed = b"new app version";
    let app_new = publish(&app, changed);
    let codec_new = publish(&codec, b"new codec version");
    let b = project
        .prepare_snapshot(
            &main,
            Some(a.id),
            &BTreeMap::from([
                ("app".to_owned(), ravel::selector::Revision::Commit(app_new)),
                (
                    "codec".to_owned(),
                    ravel::selector::Revision::Commit(codec_new),
                ),
            ]),
        )
        .unwrap();
    let b = project.resume_snapshot(b.operation).unwrap();
    let old = a.id.to_string();
    let new = b.id.to_string();
    let run = |p: &Path, flags: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .args(["--json", "--at"])
            .arg(p)
            .args(["project", "snapshot", "diff", &old, &new])
            .args(flags)
            .output()
            .unwrap()
    };
    let report = |flags: &[&str]| {
        let output = run(&project_path, flags);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
    };
    assert_eq!(
        report(&["--name-only"])["diff"]["paths"],
        serde_json::json!(["codec/version.txt", "pack/app/version.txt"])
    );
    assert!(!run(&project_path, &["--path", "pack"]).status.success());
    assert!(
        !run(&project_path, &["--name-only", "--patch"])
            .status
            .success()
    );

    // The metadata is intact but a selected body and all storage from an
    // unselected, changed owner are unavailable. Neither should be read.
    let id = app
        .pool()
        .put_blob(changed.as_slice(), changed.len() as u64)
        .unwrap()
        .to_string();
    let object = app_path
        .join(".ravel/pool/objects")
        .join(&id[..2])
        .join(&id[2..]);
    fs::remove_file(object).unwrap();
    drop(codec);
    fs::rename(&codec_path, dir.path().join("offline")).unwrap();
    for paths in [
        vec![
            "--name-only",
            "--path",
            "pack",
            "--path",
            "pack/app/version.txt",
        ],
        vec!["--name-only", "--path", "pack/app/version.txt"],
    ] {
        let diff = &report(&paths)["diff"];
        assert_eq!(diff["from"], old);
        assert_eq!(diff["to"], new);
        assert_eq!(diff["payload_verified"], false);
        assert_eq!(diff["paths"], serde_json::json!(["pack/app/version.txt"]));
    }
    let selections = dir.path().join("mount-paths.txt");
    let mut text = String::from("pack/app/version.txt\r\n");
    for n in 0..100 {
        text.push_str(&format!("pack/app/not-tracked-{n}\r\n"));
    }
    fs::write(&selections, &text).unwrap();
    let limit = text.len().to_string();
    assert_eq!(
        report(&[
            "--name-only",
            "--paths-from",
            selections.to_str().unwrap(),
            "--paths-byte-budget",
            &limit
        ])["diff"]["paths"],
        serde_json::json!(["pack/app/version.txt"])
    );
    let short = (text.len() - 1).to_string();
    let refused = run(
        &project_path,
        &[
            "--name-only",
            "--paths-from",
            selections.to_str().unwrap(),
            "--paths-byte-budget",
            &short,
        ],
    );
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("manifest exceeds"));
    assert!(!run(&project_path, &["--name-only"]).status.success());
    assert!(!run(&project_path, &[]).status.success());
    assert_eq!(project.snapshot_ref(&main).unwrap(), Some(b.id));
    assert_eq!(app.read_branch(&main).unwrap(), Some(app_new));
}
