//! A Change Set restack plan reports when a selected member's required
//! components compose differently than when the member was authored.
use std::{fs, path::Path, process::Command};

fn ravel(at: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(at)
        .args(args)
        .output()
        .unwrap()
}

fn json(at: &Path, args: &[&str]) -> serde_json::Value {
    let mut all = vec!["--json"];
    all.extend_from_slice(args);
    let output = ravel(at, &all);
    assert!(output.status.success(), "{args:?}: {output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

const AUTHOR: [&str; 4] = [
    "--author-name",
    "Fixture",
    "--author-email",
    "fixture@example.test",
];

fn commit(repo: &Path, path: &str, text: &str) {
    fs::write(repo.join(path), text).unwrap();
    assert!(ravel(repo, &["add", path]).status.success());
    let mut args = vec!["commit", "-m", "fixture"];
    args.extend(AUTHOR);
    assert!(ravel(repo, &args).status.success());
}

fn change(repo: &Path, name: &str, path: &str, text: &str) {
    let original = fs::read_to_string(repo.join(path)).unwrap();
    assert!(
        ravel(repo, &["change", "create", name, "--description", name])
            .status
            .success()
    );
    fs::write(repo.join(path), text).unwrap();
    let mut args = vec!["change", "revise", name, "--path", path, "-m", name];
    args.extend(AUTHOR);
    let revised = ravel(repo, &args);
    assert!(revised.status.success(), "{revised:?}");
    fs::write(repo.join(path), original).unwrap();
}

#[test]
fn restack_plan_flags_members_whose_requirements_change_under_them() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path();
    let names = ["lib", "app", "docs"];
    for name in names {
        fs::create_dir(base.join(name)).unwrap();
        assert!(ravel(&base.join(name), &["init"]).status.success());
    }
    let (lib, app, docs, project) = (
        base.join("lib"),
        base.join("app"),
        base.join("docs"),
        base.join("project"),
    );
    commit(&lib, "lib.txt", "a\nb\nc\n");
    commit(&app, "main.txt", "x\ny\n");
    commit(&docs, "index.md", "# docs\n");
    fs::create_dir(&project).unwrap();
    assert!(
        ravel(&project, &["project", "init", "demo"])
            .status
            .success()
    );
    for name in names {
        let path = base.join(name);
        assert!(
            ravel(
                &project,
                &[
                    "project",
                    "component",
                    "add",
                    name,
                    "--repo",
                    path.to_str().unwrap(),
                    "--mount",
                    name
                ],
            )
            .status
            .success()
        );
    }
    // app requires lib.
    let manifest = json(&project, &["project", "manifest"])["manifest_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let text = String::from_utf8(ravel(&project, &["project", "manifest"]).stdout).unwrap();
    let lib_id = text
        .split("[[components]]")
        .find(|block| block.contains("name = \"lib\""))
        .and_then(|block| block.lines().find(|l| l.starts_with("id = ")))
        .unwrap()
        .trim_start_matches("id = ")
        .to_owned();
    let edited = text.replace(
        "name = \"app\"\nmount = \"app\"\nrole = \"source\"\nrequires = []",
        &format!("name = \"app\"\nmount = \"app\"\nrole = \"source\"\nrequires = [{lib_id}]"),
    );
    assert_ne!(edited, text);
    fs::write(base.join("manifest.toml"), edited).unwrap();
    let applied = ravel(
        &project,
        &[
            "project",
            "apply",
            base.join("manifest.toml").to_str().unwrap(),
            "--expect",
            &manifest,
        ],
    );
    assert!(applied.status.success(), "{applied:?}");
    let snapshot = |pins: &[&str]| {
        let mut args = vec!["project", "snapshot", "create"];
        for pin in pins {
            args.extend(["--pin", pin]);
        }
        json(&project, &args)["snapshot"]["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let s1 = snapshot(&[]);
    change(&app, "use", "main.txt", "x\nY2\n");
    change(&lib, "api", "lib.txt", "a\nB2\nc\n");
    let select = |name: &str, picks: &[&str]| {
        let mut args = vec![
            "project",
            "change-set",
            "create",
            name,
            "--description",
            name,
            "--base",
            &s1,
        ];
        for pick in picks {
            args.extend(["--select", pick]);
        }
        assert!(ravel(&project, &args).status.success());
    };
    select("app-only", &["app=use"]);
    select("both", &["lib=api", "app=use"]);
    let plan = |set: &str, onto: &str| {
        json(
            &project,
            &["project", "change-set", "restack-plan", set, "--onto", onto],
        )["plan"]
            .clone()
    };

    // Only an unrelated component advanced: nothing changes under app.
    commit(&docs, "index.md", "# docs v2\n");
    let s2 = snapshot(&["docs=branch:main"]);
    assert!(
        plan("app-only", &s2)["dependency_drift"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // lib advanced on main: app's frozen revision is reused textually,
    // but it now composes with a different required lib.
    commit(&lib, "lib.txt", "a0\na\nb\nc\n");
    let s3 = snapshot(&["lib=branch:main"]);
    let base_lib = json(&project, &["project", "snapshot", "show", &s1])["snapshot"]["pins"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["component"] == lib_id.trim_matches('"'))
        .unwrap()["commit"]
        .clone();
    let target_lib = json(&project, &["project", "snapshot", "show", &s3])["snapshot"]["pins"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["component"] == lib_id.trim_matches('"'))
        .unwrap()["commit"]
        .clone();
    let app_only = plan("app-only", &s3);
    assert_eq!(app_only["members"][0]["unchanged_base"], true);
    let drift = &app_only["dependency_drift"];
    assert_eq!(drift.as_array().unwrap().len(), 1, "{app_only}");
    assert_eq!(drift[0]["component"], "app");
    assert_eq!(drift[0]["requires"], "lib");
    assert_eq!(drift[0]["before"], base_lib);
    assert_eq!(drift[0]["after"], target_lib);

    // When lib is itself a selected member replayed onto a moved base, the
    // restacked lib commit is not known until preparation.
    let both = plan("both", &s3);
    let drift = both["dependency_drift"].as_array().unwrap();
    assert_eq!(drift.len(), 1, "{both}");
    assert_eq!(drift[0]["requires"], "lib");
    assert!(drift[0]["after"].is_null());
    let human = ravel(
        &project,
        &[
            "project",
            "change-set",
            "restack-plan",
            "both",
            "--onto",
            &s3,
        ],
    );
    assert!(
        String::from_utf8_lossy(&human.stdout).contains("app requires lib, which changes under it"),
        "{human:?}"
    );
    let current = json(&project, &["project", "manifest"])["manifest_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let text = String::from_utf8(ravel(&project, &["project", "manifest"]).stdout).unwrap();
    let docs_id = text
        .split("[[components]]")
        .find(|block| block.contains("name = \"docs\""))
        .and_then(|block| block.lines().find(|line| line.starts_with("id = ")))
        .unwrap()
        .trim_start_matches("id = ");
    let replaced = text.replace(
        &format!("requires = [{lib_id}]"),
        &format!("requires = [{docs_id}]"),
    );
    assert_ne!(replaced, text);
    fs::write(base.join("manifest.toml"), replaced).unwrap();
    assert!(
        ravel(
            &project,
            &[
                "project",
                "apply",
                base.join("manifest.toml").to_str().unwrap(),
                "--expect",
                &current
            ]
        )
        .status
        .success()
    );
    let s4 = snapshot(&[]);
    let changed = plan("app-only", &s4);
    let dependency_changes = changed["dependency_drift"].as_array().unwrap();
    assert_eq!(dependency_changes.len(), 2);
    assert!(
        dependency_changes
            .iter()
            .any(|entry| entry["requires"] == "lib"
                && entry["kind"] == "removed"
                && entry["after"].is_null())
    );
    assert!(
        dependency_changes
            .iter()
            .any(|entry| entry["requires"] == "docs"
                && entry["kind"] == "added"
                && entry["before"].is_null()
                && entry["after"].is_string())
    );
}
