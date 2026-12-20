#![cfg(any(target_os = "linux", target_os = "macos"))]
use ravel::{
    format::Identity,
    object::ObjectId,
    project::{ComponentSpec, Project},
    project_release::ReleaseSpec,
    release_archive::verify_static_generation_archive,
    repository::Repository,
    run_store::RunStore,
    selector::Revision,
    snapshots::SnapshotSelector,
};
use std::{collections::BTreeMap, fs, process::Command};

#[test]
fn historical_release_recovers_without_sender_and_refuses_modified_material() {
    archive_fixture(false);
}
#[cfg(feature = "s3")]
#[test]
#[ignore = "requires an actual isolated S3 provider"]
fn real_s3_release_receives_the_exact_archive_without_original_repositories() {
    archive_fixture(true);
}
fn archive_fixture(use_s3: bool) {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("project");
    fs::create_dir(&root).unwrap();
    let project = Project::initialize(&root, "history").unwrap();
    let branch = "main".parse().unwrap();
    let mut sources = Vec::new();
    for name in ["app", "lib"] {
        let dir = d.path().join(name);
        fs::create_dir(&dir).unwrap();
        let repo = Repository::initialize(&dir).unwrap();
        fs::write(dir.join("text"), format!("old {name}\n")).unwrap();
        let mut paths = vec!["text".parse().unwrap()];
        if name == "app" {
            fs::write(
                dir.join("pipeline.toml"),
                r#"schema=1
name='history'
[[tasks]]
name='compile'
argv=['/bin/sh','-c','cat app/text lib/text > index.html']
outputs=['index.html']
"#,
            )
            .unwrap();
            paths.push("pipeline.toml".parse().unwrap());
        }
        repo.stage_files(paths).unwrap();
        repo.commit_staged(&branch, identity(), b"first".to_vec())
            .unwrap();
        project
            .add_component(
                &repo,
                ComponentSpec {
                    name: name.into(),
                    mount: name.into(),
                    role: "source".into(),
                    requires: vec![],
                },
            )
            .unwrap();
        sources.push((name, dir, repo));
    }
    let capture = |before, pins| {
        let intent = project.prepare_snapshot(&branch, before, &pins).unwrap();
        project.resume_snapshot(intent.operation).unwrap().id
    };
    let initial = capture(None, BTreeMap::new());
    let store = RunStore::open(&root.join(".ravel-project"), true).unwrap();
    let fresh = |id| {
        let source = SnapshotSelector::Id(id);
        let plan = project
            .pipeline_plan(&source, "app", &"pipeline.toml".parse().unwrap())
            .unwrap();
        store
            .run_trusted_host(&plan, |into| {
                project.materialize_snapshot(&source, into).map(|_| ())
            })
            .unwrap()
            .id
    };
    let spec = ReleaseSpec::parse("schema=1\nmigration='none'\n[[services]]\nname='main'\ntask='compile'\n[[services]]\nname='mirror'\ntask='compile'\n").unwrap();
    project.rollout_init("site", 27199).unwrap(); // register only; no listener
    let first_run = fresh(initial);
    let historical = project
        .rollout_promote(
            "site",
            None,
            &SnapshotSelector::Id(initial),
            first_run,
            &spec,
        )
        .unwrap();
    let mut pins = BTreeMap::new();
    for (name, path, repo) in &sources {
        fs::write(path.join("text"), format!("new {name}\n")).unwrap();
        repo.stage_files(vec!["text".parse().unwrap()]).unwrap();
        let id = repo
            .commit_staged(&branch, identity(), b"second".to_vec())
            .unwrap();
        pins.insert((*name).to_owned(), Revision::Commit(id));
    }
    let tip = capture(Some(initial), pins);
    let latest = project
        .rollout_promote(
            "site",
            Some(historical.id),
            &SnapshotSelector::Id(tip),
            fresh(tip),
            &spec,
        )
        .unwrap();
    fs::write(sources[0].1.join("text"), "uncommitted bytes").unwrap();

    let archive = d.path().join("archive");
    let call = |root: &std::path::Path| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_ravel"));
        c.arg("--at").arg(root).arg("--json");
        c
    };
    let exported = call(&root)
        .args([
            "project",
            "rollout",
            "export-generation",
            "site",
            "--generation",
            &historical.id.to_string(),
            "--into",
        ])
        .arg(&archive)
        .output()
        .unwrap();
    assert!(
        exported.status.success(),
        "{}",
        String::from_utf8_lossy(&exported.stderr)
    );
    let archive_receipt: serde_json::Value = serde_json::from_slice(&exported.stdout).unwrap();
    let receipt = &archive_receipt["release_archive"];
    assert_eq!(receipt["snapshot"], initial.to_string());
    assert_eq!(receipt["artifacts"], 1);
    assert_eq!(receipt["files"], 1);
    assert_eq!(receipt["run"], first_run.to_string());
    assert_eq!(
        project.rollout_status("site").unwrap().desired,
        Some(latest.id)
    );
    assert_eq!(store.recent(10).unwrap().len(), 2);
    assert!(
        !call(&root)
            .args([
                "project",
                "rollout",
                "export-generation",
                "site",
                "--generation",
                &historical.id.to_string(),
                "--into"
            ])
            .arg(&archive)
            .output()
            .unwrap()
            .status
            .success()
    );

    #[cfg(feature = "s3")]
    let transferred = use_s3.then(|| {
        let endpoint = std::env::var("RAVEL_S3_TEST_ENDPOINT").unwrap();
        let bucket = std::env::var("RAVEL_S3_TEST_BUCKET").unwrap();
        let prefix = format!("release-archive/{}", uuid::Uuid::new_v4());
        let config = ravel::s3_remote::S3Config {
            endpoint: &endpoint,
            region: "us-east-1",
            bucket: &bucket,
            prefix: &prefix,
        };
        let remote = ravel::s3_remote::S3Remote::initialize(&config).unwrap();
        let id = receipt["id"].as_str().unwrap().parse().unwrap();
        let first = remote.push_static_release(&archive, id).unwrap();
        assert!(first.descriptor_new && first.uploaded_bytes > 0);
        assert_eq!(first.archive.snapshot, initial.to_string());
        let retry = remote.push_static_release(&archive, id).unwrap();
        assert!(!retry.descriptor_new);
        assert_eq!(retry.uploaded_bytes, 0);
        assert!(remote.branches().unwrap().is_empty());
        (remote, id)
    });
    #[cfg(not(feature = "s3"))]
    let _ = use_s3;

    fs::rename(&root, d.path().join("sender-offline")).unwrap();
    for (name, path, _) in &sources {
        fs::rename(path, d.path().join(format!("{name}-offline"))).unwrap();
    }
    #[cfg(feature = "s3")]
    if let Some((remote, id)) = transferred {
        let held = d.path().join("archive-offline");
        fs::rename(&archive, &held).unwrap();
        let downloaded = d.path().join("downloaded");
        let received = remote.fetch_static_release(id, &downloaded).unwrap();
        assert_eq!(received.id, id.to_string());
        assert_eq!(received.snapshot, initial.to_string());
        for item in ["REPRODUCTION.json", "source.rvp"] {
            assert_eq!(
                fs::read(held.join(item)).unwrap(),
                fs::read(downloaded.join(item)).unwrap()
            );
        }
        let independent = verify_static_generation_archive(&downloaded, Some(id), None).unwrap();
        assert_eq!(independent.content, received.content);
        assert!(remote.fetch_static_release(id, &downloaded).is_err());
        let missing = d.path().join("remote-missing");
        assert!(
            remote
                .fetch_static_release("0".repeat(64).parse().unwrap(), &missing)
                .is_err()
        );
        assert!(!missing.exists());
        fs::rename(&held, &archive).unwrap();
    }
    let revived = d.path().join("revived");
    // Verification is deliberately run without a repository or Project context.
    let out = call(d.path())
        .args(["project", "verify-release-archive"])
        .arg(&archive)
        .args([
            "--expect",
            receipt["id"].as_str().unwrap(),
            "--restore-project",
        ])
        .arg(&revived)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let verified: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(&verified["release_archive"], receipt);
    let restored = Project::open(&revived).unwrap();
    assert_eq!(restored.snapshot_ref(&branch).unwrap(), Some(initial));
    assert!(!revived.join(".ravel-project/runtime").exists());
    let text = d.path().join("source");
    restored
        .materialize_snapshot(&SnapshotSelector::Id(initial), &text)
        .unwrap();
    assert_eq!(fs::read(text.join("app/text")).unwrap(), b"old app\n");
    assert_eq!(fs::read(text.join("lib/text")).unwrap(), b"old lib\n");

    let expected: ObjectId = receipt["id"].as_str().unwrap().parse().unwrap();
    let artifact = fs::read_dir(archive.join("artifacts"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let body = artifact.join("index.html");
    assert_eq!(fs::read(&body).unwrap(), b"old app\nold lib\n");
    fs::write(artifact.join("unlisted"), "surprise").unwrap();
    assert!(verify_static_generation_archive(&archive, Some(expected), None).is_err());
    fs::remove_file(artifact.join("unlisted")).unwrap();
    fs::write(&body, b"bad app\nold lib\n").unwrap();
    let absent = d.path().join("must-not-exist");
    assert!(verify_static_generation_archive(&archive, Some(expected), Some(&absent)).is_err());
    assert!(!absent.exists());
    fs::write(&body, b"old app\nold lib\n").unwrap();
    assert!(
        verify_static_generation_archive(&archive, Some("0".repeat(64).parse().unwrap()), None)
            .is_err()
    );
    let native = archive.join("source.rvp");
    let mut damaged = fs::read(&native).unwrap();
    let end = damaged.len() - 1;
    damaged[end] ^= 1;
    fs::write(native, damaged).unwrap();
    assert!(verify_static_generation_archive(&archive, Some(expected), Some(&absent)).is_err());
    assert!(!absent.exists());
}
fn identity() -> Identity {
    Identity {
        name: b"Fixture".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    }
}
