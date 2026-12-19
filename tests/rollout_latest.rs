#![cfg(unix)]
use ravel::{
    format::Identity,
    project::{ComponentSpec, Project},
    repository::Repository,
};
use std::{
    fs,
    process::{Command, Output},
};

#[test]
fn latest_rollout_selects_exact_full_run_not_newer_cache_and_reuses_unchanged_plan() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    let root = temp.path().join("project");
    fs::create_dir(&source).unwrap();
    fs::create_dir(&root).unwrap();
    let repo = Repository::initialize(&source).unwrap();
    let project = Project::initialize(&root, "latest").unwrap();
    project
        .add_component(
            &repo,
            ComponentSpec {
                name: "app".into(),
                mount: "app".into(),
                role: "source".into(),
                requires: vec![],
            },
        )
        .unwrap();
    fs::write(source.join("page"), b"identical output").unwrap();
    fs::write(source.join("pipeline.toml"), "schema=1\nname='site'\n[[tasks]]\nname='page'\nargv=['/bin/sh','-c','cat app/page > index.html']\ninputs=['app/page']\noutputs=['index.html']\ndeterministic_host_cache=true\n").unwrap();
    repo.stage_files(vec![
        "pipeline.toml".parse().unwrap(),
        "page".parse().unwrap(),
    ])
    .unwrap();
    let who = Identity {
        name: b"Builder".to_vec(),
        email: b"builder@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    repo.commit_staged(&"main".parse().unwrap(), who, b"site".to_vec())
        .unwrap();
    let call = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(&root)
            .arg("--json")
            .args(args)
            .output()
            .unwrap()
    };
    let reply = |result: Output| {
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        serde_json::from_slice::<serde_json::Value>(&result.stdout).unwrap()
    };
    let first = reply(call(&["project", "snapshot", "create"]))["snapshot"].clone();
    let second = reply(call(&["project", "snapshot", "create"]))["snapshot"].clone();
    let old = first["id"].as_str().unwrap();
    let exact = second["id"].as_str().unwrap();
    assert_ne!(old, exact);
    assert_eq!(first["content"], second["content"]);
    let run = |snapshot: &str, reuse| {
        let mut args = vec![
            "pipeline",
            "run",
            "pipeline.toml",
            "--snapshot",
            snapshot,
            "--component",
            "app",
            "--trusted-host",
        ];
        if reuse {
            args.extend(["--host-cache-scope", "exact-latest-fixture"]);
        }
        reply(call(&args))["run"].clone()
    };
    let earlier = run(old, true);
    let replay = run(exact, true);
    assert_eq!(replay["cache_of"], earlier["id"]);
    assert_eq!(replay["full_coverage"], false);
    let pipeline = earlier["pipeline"].as_str().unwrap();

    let spec = temp.path().join("services.toml");
    fs::write(
        &spec,
        "schema=1\nmigration='none'\n[[services]]\nname='site'\ntask='page'\n",
    )
    .unwrap();
    reply(call(&[
        "project", "rollout", "init", "site", "--port", "49155",
    ]));
    let promote = |pipeline: &str, expect: Option<&str>| {
        let mut args = vec![
            "project",
            "rollout",
            "promote-latest",
            "site",
            spec.to_str().unwrap(),
            "--snapshot",
            exact,
            "--pipeline",
            pipeline,
        ];
        if let Some(expect) = expect {
            args.extend(["--expect", expect]);
        }
        call(&args)
    };
    assert!(!promote(pipeline, None).status.success());
    assert!(project.rollout_status("site").unwrap().desired.is_none());

    let full = run(exact, false);
    run(exact, true);
    assert!(!promote(&"0".repeat(64), None).status.success());
    let first_promotion = reply(promote(pipeline, None));
    assert_eq!(first_promotion["run"], full["id"]);
    let first_generation = first_promotion["generation"]["id"].as_str().unwrap();
    assert_eq!(
        reply(promote(pipeline, Some(first_generation))),
        first_promotion
    );

    let newer = run(exact, false);
    run(exact, true);
    let newer_promotion = reply(promote(pipeline, Some(first_generation)));
    assert_eq!(newer_promotion["run"], newer["id"]);
    assert_ne!(newer_promotion["generation"]["id"], first_generation);
    assert!(!promote(pipeline, Some(first_generation)).status.success());
}
