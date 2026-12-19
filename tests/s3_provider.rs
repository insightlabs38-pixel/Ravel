#![cfg(feature = "s3")]
use ravel::{
    format::Identity,
    repository::Repository,
    s3_remote::{S3Config, S3Remote},
    selector::Revision,
};
use std::fs;

#[test]
#[ignore = "requires an isolated S3-compatible fixture bucket"]
fn actual_endpoint_round_trips_and_proves_conditional_ref_updates() {
    let endpoint = std::env::var("RAVEL_S3_TEST_ENDPOINT").unwrap();
    let bucket = std::env::var("RAVEL_S3_TEST_BUCKET").unwrap();
    let prefix = format!("ravel-qualification/{}", uuid::Uuid::new_v4());
    let config = S3Config {
        endpoint: &endpoint,
        bucket: &bucket,
        region: "us-east-1",
        prefix: &prefix,
    };
    let initialized = S3Remote::initialize(&config).unwrap();
    let remote = S3Remote::open(&config).unwrap();
    assert_eq!(remote.id(), initialized.id());
    assert!(S3Remote::initialize(&config).is_err());
    let t = tempfile::tempdir().unwrap();
    let source = t.path().join("native");
    fs::create_dir(&source).unwrap();
    let repo = Repository::initialize(&source).unwrap();
    let main = "main".parse().unwrap();
    let commit = |value: &[u8]| {
        fs::write(source.join("data"), value).unwrap();
        repo.stage_files(vec!["data".parse().unwrap()]).unwrap();
        repo.commit_staged(
            &main,
            Identity {
                name: b"A".to_vec(),
                email: b"a@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            value.to_vec(),
        )
        .unwrap()
    };
    let base = commit(b"older");
    assert_eq!(
        remote
            .push(&repo, &Revision::Current, &main, None)
            .unwrap()
            .objects,
        3
    );
    let local = t.path().join("clone");
    remote.clone_to(&main, &local).unwrap();
    let clone = Repository::open(&local).unwrap();
    assert_eq!(fs::read(local.join("data")).unwrap(), b"older");
    let head = commit(b"newer");
    let update = remote
        .push(&repo, &Revision::Current, &main, Some(base))
        .unwrap();
    assert_eq!(update.objects, 3);
    assert_eq!(update.commit, head.to_string());
    assert!(
        remote
            .push(&repo, &Revision::Current, &main, Some(base))
            .is_err()
    );
    assert_eq!(remote.branches().unwrap(), [(main.clone(), head)]);
    let cli = std::process::Command::new(env!("CARGO_BIN_EXE_ravel"))
        .args([
            "--json",
            "remote",
            "s3",
            "--endpoint",
            &endpoint,
            "--bucket",
            &bucket,
            "--prefix",
            &prefix,
            "list",
        ])
        .output()
        .unwrap();
    assert!(
        cli.status.success(),
        "{}",
        String::from_utf8_lossy(&cli.stderr)
    );
    let listed: serde_json::Value = serde_json::from_slice(&cli.stdout).unwrap();
    assert_eq!(listed["branches"][0]["head"], head.to_string());
    let retry = remote
        .push(&repo, &Revision::Current, &main, Some(head))
        .unwrap();
    assert_eq!(retry.objects, 0);
    assert_eq!(retry.payload_bytes, 0);
    let fetched = remote
        .fetch(&main, &clone, &"tracking".parse().unwrap(), Some(base))
        .unwrap();
    assert_eq!(fetched.objects, 3);
    assert_eq!(fetched.commit, head.to_string());
    assert_eq!(fs::read(local.join("data")).unwrap(), b"older");
    #[cfg(unix)]
    {
        assert_eq!(remote.pull_fast_forward(&main, &clone).unwrap(), head);
        assert_eq!(fs::read(local.join("data")).unwrap(), b"newer");
    }
    assert!(clone.verify(true).is_ok());

    let project_root = t.path().join("project");
    fs::create_dir(&project_root).unwrap();
    let project = ravel::project::Project::initialize(&project_root, "release").unwrap();
    project
        .add_component(
            &repo,
            ravel::project::ComponentSpec {
                name: "app".into(),
                mount: "app".into(),
                role: "source".into(),
                requires: vec![],
            },
        )
        .unwrap();
    let first = project
        .prepare_snapshot(
            &main,
            None,
            &std::collections::BTreeMap::from([("app".into(), Revision::Commit(base))]),
        )
        .unwrap();
    let first = project.resume_snapshot(first.operation).unwrap();
    let pushed = remote
        .push_project(
            &project,
            &ravel::snapshots::SnapshotSelector::Id(first.id),
            &main,
            None,
        )
        .unwrap();
    assert_eq!(pushed.snapshot, first.id.to_string());
    let second = project
        .prepare_snapshot(
            &main,
            Some(first.id),
            &std::collections::BTreeMap::from([("app".into(), Revision::Commit(head))]),
        )
        .unwrap();
    let second = project.resume_snapshot(second.operation).unwrap();
    let source_snapshot = ravel::snapshots::SnapshotSelector::Id(second.id);
    assert!(
        remote
            .push_project(&project, &source_snapshot, &main, None)
            .is_err()
    );
    let pushed = remote
        .push_project(&project, &source_snapshot, &main, Some(first.id))
        .unwrap();
    assert_eq!(pushed.snapshots, 2);
    assert!(
        remote
            .push_project(
                &project,
                &ravel::snapshots::SnapshotSelector::Id(first.id),
                &main,
                Some(second.id)
            )
            .is_err()
    );
    assert_eq!(remote.branches().unwrap(), [(main.clone(), head)]);

    fs::rename(&source, t.path().join("native-away")).unwrap();
    let recovered = t.path().join("project-clone");
    let project_id = project.info().id.to_string();
    let incoming = std::process::Command::new(env!("CARGO_BIN_EXE_ravel"))
        .args([
            "--json",
            "remote",
            "s3",
            "--endpoint",
            &endpoint,
            "--bucket",
            &bucket,
            "--prefix",
            &prefix,
            "project-clone",
            "--project",
            &project_id,
            "--reference",
            "restored",
            "--into",
        ])
        .arg(&recovered)
        .output()
        .unwrap();
    assert!(
        incoming.status.success(),
        "{}",
        String::from_utf8_lossy(&incoming.stderr)
    );
    let incoming: serde_json::Value = serde_json::from_slice(&incoming.stdout).unwrap();
    assert_eq!(
        incoming["project_transfer"]["snapshot"],
        second.id.to_string()
    );
    let restored = ravel::project::Project::open(&recovered).unwrap();
    let old = t.path().join("old-snapshot");
    let new = t.path().join("new-snapshot");
    restored
        .materialize_snapshot(&ravel::snapshots::SnapshotSelector::Id(first.id), &old)
        .unwrap();
    restored
        .materialize_snapshot(&"restored".parse().unwrap(), &new)
        .unwrap();
    assert_eq!(fs::read(old.join("app/data")).unwrap(), b"older");
    assert_eq!(fs::read(new.join("app/data")).unwrap(), b"newer");
}

#[test]
#[ignore = "requires an isolated S3-compatible fixture bucket"]
fn wide_push_round_trips_multiple_batches_and_exact_incremental_content() {
    let endpoint = std::env::var("RAVEL_S3_TEST_ENDPOINT").unwrap();
    let bucket = std::env::var("RAVEL_S3_TEST_BUCKET").unwrap();
    let prefix = format!("ravel-wide-qualification/{}", uuid::Uuid::new_v4());
    let remote = S3Remote::initialize(&S3Config {
        endpoint: &endpoint,
        bucket: &bucket,
        region: "us-east-1",
        prefix: &prefix,
    })
    .unwrap();
    let fixture = tempfile::tempdir().unwrap();
    let work = fixture.path().join("work");
    fs::create_dir(&work).unwrap();
    let repo = Repository::initialize(&work).unwrap();
    let branch = "main".parse().unwrap();
    let author = || Identity {
        name: b"A".to_vec(),
        email: b"a@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let paths: Vec<String> = (0..49).map(|i| format!("item-{i:03}")).collect();
    for (i, path) in paths.iter().enumerate() {
        fs::write(work.join(path), format!("wide object {i}")).unwrap();
    }
    repo.stage_files(paths.iter().map(|path| path.parse().unwrap()).collect())
        .unwrap();
    let base = repo
        .commit_staged(&branch, author(), b"wide".to_vec())
        .unwrap();
    assert_eq!(
        remote
            .push(&repo, &Revision::Current, &branch, None)
            .unwrap()
            .objects,
        51
    );
    assert_eq!(
        remote
            .push(&repo, &Revision::Current, &branch, Some(base))
            .unwrap()
            .objects,
        0
    );

    let tracking_root = fixture.path().join("tracking");
    remote.clone_to(&branch, &tracking_root).unwrap();
    let tracking = Repository::open(&tracking_root).unwrap();

    for (i, path) in paths.iter().take(25).enumerate() {
        fs::write(work.join(path), format!("new object {i}")).unwrap();
    }
    repo.stage_files(
        paths
            .iter()
            .take(25)
            .map(|path| path.parse().unwrap())
            .collect(),
    )
    .unwrap();
    let head = repo
        .commit_staged(&branch, author(), b"incremental".to_vec())
        .unwrap();
    assert_eq!(
        remote
            .push(&repo, &Revision::Current, &branch, Some(base))
            .unwrap()
            .objects,
        27
    );
    assert_eq!(remote.branches().unwrap(), [(branch.clone(), head)]);
    let inactive = "incoming".parse().unwrap();
    assert_eq!(
        remote
            .fetch(&branch, &tracking, &inactive, Some(base))
            .unwrap()
            .objects,
        27
    );
    assert_eq!(tracking.read_branch(&inactive).unwrap(), Some(head));
    assert_eq!(tracking.read_branch(&branch).unwrap(), Some(base));
    assert_eq!(
        fs::read(tracking_root.join("item-000")).unwrap(),
        b"wide object 0"
    );

    let restored = fixture.path().join("restore");
    remote.clone_to(&branch, &restored).unwrap();
    for path in &paths {
        assert_eq!(
            fs::read(restored.join(path)).unwrap(),
            fs::read(work.join(path)).unwrap()
        );
    }
    Repository::open(&restored).unwrap().verify(true).unwrap();
}
