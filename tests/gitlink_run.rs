#![cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, feature = "windows-host")
))]

use ravel::{format::Identity, repository::Repository};
use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn git(at: &Path, args: &[&str]) -> String {
    let result = Command::new("git")
        .current_dir(at)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", at.join("not-present"))
        .env("GIT_AUTHOR_NAME", "Fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.test")
        .env("GIT_COMMITTER_NAME", "Fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.test")
        .args(["-c", "commit.gpgSign=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    String::from_utf8(result.stdout)
        .unwrap()
        .trim_end()
        .to_owned()
}

fn cli(at: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--json")
        .arg("--at")
        .arg(at)
        .args(args)
        .output()
        .unwrap()
}

fn ok(output: Output) -> Value {
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

#[cfg(unix)]
fn pinned_pipeline(_: &Path) -> String {
    pipeline_with_argv("['/bin/cp','deps/package/page','index.html']")
}

#[cfg(windows)]
fn pinned_pipeline(home: &Path) -> String {
    pipeline_with_argv(&format!("[{},'gitlink-input']", windows_fixture(home)))
}

#[cfg(windows)]
fn windows_fixture(home: &Path) -> toml::Value {
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/windows-pipeline-task.rs");
    let bin = home.join("pinned Gitlink task.exe");
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let built = Command::new(rustc)
        .args([
            "--edition",
            "2024",
            "--crate-name",
            "ravel_windows_gitlink_task",
        ])
        .arg(fixture)
        .arg("-o")
        .arg(&bin)
        .output()
        .unwrap();
    assert!(built.status.success(), "{built:?}");
    toml::Value::String(bin.to_str().unwrap().to_owned())
}

fn pipeline_with_argv(argv: &str) -> String {
    format!(
        "schema=1\nname='bound-input'\n[[tasks]]\nname='build'\nargv={argv}\noutputs=['index.html']\n"
    )
}

#[test]
fn trusted_gitlink_run_prepares_exact_donor_bytes_and_cannot_approve_deployment() {
    if !Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success())
    {
        eprintln!("Git executable unavailable: local Gitlink pipeline coverage not exercised.");
        return;
    }
    for algorithm in ["sha1", "sha256"] {
        exercise_bound_run(algorithm);
    }
}

fn exercise_bound_run(algorithm: &str) {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let donor = home.join("donor");
    let native = home.join("native");
    fs::create_dir(&donor).unwrap();
    fs::create_dir(&native).unwrap();
    git(
        &donor,
        &[
            "init",
            &format!("--object-format={algorithm}"),
            "--initial-branch=main",
            "-q",
        ],
    );
    fs::write(donor.join("page"), b"approved dependency bytes\n").unwrap();
    git(&donor, &["add", "page"]);
    git(&donor, &["commit", "-m", "exact dependency Commit"]);
    let pin = git(&donor, &["rev-parse", "HEAD"]);
    fs::write(
        donor.join("page"),
        b"dirty bytes which must not enter the Run",
    )
    .unwrap();
    let repo = Repository::initialize(&native).unwrap();
    fs::write(native.join("pipeline.toml"), pinned_pipeline(home)).unwrap();
    repo.stage_files(vec!["pipeline.toml".parse().unwrap()])
        .unwrap();
    let main = "main".parse().unwrap();
    let base = repo
        .commit_staged(
            &main,
            Identity {
                name: b"Fixture".to_vec(),
                email: b"fixture@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            b"host development pipeline".to_vec(),
        )
        .unwrap();
    let review = "review".parse().unwrap();
    repo.compare_and_set_branch(&review, None, base).unwrap();
    let plan = home.join("recipe");
    fs::write(
        &plan,
        serde_json::to_vec(&serde_json::json!({
            "schema":1, "algorithm":algorithm,
            "edits":[{"op":"add","path":"deps/package","new":pin,"donor":"donor"}],
        }))
        .unwrap(),
    )
    .unwrap();
    let response = ok(cli(
        &native,
        &[
            "git",
            "edit-gitlinks",
            plan.to_str().unwrap(),
            "--branch",
            "review",
            "--expect-native",
            &base.to_string(),
            "-m",
            "pin",
            "--author-name",
            "Fixture",
            "--author-email",
            "fixture@example.test",
        ],
    ));
    let commit = response["gitlink_batch"]["native_commit"].as_str().unwrap();
    fs::write(native.join("pipeline.toml"), b"not the committed Pipeline").unwrap();
    let bind = format!("deps/package={}", donor.display());
    let run = |path: &str, extra: &[&str]| {
        let mut args = vec![
            "pipeline",
            "run-gitlinks",
            "pipeline.toml",
            "--from",
            commit,
            "--bind",
            path,
        ];
        args.extend(extra);
        cli(&native, &args)
    };
    assert!(!run(&bind, &[]).status.success());
    assert!(
        !run(
            &bind,
            &["--trusted-host", "--scratch", native.to_str().unwrap()]
        )
        .status
        .success()
    );
    assert!(
        !run("deps/package=no-such-donor", &["--trusted-host"])
            .status
            .success()
    );
    assert!(
        !run(&bind, &["--trusted-host", "--donor-byte-budget", "1"])
            .status
            .success()
    );
    let observed = ok(run(&bind, &["--trusted-host"]));
    let receipt = &observed["run"];
    assert_eq!(receipt["state"], "succeeded");
    assert_eq!(receipt["history"], commit);
    assert_eq!(receipt["full_coverage"], false);
    assert!(receipt.get("cache_of").is_none());
    let input = &receipt["impact"]["gitlink_inputs"];
    assert_eq!(input["history"], commit);
    assert_eq!(input["bindings"][0]["path"], "deps/package");
    assert_eq!(input["bindings"][0]["git_commit"], pin);
    assert!(
        input["identity"]
            .as_str()
            .is_some_and(|hex| hex.len() == 64)
    );
    assert_eq!(repo.current_branch().unwrap(), main);
    assert_eq!(repo.read_branch(&main).unwrap(), Some(base));
    assert_eq!(
        fs::read(native.join("pipeline.toml")).unwrap(),
        b"not the committed Pipeline"
    );

    let id = receipt["id"].as_str().unwrap();
    let draft = ravel::run_store::RunStore::open_read_only(&native.join(".ravel")).unwrap();
    let artifact = draft.run_artifacts(id.parse().unwrap()).unwrap().remove(0);
    let exported = home.join("verified-output");
    ok(cli(
        &native,
        &[
            "pipeline",
            "export-artifact",
            &artifact.1.id,
            "--into",
            exported.to_str().unwrap(),
        ],
    ));
    assert_eq!(
        fs::read(exported.join("index.html")).unwrap(),
        b"approved dependency bytes\n"
    );
    ok(cli(
        &native,
        &["deploy", "init", "local", "--port", "19683"],
    ));
    let refusal = cli(
        &native,
        &["deploy", "promote", "local", "--run", id, "--task", "build"],
    );
    assert!(!refusal.status.success());
    assert!(
        String::from_utf8_lossy(&refusal.stdout).contains("successful full Run")
            || String::from_utf8_lossy(&refusal.stderr).contains("successful full Run")
    );
    assert!(ok(cli(&native, &["deploy", "status", "local"]))["deployment"]["desired"].is_null());
}

#[test]
fn project_gitlink_run_verifies_two_mounted_donors_without_granting_release_authority() {
    use ravel::{
        project::{ComponentSpec, Project},
        project_release::ReleaseSpec,
        run_store::RunStore,
        selector::Revision,
        snapshots::SnapshotSelector,
    };
    use std::collections::BTreeMap;

    if !Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success())
    {
        eprintln!("Git unavailable: local Git donor fixture not exercised.");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let project_root = home.join("project");
    fs::create_dir(&project_root).unwrap();
    let project = Project::initialize(&project_root, "bound").unwrap();
    let main = "main".parse().unwrap();
    let review = "review".parse().unwrap();
    let identity = Identity {
        name: b"Fixture".to_vec(),
        email: b"f@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    #[cfg(unix)]
    let pipeline = pipeline_with_argv(
        "['/bin/sh','-ec','cat front/site/deps/pkg/page third/renderer/deps/pkg/page > index.html']",
    );
    #[cfg(windows)]
    let pipeline = pipeline_with_argv(&format!(
        "[{},'project-gitlink-input']",
        windows_fixture(home)
    ));
    let mut overrides = BTreeMap::new();
    let mut expected_pins = Vec::new();
    let mut bindings = Vec::new();
    let mut expected_output = Vec::new();
    for (component, mount, algorithm, byte) in [
        ("site", "front/site", "sha1", b'A'),
        ("renderer", "third/renderer", "sha256", b'B'),
    ] {
        let donor_name = format!("{component}-donor");
        let donor = home.join(&donor_name);
        fs::create_dir(&donor).unwrap();
        git(
            &donor,
            &[
                "init",
                &format!("--object-format={algorithm}"),
                "--initial-branch=main",
                "-q",
            ],
        );
        let body = vec![byte; 8192];
        fs::write(donor.join("page"), &body).unwrap();
        git(&donor, &["add", "page"]);
        git(&donor, &["commit", "-m", "approved dependency"]);
        let donor_pin = git(&donor, &["rev-parse", "HEAD"]);
        fs::write(donor.join("page"), b"dirty contents must not leak").unwrap();
        expected_pins.push(donor_pin.clone());
        expected_output.extend(body);
        bindings.push(format!("{mount}/deps/pkg={}", donor.display()));

        let path = home.join(component);
        fs::create_dir(&path).unwrap();
        let repo = Repository::initialize(&path).unwrap();
        fs::write(path.join("pipeline.toml"), &pipeline).unwrap();
        repo.stage_files(vec!["pipeline.toml".parse().unwrap()])
            .unwrap();
        let base = repo
            .commit_staged(&main, identity.clone(), b"pinned build".to_vec())
            .unwrap();
        repo.compare_and_set_branch(&review, None, base).unwrap();
        let recipe = home.join(format!("{component}.json"));
        fs::write(&recipe, serde_json::to_vec(&serde_json::json!({
            "schema": 1, "algorithm": algorithm, "edits": [{
                "op": "add", "path": "deps/pkg", "new": donor_pin, "donor": donor.display().to_string(),
            }],
        })).unwrap()).unwrap();
        let change = ok(cli(
            &path,
            &[
                "git",
                "edit-gitlinks",
                recipe.to_str().unwrap(),
                "--branch",
                "review",
                "--expect-native",
                &base.to_string(),
                "-m",
                "pin",
                "--author-name",
                "Fixture",
                "--author-email",
                "f@example.test",
            ],
        ));
        let commit = change["gitlink_batch"]["native_commit"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        overrides.insert(component.into(), Revision::Commit(commit));
        project
            .add_component(
                &repo,
                ComponentSpec {
                    name: component.into(),
                    mount: mount.into(),
                    role: "source".into(),
                    requires: vec![],
                },
            )
            .unwrap();
        assert_eq!(repo.read_branch(&main).unwrap(), Some(base));
    }
    let pending = project.prepare_snapshot(&main, None, &overrides).unwrap();
    let snapshot = project.resume_snapshot(pending.operation).unwrap().id;
    let command = |limit: &str, second: &str| {
        cli(
            &project_root,
            &[
                "pipeline",
                "run-gitlinks",
                "pipeline.toml",
                "--snapshot",
                &snapshot.to_string(),
                "--component",
                "site",
                "--bind",
                &bindings[0],
                "--bind",
                second,
                "--trusted-host",
                "--donor-byte-budget",
                limit,
            ],
        )
    };
    assert!(!command("65536", "unknown/mount=unused").status.success());
    assert!(!command("12288", &bindings[1]).status.success());
    assert!(!project_root.join(".ravel-project/runtime").exists());
    let result = ok(command("65536", &bindings[1]));
    let receipt = &result["run"];
    assert_eq!(receipt["history"], snapshot.to_string());
    assert_eq!(receipt["full_coverage"], false);
    let input = &receipt["impact"]["gitlink_inputs"];
    assert_eq!(input["project"], project.info().id.to_string());
    for (i, mounted) in ["front/site/deps/pkg", "third/renderer/deps/pkg"]
        .into_iter()
        .enumerate()
    {
        assert_eq!(input["bindings"][i]["path"], mounted);
        assert_eq!(input["bindings"][i]["git_commit"], expected_pins[i]);
    }
    let run = receipt["id"].as_str().unwrap().parse().unwrap();
    let store = RunStore::open_read_only(&project_root.join(".ravel-project")).unwrap();
    let artifacts = store.run_artifacts(run).unwrap();
    let into = home.join("verified");
    store
        .materialize_artifact(artifacts[0].1.id.parse().unwrap(), &into)
        .unwrap();
    assert_eq!(fs::read(into.join("index.html")).unwrap(), expected_output);
    let spec =
        ReleaseSpec::parse("schema=1\nmigration='none'\n[[services]]\nname='site'\ntask='build'\n")
            .unwrap();
    assert!(
        project
            .release_plan(&SnapshotSelector::Id(snapshot), run, &spec)
            .is_err()
    );
    assert_eq!(project.snapshot_ref(&main).unwrap(), Some(snapshot));
}
