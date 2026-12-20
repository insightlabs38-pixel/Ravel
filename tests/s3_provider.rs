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
    let probe = std::process::Command::new(env!("CARGO_BIN_EXE_ravel"))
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
            "probe-conditional-writes",
        ])
        .output()
        .unwrap();
    assert!(
        probe.status.success(),
        "{}",
        String::from_utf8_lossy(&probe.stderr)
    );
    let observation: serde_json::Value = serde_json::from_slice(&probe.stdout).unwrap();
    let observed = &observation["conditional_write_probe"];
    assert_eq!(observed["conditional_writes_verified"], true);
    assert_eq!(observed["duplicate_create_rejected"], true);
    assert_eq!(observed["stale_update_rejected"], true);
    assert!(
        S3Remote::open(&config).is_err(),
        "probing must not initialize the prefix"
    );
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
    for (branch, expected) in [
        ("main", serde_json::json!(head.to_string())),
        ("unpublished/branch", serde_json::Value::Null),
    ] {
        let result = std::process::Command::new(env!("CARGO_BIN_EXE_ravel"))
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
                "head",
                "--branch",
                branch,
            ])
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&result.stdout).unwrap(),
            serde_json::json!({"schema":1,"branch":branch,"head":expected}),
        );
    }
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
    #[cfg(any(unix, windows))]
    {
        let pull = |expect: String| {
            std::process::Command::new(env!("CARGO_BIN_EXE_ravel"))
                .args(["--json", "--at"])
                .arg(&local)
                .args([
                    "remote",
                    "s3",
                    "--endpoint",
                    &endpoint,
                    "--bucket",
                    &bucket,
                    "--prefix",
                    &prefix,
                    "pull",
                    "--expect-head",
                    &expect,
                ])
                .output()
                .unwrap()
        };
        let stale = pull(base.to_string());
        assert_eq!(stale.status.code(), Some(3));
        assert!(String::from_utf8_lossy(&stale.stderr).contains(&head.to_string()));
        assert_eq!(clone.read_branch(&main).unwrap(), Some(base));
        assert_eq!(fs::read(local.join("data")).unwrap(), b"older");
        fs::write(local.join("data"), b"unsaved").unwrap();
        assert!(!pull(head.to_string()).status.success());
        assert_eq!(fs::read(local.join("data")).unwrap(), b"unsaved");
        assert_eq!(clone.read_branch(&main).unwrap(), Some(base));
        assert!(clone.pending_switch().unwrap().is_none());
        fs::write(local.join("data"), b"older").unwrap();
        let exact = pull(head.to_string());
        assert!(
            exact.status.success(),
            "{}",
            String::from_utf8_lossy(&exact.stderr)
        );
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&exact.stdout).unwrap()["commit"],
            head.to_string()
        );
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

#[test]
#[ignore = "requires an isolated S3-compatible fixture bucket"]
fn project_bank_exceeds_archive_cap_and_updates_only_changed_objects_on_real_provider() {
    use ravel::{
        project::{ComponentSpec, Project},
        snapshots::SnapshotSelector,
    };
    use std::{collections::BTreeMap, time::Instant};
    let endpoint = std::env::var("RAVEL_S3_TEST_ENDPOINT").unwrap();
    let bucket = std::env::var("RAVEL_S3_TEST_BUCKET").unwrap();
    let prefix = format!("ravel-project-large/{}", uuid::Uuid::new_v4());
    let config = S3Config {
        endpoint: &endpoint,
        bucket: &bucket,
        region: "us-east-1",
        prefix: &prefix,
    };
    let remote = S3Remote::initialize(&config).unwrap();
    let t = tempfile::tempdir().unwrap();
    let work = t.path().join("component");
    fs::create_dir(&work).unwrap();
    let repo = Repository::initialize(&work).unwrap();
    let branch = "main".parse().unwrap();
    let author = || Identity {
        name: b"Fixture".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    const FILE_SIZE: usize = 12 << 20;
    for index in 0..6u8 {
        fs::write(
            work.join(format!("part-{index}")),
            vec![b'A' + index; FILE_SIZE],
        )
        .unwrap();
    }
    repo.stage_files(
        (0..6)
            .map(|n| format!("part-{n}").parse().unwrap())
            .collect(),
    )
    .unwrap();
    repo.commit_staged(&branch, author(), b"seventy-two mebibytes".to_vec())
        .unwrap();
    let root = t.path().join("project");
    fs::create_dir(&root).unwrap();
    let project = Project::initialize(&root, "oversized").unwrap();
    project
        .add_component(
            &repo,
            ComponentSpec {
                name: "data".into(),
                mount: "data".into(),
                role: "source".into(),
                requires: vec![],
            },
        )
        .unwrap();
    let first = project
        .prepare_snapshot(&branch, None, &BTreeMap::new())
        .unwrap();
    let first = project.resume_snapshot(first.operation).unwrap();
    let began = Instant::now();
    let base = remote
        .push_project(&project, &SnapshotSelector::Id(first.id), &branch, None)
        .unwrap();
    let initial = base.object_transfer.unwrap();
    assert!(initial.copied_bytes > (64 << 20));
    assert_eq!(initial.copied_records, 8);
    assert_eq!(initial.provider_object_read_bytes, initial.copied_bytes);
    let initial_ms = began.elapsed().as_millis();

    fs::write(
        work.join("update"),
        b"only this object is new after the initial large push",
    )
    .unwrap();
    repo.stage_files(vec!["update".parse().unwrap()]).unwrap();
    repo.commit_staged(&branch, author(), b"small increment".to_vec())
        .unwrap();
    let next = project
        .prepare_snapshot(
            &branch,
            Some(first.id),
            &BTreeMap::from([("data".into(), Revision::Current)]),
        )
        .unwrap();
    let next = project.resume_snapshot(next.operation).unwrap();
    let began = Instant::now();
    let update = remote
        .push_project(
            &project,
            &SnapshotSelector::Id(next.id),
            &branch,
            Some(first.id),
        )
        .unwrap();
    let incremental = update.object_transfer.unwrap();
    assert_eq!(incremental.copied_records, 3);
    assert_eq!(incremental.verified_reused_records, 8);
    assert_eq!(incremental.provider_head_reuses, 8);
    assert!(incremental.copied_bytes < 4096);
    assert_eq!(
        incremental.provider_object_read_bytes,
        incremental.copied_bytes
    );
    let increment_ms = began.elapsed().as_millis();
    println!(
        "project bank: initial {initial_ms}ms {} bytes uploaded and verified; incremental {increment_ms}ms {} bytes uploaded/{} read back/{} prior versions",
        initial.copied_bytes,
        incremental.copied_bytes,
        incremental.provider_object_read_bytes,
        incremental.provider_head_reuses
    );

    // The same native objects can serve a standalone ref without a
    // duplicate upload. Both sparse export surfaces must stream raw bodies.
    let standalone = remote
        .push(&repo, &Revision::Current, &branch, None)
        .unwrap();
    assert_eq!(standalone.payload_bytes, 0);
    drop(repo);
    fs::rename(&work, t.path().join("original-is-offline")).unwrap();
    let picks = ["part-0".parse().unwrap(), "part-5".parse().unwrap()];
    let sparse_project = t.path().join("raw-project-paths");
    let (project_paths, project_bytes, descriptor_bytes) = remote
        .export_project_paths(project.info().id, &branch, "data", &picks, &sparse_project)
        .unwrap();
    let sparse_standalone = t.path().join("raw-standalone-paths");
    let (standalone_paths, standalone_bytes) = remote
        .export_paths(&branch, &picks, &sparse_standalone)
        .unwrap();
    assert_eq!(project_paths.snapshot, next.id.to_string());
    assert_eq!(project_paths.materialized.commit, standalone_paths.commit);
    assert_eq!(standalone_paths.commit, standalone.commit);
    assert_eq!(
        (project_paths.materialized.files, standalone_paths.files),
        (2, 2)
    );
    assert_eq!(project_bytes, standalone_bytes);
    assert!(((2 * FILE_SIZE) as u64..(2 * FILE_SIZE + 4096) as u64).contains(&project_bytes));
    assert!(descriptor_bytes > 0);
    for root in [sparse_project, sparse_standalone] {
        assert!(!root.join("part-1").exists());
        assert!(!root.join(".ravel").exists());
        for index in [0, 5] {
            let body = fs::read(root.join(format!("part-{index}"))).unwrap();
            assert_eq!(body.len(), FILE_SIZE);
            assert!(body.iter().all(|b| *b == b'A' + index));
        }
        fs::remove_dir_all(root).unwrap(); // Only these disposable test exports.
    }

    let converted = t.path().join("downloaded");
    let reference = "incoming".parse().unwrap();
    let release = remote
        .clone_project(project.info().id, &branch, &converted, &reference)
        .unwrap();
    assert_eq!(release.snapshot, next.id.to_string());
    let restored = Project::open(&converted).unwrap();
    let files = t.path().join("new-files");
    restored
        .materialize_snapshot(&SnapshotSelector::Id(next.id), &files)
        .unwrap();
    for index in 0..6u8 {
        let bytes = fs::read(files.join(format!("data/part-{index}"))).unwrap();
        assert_eq!(bytes.len(), FILE_SIZE);
        assert!(bytes.iter().all(|b| *b == b'A' + index));
    }
    assert_eq!(
        fs::read(files.join("data/update")).unwrap(),
        b"only this object is new after the initial large push"
    );
    assert_eq!(
        restored
            .resolve_snapshot(&SnapshotSelector::Id(first.id))
            .unwrap()
            .id,
        first.id
    );
}

#[test]
#[ignore = "requires an isolated S3-compatible fixture bucket"]
fn segmented_project_blob_round_trips_and_reuses_unmodified_parts_on_real_provider() {
    use ravel::{
        project::{ComponentSpec, Project},
        snapshots::SnapshotSelector,
    };
    use std::{
        collections::BTreeMap,
        io::{Read, Seek, SeekFrom, Write},
        time::Instant,
    };
    const PART: usize = 8 << 20;
    const TAIL: usize = 257;
    let endpoint = std::env::var("RAVEL_S3_TEST_ENDPOINT").unwrap();
    let bucket = std::env::var("RAVEL_S3_TEST_BUCKET").unwrap();
    let prefix = format!("ravel-project-segments/{}", uuid::Uuid::new_v4());
    let remote = S3Remote::initialize(&S3Config {
        endpoint: &endpoint,
        bucket: &bucket,
        region: "us-east-1",
        prefix: &prefix,
    })
    .unwrap();
    let temp = tempfile::tempdir().unwrap();
    let work = temp.path().join("component");
    fs::create_dir(&work).unwrap();
    let repo = Repository::initialize(&work).unwrap();
    let branch = "main".parse().unwrap();
    let author = || Identity {
        name: b"Fixture".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let path = work.join("large");
    let mut file = fs::File::create(&path).unwrap();
    for n in 0..8u8 {
        file.write_all(&vec![n; PART]).unwrap();
    }
    file.write_all(&[231u8; TAIL]).unwrap();
    drop(file);
    repo.stage_files(vec!["large".parse().unwrap()]).unwrap();
    repo.commit_staged(&branch, author(), b"segmented binary".to_vec())
        .unwrap();
    let project_root = temp.path().join("project");
    fs::create_dir(&project_root).unwrap();
    let project = Project::initialize(&project_root, "large-segments").unwrap();
    project
        .add_component(
            &repo,
            ComponentSpec {
                name: "assets".into(),
                mount: "assets".into(),
                role: "source".into(),
                requires: vec![],
            },
        )
        .unwrap();
    let prepare = project
        .prepare_snapshot(&branch, None, &BTreeMap::new())
        .unwrap();
    let first = project.resume_snapshot(prepare.operation).unwrap();
    let began = Instant::now();
    let initial = remote
        .push_project(&project, &SnapshotSelector::Id(first.id), &branch, None)
        .unwrap()
        .object_transfer
        .unwrap();
    let initial_ms = began.elapsed().as_millis();
    assert_eq!(initial.copied_records, 3);
    assert!(initial.copied_bytes > (8 * PART + TAIL) as u64);
    assert_eq!(initial.copied_bytes, initial.provider_object_read_bytes);

    let mut file = fs::OpenOptions::new().write(true).open(path).unwrap();
    file.seek(SeekFrom::Start((2 * PART + 17) as u64)).unwrap();
    file.write_all(&[250]).unwrap();
    drop(file);
    repo.stage_files(vec!["large".parse().unwrap()]).unwrap();
    repo.commit_staged(&branch, author(), b"edit one byte".to_vec())
        .unwrap();
    let prepare = project
        .prepare_snapshot(
            &branch,
            Some(first.id),
            &BTreeMap::from([("assets".into(), Revision::Current)]),
        )
        .unwrap();
    let next = project.resume_snapshot(prepare.operation).unwrap();
    let began = Instant::now();
    let update = remote
        .push_project(
            &project,
            &SnapshotSelector::Id(next.id),
            &branch,
            Some(first.id),
        )
        .unwrap()
        .object_transfer
        .unwrap();
    let update_ms = began.elapsed().as_millis();
    assert_eq!(update.copied_records, 3);
    assert_eq!(update.verified_reused_records, 3);
    assert!(update.provider_head_reuses >= 19, "{update:?}");
    assert!(((PART as u64)..((PART + 4096) as u64)).contains(&update.copied_bytes));
    assert_eq!(update.copied_bytes, update.provider_object_read_bytes);
    println!(
        "segmented Project S3: {initial_ms}ms initial {} bytes; {update_ms}ms edit {} uploaded and {} read back, {} HEAD witnesses",
        initial.copied_bytes,
        update.copied_bytes,
        update.provider_object_read_bytes,
        update.provider_head_reuses
    );

    drop(repo);
    fs::rename(&work, temp.path().join("offline")).unwrap();
    let restored = temp.path().join("restore");
    let cache = temp.path().join("checked-parts");
    let rejected = remote
        .clone_project_resuming_at(
            project.info().id,
            &branch,
            &restored,
            &branch,
            Some(first.id),
            &cache,
        )
        .unwrap_err();
    assert_eq!(rejected.kind(), std::io::ErrorKind::WouldBlock);
    assert!(!restored.exists() && !cache.exists());
    let (receipt, first_read) = remote
        .clone_project_resuming_at(
            project.info().id,
            &branch,
            &restored,
            &branch,
            Some(next.id),
            &cache,
        )
        .unwrap();
    assert_eq!(first_read.fetched_parts, 10);
    assert_eq!(first_read.fetched_bytes, (9 * PART + TAIL) as u64);
    assert_eq!(first_read.reused_parts, 8);
    let repeated = temp.path().join("from-saved-parts");
    let (same, after) = remote
        .clone_project_resuming(project.info().id, &branch, &repeated, &branch, &cache)
        .unwrap();
    assert_eq!(
        serde_json::to_value(receipt).unwrap(),
        serde_json::to_value(same).unwrap()
    );
    assert_eq!(after.fetched_parts, 0);
    assert_eq!(after.fetched_bytes, 0);
    assert_eq!(after.reused_parts, 18);
    assert_eq!(after.reused_bytes, (16 * PART + 2 * TAIL) as u64);
    assert_eq!(after.retained_bytes, (9 * PART + TAIL) as u64);
    println!(
        "verified Project resume: {} part bytes reused, {} fetched",
        after.reused_bytes, after.fetched_bytes
    );
    let restored = Project::open(&repeated).unwrap();
    for (snapshot, changed) in [(first.id, false), (next.id, true)] {
        let out = temp.path().join(format!("restored-{changed}"));
        restored
            .materialize_snapshot(&SnapshotSelector::Id(snapshot), &out)
            .unwrap();
        let mut file = fs::File::open(out.join("assets/large")).unwrap();
        let mut data = vec![0u8; PART];
        for n in 0..8u8 {
            file.read_exact(&mut data).unwrap();
            if n == 2 && changed {
                assert_eq!(data[17], 250);
                data[17] = 2;
            }
            assert!(data.iter().all(|&byte| byte == n));
        }
        let mut tail = [0u8; TAIL];
        file.read_exact(&mut tail).unwrap();
        assert_eq!(tail, [231u8; TAIL]);
        assert_eq!(file.read(&mut [0]).unwrap(), 0);
    }
}

#[test]
#[ignore = "requires an isolated S3-compatible fixture bucket"]
fn real_s3_component_projection_recovers_selected_small_or_segmented_repo() {
    use ravel::{
        project::{ComponentSpec, Project},
        snapshots::SnapshotSelector,
    };
    use std::{
        collections::BTreeMap,
        io::{Read, Write},
        time::Instant,
    };
    let endpoint = std::env::var("RAVEL_S3_TEST_ENDPOINT").unwrap();
    let bucket = std::env::var("RAVEL_S3_TEST_BUCKET").unwrap();
    let prefix = format!("ravel-project-component/{}", uuid::Uuid::new_v4());
    let remote = S3Remote::initialize(&S3Config {
        endpoint: &endpoint,
        bucket: &bucket,
        region: "us-east-1",
        prefix: &prefix,
    })
    .unwrap();
    let temp = tempfile::tempdir().unwrap();
    let init = |name: &str| {
        let root = temp.path().join(name);
        fs::create_dir(&root).unwrap();
        root
    };
    let source = init("project");
    let project = Project::initialize(&source, "component-export").unwrap();
    let app = Repository::initialize(&init("app")).unwrap();
    let assets = Repository::initialize(&init("assets")).unwrap();
    let branch = "main".parse().unwrap();
    let commit = |repo: &Repository, path: &str, msg: &[u8]| {
        repo.stage_files(vec![path.parse().unwrap()]).unwrap();
        repo.commit_staged(
            &branch,
            Identity {
                name: b"Fixture".to_vec(),
                email: b"fixture@example.test".to_vec(),
                seconds: 2,
                offset_minutes: 0,
            },
            msg.to_vec(),
        )
        .unwrap()
    };
    let path = app.info().root.join("app");
    fs::write(&path, b"historical app").unwrap();
    let older = commit(&app, "app", b"first");
    fs::write(&path, b"published app").unwrap();
    let latest = commit(&app, "app", b"current");
    let mut big = fs::File::create(assets.info().root.join("large")).unwrap();
    const PART: usize = 8 << 20;
    for group in 0..8u8 {
        big.write_all(&vec![group; PART]).unwrap();
    }
    big.write_all(b"last incomplete part").unwrap();
    drop(big);
    fs::write(
        assets.info().root.join("info.txt"),
        b"small asset descriptor",
    )
    .unwrap();
    assets
        .stage_files(vec!["info.txt".parse().unwrap()])
        .unwrap();
    let asset_tip = commit(&assets, "large", b"segmented");
    for (repo, name) in [(&assets, "assets"), (&app, "app")] {
        project
            .add_component(
                repo,
                ComponentSpec {
                    name: name.into(),
                    mount: name.into(),
                    role: "source".into(),
                    requires: if name == "app" {
                        vec!["assets".into()]
                    } else {
                        vec![]
                    },
                },
            )
            .unwrap();
    }
    let intent = project
        .prepare_snapshot(&branch, None, &BTreeMap::new())
        .unwrap();
    let snapshot = project.resume_snapshot(intent.operation).unwrap();
    let whole = remote
        .push_project(&project, &SnapshotSelector::Id(snapshot.id), &branch, None)
        .unwrap();
    assert!(whole.object_bytes > (64 << 20));
    for (i, repo) in [&app, &assets].into_iter().enumerate() {
        fs::rename(&repo.info().root, temp.path().join(format!("offline-{i}"))).unwrap();
    }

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
            "project-describe",
            "--project",
            &project.info().id.to_string(),
        ])
        .output()
        .unwrap();
    assert!(cli.status.success(), "{cli:?}");
    let described: serde_json::Value = serde_json::from_slice(&cli.stdout).unwrap();
    assert_eq!(described["branch"], "main");
    let inventory = &described["inventory"];
    assert_eq!(inventory["scope"], "verified_snapshot_metadata");
    assert_eq!(inventory["project"], project.info().id.to_string());
    assert_eq!(inventory["snapshot"], snapshot.id.to_string());
    assert_eq!(inventory["content"], snapshot.content.to_string());
    assert_eq!(inventory["manifest"], snapshot.manifest.to_string());
    assert_eq!(inventory["components"].as_array().unwrap().len(), 2);
    assert_eq!(inventory["components"][0]["name"], "app");
    assert_eq!(inventory["components"][0]["commit"], latest.to_string());
    assert_eq!(inventory["components"][1]["name"], "assets");
    assert_eq!(inventory["components"][1]["commit"], asset_tip.to_string());

    let stale = temp.path().join("stale-projection");
    let error = remote
        .clone_project_component_at(
            project.info().id,
            &branch,
            "app",
            Some(snapshot.content),
            &stale,
        )
        .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock);
    let error = remote
        .export_project_paths_at(
            project.info().id,
            &branch,
            "app",
            &["app".parse().unwrap()],
            Some(snapshot.content),
            &stale,
        )
        .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock);
    assert!(!stale.exists());

    let selected = temp.path().join("small-working-workspace");
    let names = vec!["app".to_owned()];
    let (workspace, transferred, header) = remote
        .export_project_workspace(
            project.info().id,
            &branch,
            &ravel::project_exchange::RemoteWorkspaceSelection {
                components: &names,
                include_dependencies: false,
                expect_snapshot: Some(snapshot.id),
            },
            &selected,
        )
        .unwrap();
    assert_eq!(workspace.scope, "verified_working_export");
    assert_eq!(workspace.components.len(), 1);
    assert_eq!(workspace.snapshot, snapshot.id.to_string());
    assert!(transferred < 2048 && header > 0);
    assert_eq!(
        fs::read(selected.join("app/app")).unwrap(),
        b"published app"
    );
    assert!(!selected.join("assets").exists() && !selected.join(".ravel").exists());

    let sparse_workspace = temp.path().join("workspace-composed-paths");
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
            "project-export-workspace",
            "--project",
            &project.info().id.to_string(),
            "--select",
            "assets/info.txt",
            "--select",
            "app/app",
            "--expect-snapshot",
            &snapshot.id.to_string(),
            "--into",
        ])
        .arg(&sparse_workspace)
        .output()
        .unwrap();
    assert!(cli.status.success(), "{cli:?}");
    let composed: serde_json::Value = serde_json::from_slice(&cli.stdout).unwrap();
    let working = &composed["workspace_export"];
    assert_eq!(working["scope"], "verified_working_path_export");
    assert_eq!(working["snapshot"], snapshot.id.to_string());
    assert_eq!(working["components"].as_array().unwrap().len(), 2);
    assert_eq!(
        working["selected_paths"],
        serde_json::json!(["app/app", "assets/info.txt"])
    );
    assert!(composed["transferred_object_bytes"].as_u64().unwrap() < 4096);
    assert_eq!(
        fs::read(sparse_workspace.join("app/app")).unwrap(),
        b"published app"
    );
    assert_eq!(
        fs::read(sparse_workspace.join("assets/info.txt")).unwrap(),
        b"small asset descriptor"
    );
    assert!(!sparse_workspace.join("assets/large").exists());
    assert!(!sparse_workspace.join(".ravel").exists());

    let dependencies = temp.path().join("workspace-with-dependencies");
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
            "project-export-workspace",
            "--project",
            &project.info().id.to_string(),
            "--component",
            "app",
            "--include-dependencies",
            "--expect-snapshot",
            &snapshot.id.to_string(),
            "--into",
        ])
        .arg(&dependencies)
        .output()
        .unwrap();
    assert!(cli.status.success(), "{cli:?}");
    let described: serde_json::Value = serde_json::from_slice(&cli.stdout).unwrap();
    let workspace = &described["workspace_export"];
    assert_eq!(workspace["snapshot"], snapshot.id.to_string());
    assert_eq!(workspace["components"].as_array().unwrap().len(), 2);
    assert_eq!(workspace["components"][0]["name"], "app");
    assert_eq!(workspace["components"][1]["name"], "assets");
    assert!(described["transferred_object_bytes"].as_u64().unwrap() > (64 << 20));
    assert_eq!(
        fs::read(dependencies.join("app/app")).unwrap(),
        b"published app"
    );
    let mut asset = fs::File::open(dependencies.join("assets/large")).unwrap();
    let mut chunk = vec![0; PART];
    for group in 0..8u8 {
        asset.read_exact(&mut chunk).unwrap();
        assert!(chunk.iter().all(|&value| value == group));
    }
    chunk.clear();
    asset.read_to_end(&mut chunk).unwrap();
    assert_eq!(chunk, b"last incomplete part");
    assert!(!dependencies.join(".ravel").exists());

    let began = Instant::now();
    let app_out = temp.path().join("application-only");
    let projected = remote
        .clone_project_component_at(
            project.info().id,
            &branch,
            "app",
            Some(snapshot.id),
            &app_out,
        )
        .unwrap();
    let app_ms = began.elapsed().as_millis();
    assert_eq!(projected.commit, latest.to_string());
    assert_eq!(projected.snapshot, snapshot.id.to_string());
    assert_eq!(projected.repository, app.info().id);
    assert!(projected.object_bytes < 4096);
    let app_repo = Repository::open(&app_out).unwrap();
    assert_eq!(
        app_repo
            .inspect_revision(&Revision::Commit(older))
            .unwrap()
            .id,
        older
    );
    assert_eq!(app_repo.verify(true).unwrap().objects.commits, 2);
    let app_files = temp.path().join("app-files");
    app_repo
        .materialize(&Revision::Current, &app_files)
        .unwrap();
    assert_eq!(fs::read(app_files.join("app")).unwrap(), b"published app");
    assert!(!app_files.join("large").exists());
    let sparse_app = temp.path().join("sparse-app");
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
            "project-export-paths",
            "--project",
            &project.info().id.to_string(),
            "--component",
            "app",
            "--select",
            "app",
            "--expect-snapshot",
            &snapshot.id.to_string(),
            "--into",
        ])
        .arg(&sparse_app)
        .output()
        .unwrap();
    assert!(cli.status.success(), "{cli:?}");
    let receipt: serde_json::Value = serde_json::from_slice(&cli.stdout).unwrap();
    assert_eq!(receipt["export"]["snapshot"], snapshot.id.to_string());
    assert_eq!(
        receipt["export"]["materialized"]["commit"],
        latest.to_string()
    );
    assert!(receipt["transferred_object_bytes"].as_u64().unwrap() < 2048);
    assert!(receipt["transferred_descriptor_bytes"].as_u64().unwrap() > 0);
    assert_eq!(fs::read(sparse_app.join("app")).unwrap(), b"published app");
    assert!(!sparse_app.join(".ravel").exists());

    let began = Instant::now();
    let assets_out = temp.path().join("assets-only");
    let projected_asset = remote
        .clone_project_component(project.info().id, &branch, "assets", &assets_out)
        .unwrap();
    let assets_ms = began.elapsed().as_millis();
    assert_eq!(projected_asset.commit, asset_tip.to_string());
    assert_eq!(projected_asset.repository, assets.info().id);
    let asset_repo = Repository::open(&assets_out).unwrap();
    assert_eq!(asset_repo.verify(true).unwrap().objects.commits, 1);
    let asset_files = temp.path().join("asset-files");
    asset_repo
        .materialize(&Revision::Current, &asset_files)
        .unwrap();
    let mut file = fs::File::open(asset_files.join("large")).unwrap();
    let mut body = vec![0; PART];
    for group in 0..8u8 {
        file.read_exact(&mut body).unwrap();
        assert!(body.iter().all(|&v| v == group));
    }
    body.clear();
    file.read_to_end(&mut body).unwrap();
    assert_eq!(body, b"last incomplete part");
    let sparse_large = temp.path().join("sparse-large");
    let (export, consumed, descriptor) = remote
        .export_project_paths(
            project.info().id,
            &branch,
            "assets",
            &["large".parse().unwrap()],
            &sparse_large,
        )
        .unwrap();
    assert_eq!(export.materialized.commit, asset_tip.to_string());
    assert!(consumed > (64 << 20));
    assert_eq!(
        descriptor as u64,
        receipt["transferred_descriptor_bytes"].as_u64().unwrap()
    );
    let mut stream = fs::File::open(sparse_large.join("large")).unwrap();
    let mut one = vec![0; PART];
    for group in 0..8u8 {
        stream.read_exact(&mut one).unwrap();
        assert!(one.iter().all(|&v| v == group));
    }
    one.clear();
    stream.read_to_end(&mut one).unwrap();
    assert_eq!(one, b"last incomplete part");
    assert!(!asset_files.join("app").exists());
    let packed_assets = temp.path().join("packed-assets");
    let packed_projection = remote
        .clone_project_component_with_packed(
            project.info().id,
            &branch,
            "assets",
            Some(snapshot.id),
            &packed_assets,
            true,
        )
        .unwrap();
    assert_eq!(packed_projection.commit, projected_asset.commit);
    assert_eq!(packed_projection.repository, projected_asset.repository);
    assert_eq!(packed_projection.objects, projected_asset.objects);
    assert_eq!(packed_projection.object_bytes, projected_asset.object_bytes);
    assert_eq!(
        packed_projection.packed_storage.unwrap().pack.entries,
        asset_repo.verify(true).unwrap().objects.blobs
    );
    let packed_repo = Repository::open(&packed_assets).unwrap();
    assert_eq!(packed_repo.verify(true).unwrap().objects.commits, 1);
    let packed_files = temp.path().join("packed-files");
    packed_repo
        .materialize(&Revision::Current, &packed_files)
        .unwrap();
    let mut verified = fs::File::open(packed_files.join("large")).unwrap();
    let mut resume = vec![0; PART];
    for group in 0..8u8 {
        verified.read_exact(&mut resume).unwrap();
        assert!(resume.iter().all(|&v| v == group));
    }
    resume.clear();
    verified.read_to_end(&mut resume).unwrap();
    assert_eq!(resume, b"last incomplete part");
    assert!(!packed_files.join("app").exists());
    assert_eq!(
        fs::read(packed_files.join("info.txt")).unwrap(),
        b"small asset descriptor"
    );
    #[cfg(unix)]
    {
        let stage = temp.path().join("selected-parts");
        let mode = |packed| ravel::s3_remote::S3ComponentCloneOptions {
            expected_snapshot: Some(snapshot.id),
            packed,
            resume_dir: Some(&stage),
            sparse_catalog: true,
            pack_target_bytes: packed.then_some(4096),
            bank: None,
        };
        let first = temp.path().join("component-first");
        let (_, cold) = remote
            .clone_project_component_with_options(
                project.info().id,
                &branch,
                "assets",
                &first,
                mode(false),
            )
            .unwrap();
        let cold = cold.unwrap();
        assert_eq!(cold.fetched_parts, 9);
        assert_eq!(cold.reused_parts, 0);
        let refused = temp.path().join("component-no-pin");
        assert!(
            remote
                .clone_project_component_with_options(
                    project.info().id,
                    &branch,
                    "assets",
                    &refused,
                    ravel::s3_remote::S3ComponentCloneOptions {
                        expected_snapshot: None,
                        ..mode(true)
                    },
                )
                .is_err()
        );
        assert!(!refused.exists());
        let cache_file = fs::read_dir(&stage)
            .unwrap()
            .map(Result::unwrap)
            .find(|e| e.file_name().to_string_lossy().starts_with("part-"))
            .unwrap();
        let broken = fs::OpenOptions::new()
            .write(true)
            .open(cache_file.path())
            .unwrap();
        broken.set_len(0).unwrap();
        drop(broken);
        let damaged = temp.path().join("component-damaged-part");
        assert!(
            remote
                .clone_project_component_with_options(
                    project.info().id,
                    &branch,
                    "assets",
                    &damaged,
                    mode(true),
                )
                .is_err()
        );
        assert!(!damaged.exists());
        fs::remove_file(cache_file.path()).unwrap();
        let receiver = temp.path().join("component-warm-packed");
        let (projection, warm) = remote
            .clone_project_component_with_options(
                project.info().id,
                &branch,
                "assets",
                &receiver,
                mode(true),
            )
            .unwrap();
        let warm = warm.unwrap();
        assert_eq!(warm.fetched_parts, 1);
        assert_eq!(warm.reused_parts, 8);
        assert_eq!(warm.fetched_bytes + warm.reused_bytes, cold.fetched_bytes);
        assert_eq!(projection.commit, projected_asset.commit);
        let storage = projection.packed_storage.unwrap();
        let placements: Vec<_> = std::iter::once(&storage.pack)
            .chain(&storage.additional_packs)
            .collect();
        assert!(placements.len() >= 2);
        assert!(
            placements
                .iter()
                .any(|pack| pack.entries == 1 && pack.bytes > 64 << 20)
        );
        assert_eq!(placements.iter().map(|pack| pack.entries).sum::<usize>(), 2);
        assert_eq!(
            Repository::open(&receiver)
                .unwrap()
                .verify(true)
                .unwrap()
                .objects
                .commits,
            1
        );
        println!(
            "Selected S3 packed retry fetched {}, reused {}; damaged local part refused; missing part re-fetched",
            warm.fetched_bytes, warm.reused_bytes
        );
    }
    println!(
        "S3 projected exact native closure: app {} bytes/{app_ms} ms, assets {} bytes/{assets_ms} ms, whole {} bytes",
        projected.object_bytes, projected_asset.object_bytes, whole.object_bytes
    );
    println!(
        "S3 exact Project path export: app {} object bytes, large {consumed} object bytes, shared descriptor {descriptor} bytes",
        receipt["transferred_object_bytes"]
    );
}

#[test]
#[ignore = "requires an isolated S3-compatible fixture bucket"]
fn segmented_standalone_blob_transfers_only_one_edited_part_on_real_provider() {
    use std::io::{Read, Seek, SeekFrom, Write};
    let endpoint = std::env::var("RAVEL_S3_TEST_ENDPOINT").unwrap();
    let bucket = std::env::var("RAVEL_S3_TEST_BUCKET").unwrap();
    let prefix = format!("ravel-qualification/{}", uuid::Uuid::new_v4());
    let config = S3Config {
        endpoint: &endpoint,
        bucket: &bucket,
        region: "us-east-1",
        prefix: &prefix,
    };
    let remote = S3Remote::initialize(&config).unwrap();
    let t = tempfile::tempdir().unwrap();
    let source = t.path().join("native");
    fs::create_dir(&source).unwrap();
    let repo = Repository::initialize(&source).unwrap();
    let branch = "main".parse().unwrap();
    let author = Identity {
        name: b"A".to_vec(),
        email: b"a@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let payload = source.join("payload");
    let mut file = fs::File::create(&payload).unwrap();
    let mut block = vec![0; 512 << 10];
    for n in 0..129u16 {
        block.fill(n as u8);
        file.write_all(&block).unwrap();
    }
    file.sync_all().unwrap();
    drop(file);
    let commit = |message: &[u8]| {
        repo.stage_files(vec!["payload".parse().unwrap()]).unwrap();
        repo.commit_staged(&branch, author.clone(), message.to_vec())
            .unwrap()
    };
    let base = commit(b"base");
    let first = remote
        .push(&repo, &Revision::Commit(base), &branch, None)
        .unwrap();
    assert_eq!(first.objects, 3);
    assert!((64 << 20) < first.payload_bytes && first.payload_bytes < (65 << 20));
    let assert_same = |left: &std::path::Path, right: &std::path::Path| {
        let mut left = fs::File::open(left).unwrap();
        let mut right = fs::File::open(right).unwrap();
        let len = left.metadata().unwrap().len();
        assert_eq!(right.metadata().unwrap().len(), len);
        let mut a = vec![0; 64 << 10];
        let mut b = vec![0; a.len()];
        for _ in 0..len.div_ceil(a.len() as u64) {
            left.read_exact(&mut a).unwrap();
            right.read_exact(&mut b).unwrap();
            assert!(a == b, "standalone segmented clone bytes differ");
        }
    };
    let old = t.path().join("old");
    #[cfg(unix)]
    let cache = t.path().join("parts");
    #[cfg(unix)]
    {
        let (downloaded, first_read) = remote.clone_to_resuming(&branch, &old, &cache).unwrap();
        assert_eq!(downloaded.commit, base.to_string());
        assert_eq!(first_read.fetched_parts, 9);
        assert_eq!(first_read.fetched_bytes, (64 << 20) + (512 << 10));
        let repeated = t.path().join("resume-from-cache");
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_ravel"))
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
                "clone",
                "--into",
            ])
            .arg(&repeated)
            .arg("--resume-dir")
            .arg(&cache)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let response: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(response["transfer"]["commit"], base.to_string());
        assert_eq!(response["resume_parts"]["fetched_bytes"], 0);
        assert_eq!(
            response["resume_parts"]["reused_bytes"],
            first_read.fetched_bytes
        );
        assert_same(&repeated.join("payload"), &payload);
        Repository::open(&repeated).unwrap().verify(true).unwrap();
        println!(
            "verified standalone resume: {} part bytes reused, 0 fetched",
            first_read.fetched_bytes
        );
        fs::remove_dir_all(repeated).unwrap(); // Owned disposable test clone.
    }
    #[cfg(not(unix))]
    remote.clone_to(&branch, &old).unwrap();
    assert_same(&old.join("payload"), &payload);
    #[cfg(unix)]
    {
        let receiver_path = t.path().join("tracking-cache-destination");
        fs::create_dir(&receiver_path).unwrap();
        let receiver = Repository::initialize(&receiver_path).unwrap();
        fs::write(receiver_path.join("local"), b"not part of remote content").unwrap();
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(&receiver_path)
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
                "fetch",
                "--into",
                "cached-track",
                "--expect-head",
                &base.to_string(),
                "--resume-dir",
            ])
            .arg(&cache)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["transfer"]["commit"], base.to_string());
        assert_eq!(report["resume_parts"]["fetched_bytes"], 0);
        assert_eq!(
            report["resume_parts"]["reused_bytes"],
            (64 << 20) + (512 << 10)
        );
        assert_eq!(
            receiver
                .read_branch(&"cached-track".parse().unwrap())
                .unwrap(),
            Some(base)
        );
        assert_eq!(receiver.read_branch(&branch).unwrap(), None);
        assert_eq!(receiver.current_branch().unwrap(), branch);
        receiver.verify_commit_closure(base).unwrap();
        assert_eq!(
            fs::read(receiver_path.join("local")).unwrap(),
            b"not part of remote content"
        );
        assert!(!receiver_path.join("payload").exists());
        println!(
            "verified exact S3 fetch reused {} part bytes; active branch and local file unchanged",
            report["resume_parts"]["reused_bytes"]
        );
        drop(receiver);
        fs::remove_dir_all(receiver_path).unwrap();
    }
    let mut file = fs::OpenOptions::new().write(true).open(&payload).unwrap();
    file.seek(SeekFrom::Start(64 << 20)).unwrap();
    file.write_all(&[42]).unwrap();
    file.sync_all().unwrap();
    drop(file);
    let next = commit(b"one byte");
    let update = remote
        .push(&repo, &Revision::Commit(next), &branch, Some(base))
        .unwrap();
    #[cfg(unix)]
    {
        let moved = t.path().join("moved-ref");
        let error = remote
            .clone_to_resuming(&branch, &moved, &cache)
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("different exact repository ref or generation")
        );
        assert!(!moved.exists());
        fs::remove_dir_all(cache).unwrap(); // Owned disposable test stage.
    }
    assert_eq!(update.objects, 3);
    assert!(update.payload_bytes > (512 << 10) && update.payload_bytes < (513 << 10));
    assert!(
        remote
            .push(&repo, &Revision::Commit(next), &branch, Some(base))
            .is_err()
    );
    let retry = remote
        .push(&repo, &Revision::Commit(next), &branch, Some(next))
        .unwrap();
    assert_eq!((retry.objects, retry.payload_bytes), (0, 0));
    let old_repo = Repository::open(&old).unwrap();
    let tracking = "tracking".parse().unwrap();
    let fetched = remote
        .fetch(&branch, &old_repo, &tracking, Some(base))
        .unwrap();
    assert_eq!(fetched.objects, 3);
    assert_eq!(old_repo.read_branch(&tracking).unwrap(), Some(next));
    assert_eq!(old_repo.read_branch(&branch).unwrap(), Some(base));
    assert!(old_repo.verify(true).is_ok());
    drop(old_repo);
    fs::remove_dir_all(old).unwrap(); // Owned disposable test clone.
    let refused = t.path().join("old-head-destination");
    let untouched_stage = t.path().join("unopened-stale-stage");
    for failure in [
        remote
            .clone_to_at(&branch, Some(base), &refused)
            .unwrap_err(),
        remote
            .clone_to_resuming_at(&branch, Some(base), &refused, &untouched_stage)
            .unwrap_err(),
        remote
            .export_paths_at(&branch, &["payload".parse().unwrap()], Some(base), &refused)
            .unwrap_err(),
    ] {
        assert_eq!(failure.kind(), std::io::ErrorKind::WouldBlock);
    }
    assert!(!refused.exists() && !untouched_stage.exists());
    let restored = t.path().join("latest");
    remote.clone_to_at(&branch, Some(next), &restored).unwrap();
    assert_same(&restored.join("payload"), &payload);
    assert!(Repository::open(&restored).unwrap().verify(true).is_ok());
    fs::remove_dir_all(restored).unwrap(); // Owned disposable test clone.
    let selected = t.path().join("segmented-export");
    let (segment, bytes) = remote
        .export_paths(&branch, &["payload".parse().unwrap()], &selected)
        .unwrap();
    assert_eq!(segment.commit, next.to_string());
    assert!((64 << 20) < bytes && bytes < (65 << 20));
    assert_eq!(segment.files, 1);
    assert!(!selected.join(".ravel").exists());
    assert_same(&selected.join("payload"), &payload);
    fs::write(source.join("small"), b"only this tiny remote file").unwrap();
    repo.stage_files(vec!["small".parse().unwrap()]).unwrap();
    let leaf = commit(b"small sibling");
    remote
        .push(&repo, &Revision::Commit(leaf), &branch, Some(next))
        .unwrap();
    let tiny = t.path().join("tiny-sparse");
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
            "export-paths",
            "--expect-head",
            &leaf.to_string(),
            "--select",
            "small",
            "--into",
        ])
        .arg(&tiny)
        .output()
        .unwrap();
    assert!(
        cli.status.success(),
        "{}",
        String::from_utf8_lossy(&cli.stderr)
    );
    let small: serde_json::Value = serde_json::from_slice(&cli.stdout).unwrap();
    assert_eq!(small["export"]["commit"], leaf.to_string());
    let transferred = small["native_bytes_read"].as_u64().unwrap();
    assert!(transferred < 2048);
    assert!(!tiny.join("payload").exists());
    drop(remote);
    assert_eq!(
        fs::read(tiny.join("small")).unwrap(),
        b"only this tiny remote file"
    );
    eprintln!("S3 sparse exact bytes: segmented {bytes}; tiny {transferred}");
    eprintln!(
        "standalone initial/new object bytes: {}/{}; one changed 512 KiB tail part; exact local clone and incremental fetch",
        first.payload_bytes, update.payload_bytes
    );
}

#[test]
#[ignore = "requires an isolated S3-compatible fixture bucket"]
fn large_raw_blob_streams_in_repository_and_project_receivers() {
    use ravel::{
        project::{ComponentSpec, Project},
        snapshots::SnapshotSelector,
    };
    use std::{
        collections::BTreeMap,
        io::{Read, Write},
    };
    let endpoint = std::env::var("RAVEL_S3_TEST_ENDPOINT").unwrap();
    let bucket = std::env::var("RAVEL_S3_TEST_BUCKET").unwrap();
    let prefix = format!("ravel-raw-clone/{}", uuid::Uuid::new_v4());
    let remote = S3Remote::initialize(&S3Config {
        endpoint: &endpoint,
        bucket: &bucket,
        region: "us-east-1",
        prefix: &prefix,
    })
    .unwrap();
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("donor");
    fs::create_dir(&source).unwrap();
    let repo = Repository::initialize(&source).unwrap();
    let branch = "main".parse().unwrap();
    let author = Identity {
        name: b"Raw fixture".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    fs::write(source.join("tiny"), b"old exact tiny").unwrap();
    repo.stage_files(vec!["tiny".parse().unwrap()]).unwrap();
    let base = repo
        .commit_staged(&branch, author.clone(), b"baseline".to_vec())
        .unwrap();
    remote
        .push(&repo, &Revision::Current, &branch, None)
        .unwrap();
    let old = temp.path().join("old");
    remote.clone_to(&branch, &old).unwrap();
    let mut writer = fs::File::create(source.join("raw")).unwrap();
    let mut body = vec![0u8; 1 << 20];
    const SIZE: u64 = (17 << 20) + 71;
    let mut expected = blake3::Hasher::new();
    for value in 0..17u8 {
        body.fill(value);
        writer.write_all(&body).unwrap();
        expected.update(&body);
    }
    writer.write_all(&[201u8; 71]).unwrap();
    expected.update(&[201u8; 71]);
    drop(writer);
    repo.stage_files(vec!["raw".parse().unwrap()]).unwrap();
    let next = repo
        .commit_staged(&branch, author, b"late large raw record".to_vec())
        .unwrap();
    let counts = remote
        .push(&repo, &Revision::Current, &branch, Some(base))
        .unwrap();
    assert_eq!(counts.objects, 3);
    assert!((SIZE..SIZE + 4096).contains(&counts.payload_bytes));
    let model = temp.path().join("model");
    fs::create_dir(&model).unwrap();
    let project = Project::initialize(&model, "project-stdio").unwrap();
    project
        .add_component(
            &repo,
            ComponentSpec {
                name: "asset".into(),
                mount: "assets".into(),
                role: "source".into(),
                requires: vec![],
            },
        )
        .unwrap();
    let intent = project
        .prepare_snapshot(&branch, None, &BTreeMap::new())
        .unwrap();
    let snapshot = project.resume_snapshot(intent.operation).unwrap().id;
    let project_id = project.info().id;
    remote
        .push_project(&project, &SnapshotSelector::Id(snapshot), &branch, None)
        .unwrap();
    let listed = std::process::Command::new(env!("CARGO_BIN_EXE_ravel"))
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
            "--project",
            &project_id.to_string(),
        ])
        .output()
        .unwrap();
    assert!(listed.status.success(), "{listed:?}");
    let refs: serde_json::Value = serde_json::from_slice(&listed.stdout).unwrap();
    assert_eq!(refs["project"], project_id.to_string());
    assert_eq!(
        refs["branches"],
        serde_json::json!([{"branch":"main","head":snapshot.to_string()}])
    );
    assert_eq!(remote.branches().unwrap(), [(branch.clone(), next)]);
    drop(project);
    drop(repo);
    fs::rename(&source, temp.path().join("independent")).unwrap();

    let latest = temp.path().join("latest");
    let loaded = remote.clone_to(&branch, &latest).unwrap();
    assert_eq!(loaded.commit, next.to_string());
    assert!((SIZE..SIZE + 4096).contains(&loaded.payload_bytes));
    let mut check_body = |path: &std::path::Path| {
        let mut file = fs::File::open(path).unwrap();
        assert_eq!(file.metadata().unwrap().len(), SIZE);
        let mut checked = blake3::Hasher::new();
        loop {
            let n = file.read(&mut body).unwrap();
            if n == 0 {
                break;
            }
            checked.update(&body[..n]);
        }
        assert_eq!(checked.finalize(), expected.finalize());
    };
    check_body(&latest.join("raw"));
    Repository::open(&latest).unwrap().verify(true).unwrap();
    let prior = Repository::open(&old).unwrap();
    let incoming = "incoming".parse().unwrap();
    let fetched = remote
        .fetch(&branch, &prior, &incoming, Some(base))
        .unwrap();
    assert_eq!(fetched.commit, next.to_string());
    assert_eq!(fetched.payload_bytes, counts.payload_bytes);
    assert_eq!(prior.read_branch(&branch).unwrap(), Some(base));
    assert_eq!(prior.read_branch(&incoming).unwrap(), Some(next));
    assert!(!old.join("raw").exists());
    prior.verify(true).unwrap();

    let whole = temp.path().join("whole");
    let restored = remote
        .clone_project(project_id, &branch, &whole, &branch)
        .unwrap();
    assert_eq!(restored.snapshot, snapshot.to_string());
    let extracted = temp.path().join("project-files");
    Project::open(&whole)
        .unwrap()
        .materialize_snapshot(&SnapshotSelector::Id(snapshot), &extracted)
        .unwrap();
    check_body(&extracted.join("assets/raw"));
    let selected = temp.path().join("selected");
    let component = remote
        .clone_project_component(project_id, &branch, "asset", &selected)
        .unwrap();
    assert_eq!(component.commit, next.to_string());
    let files = temp.path().join("selected-files");
    let component = Repository::open(&selected).unwrap();
    component.verify(true).unwrap();
    component.materialize(&Revision::Current, &files).unwrap();
    check_body(&files.join("raw"));
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires an isolated S3-compatible fixture bucket"]
fn real_s3_workspace_reuses_verified_shared_large_payload_only() {
    use ravel::{
        project::{ComponentSpec, Project},
        project_exchange::RemoteWorkspaceSelection,
        snapshots::SnapshotSelector,
    };
    use std::{collections::BTreeMap, time::Instant};
    let endpoint = std::env::var("RAVEL_S3_TEST_ENDPOINT").unwrap();
    let bucket = std::env::var("RAVEL_S3_TEST_BUCKET").unwrap();
    let prefix = format!("ravel-shared-working-export/{}", uuid::Uuid::new_v4());
    let remote = S3Remote::initialize(&S3Config {
        endpoint: &endpoint,
        bucket: &bucket,
        region: "us-east-1",
        prefix: &prefix,
    })
    .unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let home = root.join("project");
    fs::create_dir(&home).unwrap();
    let project = Project::initialize(&home, "shared-provider-export").unwrap();
    let branch = "main".parse().unwrap();
    let real = fs::read("/bin/bash").unwrap();
    assert!(real.len() > 64 << 10);
    let length = (8 << 20) + 17;
    let shared = real
        .iter()
        .cycle()
        .take(length)
        .copied()
        .collect::<Vec<_>>();
    let mut distinct = shared.clone();
    distinct[length / 2] ^= 1;
    for (name, payload) in [("alpha", &shared), ("beta", &shared), ("gamma", &distinct)] {
        let home = root.join(name);
        fs::create_dir(&home).unwrap();
        let repo = Repository::initialize(&home).unwrap();
        fs::write(home.join("tool.bin"), payload).unwrap();
        repo.stage_files(vec!["tool.bin".parse().unwrap()]).unwrap();
        repo.commit_staged(
            &branch,
            Identity {
                name: b"Fixture".to_vec(),
                email: b"fixture@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            b"actual tool-byte workspace fixture".to_vec(),
        )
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
    }
    let pending = project
        .prepare_snapshot(&branch, None, &BTreeMap::new())
        .unwrap();
    let snapshot = project.resume_snapshot(pending.operation).unwrap();
    remote
        .push_project(&project, &SnapshotSelector::Id(snapshot.id), &branch, None)
        .unwrap();

    let mut measured = BTreeMap::new();
    for (label, names) in [
        ("alpha-only", vec!["alpha"]),
        ("beta-only", vec!["beta"]),
        ("gamma-only", vec!["gamma"]),
        ("repeated", vec!["alpha", "beta"]),
        ("distinct", vec!["alpha", "gamma"]),
    ] {
        let output = root.join(label);
        let components = names
            .iter()
            .map(|name| (*name).to_owned())
            .collect::<Vec<_>>();
        let start = Instant::now();
        let (result, bytes, descriptor) = remote
            .export_project_workspace(
                project.info().id,
                &branch,
                &RemoteWorkspaceSelection {
                    components: &components,
                    include_dependencies: false,
                    expect_snapshot: Some(snapshot.id),
                },
                &output,
            )
            .unwrap();
        assert_eq!(result.components.len(), names.len());
        assert_eq!(result.snapshot, snapshot.id.to_string());
        for name in names {
            let expected = if name == "gamma" { &distinct } else { &shared };
            assert_eq!(
                &fs::read(output.join(name).join("tool.bin")).unwrap(),
                expected
            );
        }
        assert!(!output.join(".ravel").exists());
        println!(
            "staged-workspace,{label},{bytes},{descriptor},{}",
            start.elapsed().as_millis()
        );
        measured.insert(label, bytes);
    }
    use std::{
        io::{Seek, SeekFrom, Write},
        os::unix::fs::MetadataExt,
    };
    let alpha = root.join("repeated/alpha/tool.bin");
    let beta = root.join("repeated/beta/tool.bin");
    assert_ne!(
        fs::metadata(&alpha).unwrap().ino(),
        fs::metadata(&beta).unwrap().ino()
    );
    let mut alpha_file = fs::OpenOptions::new().write(true).open(alpha).unwrap();
    alpha_file.seek(SeekFrom::Start(5)).unwrap();
    alpha_file.write_all(&[shared[5] ^ 1]).unwrap();
    assert_eq!(fs::read(beta).unwrap(), shared);
    assert_eq!(
        measured["alpha-only"] + measured["beta-only"] - measured["repeated"],
        length as u64
    );
    assert_eq!(
        measured["alpha-only"] + measured["gamma-only"],
        measured["distinct"]
    );
}

#[test]
#[ignore = "requires an isolated S3-compatible fixture bucket"]
fn incremental_project_fetch_reuses_large_local_bodies_and_reconciles_two_repositories() {
    use ravel::{
        project::{ComponentSpec, Project},
        snapshots::SnapshotSelector,
    };
    use std::{
        collections::BTreeMap,
        io::{Read, Write},
    };
    let endpoint = std::env::var("RAVEL_S3_TEST_ENDPOINT").unwrap();
    let bucket = std::env::var("RAVEL_S3_TEST_BUCKET").unwrap();
    let prefix = format!("ravel-project-fetch/{}", uuid::Uuid::new_v4());
    let remote = S3Remote::initialize(&S3Config {
        endpoint: &endpoint,
        bucket: &bucket,
        region: "us-east-1",
        prefix: &prefix,
    })
    .unwrap();
    let t = tempfile::tempdir().unwrap();
    let branch = "main".parse().unwrap();
    let tracking = "peer".parse().unwrap();
    let commit = |repo: &Repository, file: &str| {
        repo.stage_files(vec![file.parse().unwrap()]).unwrap();
        repo.commit_staged(
            &branch,
            Identity {
                name: b"Fixture".to_vec(),
                email: b"fixture@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            file.as_bytes().to_vec(),
        )
        .unwrap()
    };
    let component = |name: &str| {
        let p = t.path().join(name);
        fs::create_dir(&p).unwrap();
        Repository::initialize(&p).unwrap()
    };
    let app = component("app");
    let lib = component("lib");
    let part = vec![0x53; 1 << 20];
    let mut body = fs::File::create(app.info().root.join("large")).unwrap();
    for _ in 0..65 {
        body.write_all(&part).unwrap();
    }
    drop(body);
    commit(&app, "large");
    fs::write(lib.info().root.join("lib"), b"first").unwrap();
    commit(&lib, "lib");

    let source = t.path().join("source");
    fs::create_dir(&source).unwrap();
    let project = Project::initialize(&source, "fetch-proof").unwrap();
    for (name, repo) in [("app", &app), ("lib", &lib)] {
        project
            .add_component(
                repo,
                ComponentSpec {
                    name: name.into(),
                    mount: name.into(),
                    role: "source".into(),
                    requires: vec![],
                },
            )
            .unwrap();
    }
    let pending = project
        .prepare_snapshot(&branch, None, &BTreeMap::new())
        .unwrap();
    let first = project.resume_snapshot(pending.operation).unwrap();
    remote
        .push_project(&project, &SnapshotSelector::Id(first.id), &branch, None)
        .unwrap();
    let receiver = t.path().join("receiver");
    remote
        .clone_project_at(
            project.info().id,
            &branch,
            &receiver,
            &branch,
            Some(first.id),
        )
        .unwrap();
    let receiver = Project::open(&receiver).unwrap();
    let app_binding = receiver
        .components()
        .unwrap()
        .into_iter()
        .find(|row| row.component.name == "app")
        .unwrap()
        .local_root
        .unwrap();
    let bound_app = Repository::open(&app_binding).unwrap();
    let old_head = bound_app.read_branch(&branch).unwrap();
    fs::write(app_binding.join("local"), b"private").unwrap();
    bound_app
        .stage_files(vec!["local".parse().unwrap()])
        .unwrap();
    fs::write(app_binding.join("local"), b"dirty local").unwrap();
    let old_status = serde_json::to_value(bound_app.status(&branch, true).unwrap()).unwrap();

    fs::write(app.info().root.join("src"), b"incoming app").unwrap();
    commit(&app, "src");
    fs::write(lib.info().root.join("lib"), b"incoming lib").unwrap();
    commit(&lib, "lib");
    let revisions = BTreeMap::from([
        ("app".into(), Revision::Current),
        ("lib".into(), Revision::Current),
    ]);
    let pending = project
        .prepare_snapshot(&branch, Some(first.id), &revisions)
        .unwrap();
    let next = project.resume_snapshot(pending.operation).unwrap();
    remote
        .push_project(
            &project,
            &SnapshotSelector::Id(next.id),
            &branch,
            Some(first.id),
        )
        .unwrap();

    assert_eq!(
        remote
            .fetch_project(&receiver, &branch, &tracking, first.id, None)
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::WouldBlock
    );
    assert!(receiver.snapshot_tracking_refs().unwrap().is_empty());
    let options = ravel::s3_remote::ProjectFetchOptions {
        reuse_local_metadata: true,
        ..Default::default()
    };
    let (received, _) = remote
        .fetch_project_with_options(&receiver, &branch, &tracking, next.id, None, options)
        .unwrap();
    let provider = received.provider.unwrap();
    assert_eq!(provider.blob_objects, 2);
    assert_eq!(provider.blob_bytes, 24);
    assert!(provider.metadata_bytes < 8192 && provider.descriptor_bytes < 32768);
    assert_eq!(provider.metadata_objects, 4);
    assert!(provider.reused_metadata_objects >= 4);
    assert!(received.reused_objects >= 6 && received.copied_bytes < 8192);
    let (default_path, _) = remote
        .fetch_project_with_options(
            &receiver,
            &branch,
            &tracking,
            next.id,
            Some(next.id),
            Default::default(),
        )
        .unwrap();
    let default_provider = default_path.provider.unwrap();
    assert_eq!(default_provider.reused_metadata_objects, 0);
    assert!(default_provider.metadata_objects >= 8);
    let (repeated, _) = remote
        .fetch_project_with_options(
            &receiver,
            &branch,
            &tracking,
            next.id,
            Some(next.id),
            options,
        )
        .unwrap();
    assert_eq!(repeated.copied_objects, 0);
    let repeated = repeated.provider.unwrap();
    assert_eq!(repeated.blob_bytes, 0);
    assert_eq!(repeated.metadata_bytes, 0);
    assert_eq!(repeated.metadata_objects, 0);
    assert!(repeated.reused_metadata_objects >= 8);
    assert_eq!(receiver.snapshot_ref(&branch).unwrap(), Some(first.id));
    assert_eq!(bound_app.read_branch(&branch).unwrap(), old_head);
    assert_eq!(
        serde_json::to_value(bound_app.status(&branch, true).unwrap()).unwrap(),
        old_status
    );

    drop(remote);
    for repo in [app, lib] {
        fs::rename(
            &repo.info().root,
            repo.info().root.with_extension("offline"),
        )
        .unwrap();
    }
    let selected = SnapshotSelector::Tracking(tracking.clone());
    receiver.verify_snapshot(&selected, true).unwrap();
    let output = t.path().join("offline-output");
    receiver.materialize_snapshot(&selected, &output).unwrap();
    assert_eq!(fs::read(output.join("app/src")).unwrap(), b"incoming app");
    assert_eq!(fs::read(output.join("lib/lib")).unwrap(), b"incoming lib");
    let mut restored = fs::File::open(output.join("app/large")).unwrap();
    let mut chunk = vec![0; part.len()];
    for _ in 0..65 {
        restored.read_exact(&mut chunk).unwrap();
        assert_eq!(chunk, part);
    }
    assert_eq!(restored.read(&mut [0]).unwrap(), 0);
    let proposal = receiver
        .prepare_snapshot_from_tracking(&tracking, &branch, first.id, next.id)
        .unwrap();
    assert_eq!(proposal.snapshot.id, next.id);
    assert_eq!(receiver.snapshot_ref(&branch).unwrap(), Some(first.id));
    assert_eq!(
        receiver.resume_snapshot(proposal.operation).unwrap().id,
        next.id
    );
}

#[cfg(unix)]
#[test]
#[ignore = "requires an isolated S3-compatible fixture bucket"]
fn pinned_project_fetch_restores_segmented_blob_from_verified_resume_parts() {
    use ravel::{
        project::{ComponentSpec, Project},
        snapshots::SnapshotSelector,
    };
    use std::{
        collections::BTreeMap,
        io::{Read, Write},
    };
    let endpoint = std::env::var("RAVEL_S3_TEST_ENDPOINT").unwrap();
    let bucket = std::env::var("RAVEL_S3_TEST_BUCKET").unwrap();
    let prefix = format!("ravel-project-fetch-resume/{}", uuid::Uuid::new_v4());
    let remote = S3Remote::initialize(&S3Config {
        endpoint: &endpoint,
        bucket: &bucket,
        region: "us-east-1",
        prefix: &prefix,
    })
    .unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let donor = root.join("donor");
    let producer = root.join("producer");
    let receiver = root.join("receiver");
    let cache = root.join("exact-parts");
    fs::create_dir(&donor).unwrap();
    fs::create_dir(&producer).unwrap();
    let repo = Repository::initialize(&donor).unwrap();
    let project = Project::initialize(&producer, "fetch-resume").unwrap();
    let branch = "main".parse().unwrap();
    let tracking = "peer".parse().unwrap();
    let commit = |name: &str| {
        repo.stage_files(vec![name.parse().unwrap()]).unwrap();
        repo.commit_staged(
            &branch,
            Identity {
                name: b"Fixture".to_vec(),
                email: b"fixture@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            name.as_bytes().to_vec(),
        )
        .unwrap()
    };
    fs::write(donor.join("base"), b"small baseline").unwrap();
    commit("base");
    project
        .add_component(
            &repo,
            ComponentSpec {
                name: "data".into(),
                mount: "data".into(),
                role: "source".into(),
                requires: vec![],
            },
        )
        .unwrap();
    let propose = project
        .prepare_snapshot(&branch, None, &BTreeMap::new())
        .unwrap();
    let first = project.resume_snapshot(propose.operation).unwrap();
    remote
        .push_project(&project, &SnapshotSelector::Id(first.id), &branch, None)
        .unwrap();
    remote
        .clone_project_at(
            project.info().id,
            &branch,
            &receiver,
            &branch,
            Some(first.id),
        )
        .unwrap();
    let receiver = Project::open(&receiver).unwrap();

    const PART: usize = 8 << 20;
    const TOTAL: u64 = 8 * PART as u64 + 27;
    let material = vec![0x62; PART];
    let mut body = fs::File::create(donor.join("new")).unwrap();
    for _ in 0..8 {
        body.write_all(&material).unwrap();
    }
    body.write_all(&[0x41; 27]).unwrap();
    drop(body);
    commit("new");
    let propose = project
        .prepare_snapshot(
            &branch,
            Some(first.id),
            &BTreeMap::from([("data".into(), Revision::Current)]),
        )
        .unwrap();
    let next = project.resume_snapshot(propose.operation).unwrap();
    remote
        .push_project(
            &project,
            &SnapshotSelector::Id(next.id),
            &branch,
            Some(first.id),
        )
        .unwrap();

    let prohibited = receiver.info().root.join("not-private-scratch");
    assert!(
        remote
            .fetch_project_resuming(&receiver, &branch, &tracking, next.id, None, &prohibited)
            .is_err()
    );
    assert!(!prohibited.exists());
    assert!(receiver.snapshot_tracking_refs().unwrap().is_empty());

    let other = root.join("cache-donor");
    let (_, seeded) = remote
        .clone_project_resuming_at(
            project.info().id,
            &branch,
            &other,
            &branch,
            Some(next.id),
            &cache,
        )
        .unwrap();
    assert_eq!(seeded.fetched_bytes, PART as u64 + 27);
    fs::remove_dir_all(other).unwrap(); // Private fixture; only the verified resume parts survive.
    let (loaded, parts) = remote
        .fetch_project_resuming(&receiver, &branch, &tracking, next.id, None, &cache)
        .unwrap();
    let bytes = loaded.provider.unwrap();
    assert_eq!(bytes.blob_bytes, 0);
    assert_eq!(bytes.reused_part_bytes, TOTAL);
    assert_eq!(parts.fetched_parts, 0);
    assert_eq!(parts.reused_parts, 9);
    assert_eq!(receiver.snapshot_ref(&branch).unwrap(), Some(first.id));
    drop(remote);
    fs::rename(donor, root.join("donor-offline")).unwrap();
    let files = root.join("offline");
    let selected = SnapshotSelector::Tracking(tracking);
    receiver.verify_snapshot(&selected, true).unwrap();
    receiver.materialize_snapshot(&selected, &files).unwrap();
    let mut actual = fs::File::open(files.join("data/new")).unwrap();
    let mut read = vec![0; PART];
    for _ in 0..8 {
        actual.read_exact(&mut read).unwrap();
        assert_eq!(read, material);
    }
    let mut tail = [0; 27];
    actual.read_exact(&mut tail).unwrap();
    assert_eq!(tail, [0x41; 27]);
    assert_eq!(actual.read(&mut [0]).unwrap(), 0);
}

#[test]
#[cfg(unix)]
#[ignore = "requires the actual isolated S3 provider"]
fn actual_s3_artifact_restores_exact_bytes_without_local_run_or_source() {
    let endpoint = std::env::var("RAVEL_S3_TEST_ENDPOINT").unwrap();
    let bucket = std::env::var("RAVEL_S3_TEST_BUCKET").unwrap();
    let prefix = format!("ravel-artifacts/{}", uuid::Uuid::new_v4());
    let config = S3Config {
        endpoint: &endpoint,
        region: "us-east-1",
        bucket: &bucket,
        prefix: &prefix,
    };
    let remote = S3Remote::initialize(&config).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("sender");
    fs::create_dir(&source).unwrap();
    let repo = Repository::initialize(&source).unwrap();
    let report = b"verified-report";
    let task = "schema=1\nname='fixture'\n[[tasks]]\nname='artifact'\nargv=['/bin/sh','-c','cp data output.bin; cp data duplicate.bin; touch empty; printf verified-report > report.txt']\noutputs=['output.bin','duplicate.bin','empty','report.txt']\n";
    let mut x = 10991u32;
    let bytes: Vec<u8> = (0..(9 * 1024 * 1024 + 13))
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x >> 16) as u8
        })
        .collect();
    fs::write(source.join("pipeline.toml"), task).unwrap();
    fs::write(source.join("data"), &bytes).unwrap();
    repo.stage_files(vec![
        "pipeline.toml".parse().unwrap(),
        "data".parse().unwrap(),
    ])
    .unwrap();
    let who = Identity {
        name: b"Fixture".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let head = repo
        .commit_staged(&"main".parse().unwrap(), who, b"artifact source".to_vec())
        .unwrap();
    let plan = repo
        .pipeline_plan(&Revision::Commit(head), &"pipeline.toml".parse().unwrap())
        .unwrap();
    let store = ravel::run_store::RunStore::open(&source.join(".ravel"), true).unwrap();
    let run = store
        .run_trusted_host(&plan, |into| {
            repo.materialize(&Revision::Commit(head), into).map(|_| ())
        })
        .unwrap();
    let artifact = store.run_artifacts(run.id).unwrap().remove(0).1;
    let command = || {
        let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_ravel"));
        cmd.arg("--at").arg(&source).args([
            "--json",
            "remote",
            "s3",
            "--endpoint",
            &endpoint,
            "--bucket",
            &bucket,
            "--prefix",
            &prefix,
        ]);
        cmd
    };
    let publish = command()
        .args(["artifact-push", &artifact.id])
        .output()
        .unwrap();
    assert!(
        publish.status.success(),
        "{}",
        String::from_utf8_lossy(&publish.stderr)
    );
    let receipt: serde_json::Value = serde_json::from_slice(&publish.stdout).unwrap();
    assert_eq!(
        receipt["artifact_transfer"]["uploaded_body_bytes"],
        bytes.len() + report.len()
    );
    assert_eq!(
        receipt["artifact_transfer"]["logical_bytes"],
        bytes.len() * 2 + report.len()
    );
    assert_eq!(receipt["artifact_transfer"]["distinct_blobs"], 3);
    let repeat = remote
        .push_artifact(&store, artifact.id.parse().unwrap())
        .unwrap();
    assert!(!repeat.descriptor_new);
    assert_eq!(repeat.uploaded_body_bytes, 0);
    assert!(remote.branches().unwrap().is_empty());
    fs::rename(&source, temp.path().join("offline")).unwrap();
    let dest = temp.path().join("download");
    let fetched = command()
        .args(["artifact-fetch", &artifact.id, "--into"])
        .arg(&dest)
        .output()
        .unwrap();
    assert!(
        fetched.status.success(),
        "{}",
        String::from_utf8_lossy(&fetched.stderr)
    );
    assert_eq!(fs::read(dest.join("output.bin")).unwrap(), bytes);
    assert_eq!(fs::read(dest.join("duplicate.bin")).unwrap(), bytes);
    assert_eq!(fs::read(dest.join("empty")).unwrap(), b"");
    assert_eq!(fs::read(dest.join("report.txt")).unwrap(), report);
    let selected = temp.path().join("selected-report");
    let result = command()
        .args([
            "artifact-fetch",
            &artifact.id,
            "--select",
            "empty",
            "--select",
            "report.txt",
            "--into",
        ])
        .arg(&selected)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let projection: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(projection["projection"]["original_id"], artifact.id);
    assert_ne!(projection["projection"]["artifact"]["id"], artifact.id);
    assert_eq!(
        projection["projection"]["selected_unique_blob_bytes"],
        report.len()
    );
    assert_eq!(fs::read(selected.join("empty")).unwrap(), b"");
    assert_eq!(fs::read(selected.join("report.txt")).unwrap(), report);
    assert!(!selected.join("output.bin").exists());
    assert!(!selected.join("duplicate.bin").exists());
    assert!(remote.branches().unwrap().is_empty());
}

#[test]
#[ignore = "requires real S3 and a little over 1 GiB of disposable scratch"]
fn wide_prefix_streams_a_blob_above_legacy_size_without_repeating_payload() {
    use ravel::{
        format::{Commit, MetadataObject, Mode, TreeEntry},
        s3_remote::SegmentProfile,
    };
    use std::io::{self, Read};
    let endpoint = std::env::var("RAVEL_S3_TEST_ENDPOINT").unwrap();
    let bucket = std::env::var("RAVEL_S3_TEST_BUCKET").unwrap();
    let base = format!("wide-blob/{}", uuid::Uuid::new_v4());
    let ordinary = format!("{base}/ordinary");
    let wide = format!("{base}/wide");
    let config = |prefix| S3Config {
        endpoint: &endpoint,
        bucket: &bucket,
        region: "us-east-1",
        prefix,
    };
    let legacy = S3Remote::initialize(&config(&ordinary)).unwrap();
    let remote = S3Remote::initialize_wide(&config(&wide)).unwrap();
    assert_eq!(legacy.segment_profile(), SegmentProfile::Standard);
    assert_eq!(
        S3Remote::open(&config(&wide)).unwrap().segment_profile(),
        SegmentProfile::Wide
    );
    let tmp = tempfile::tempdir().unwrap();
    let origin = tmp.path().join("producer");
    fs::create_dir(&origin).unwrap();
    let sender = Repository::initialize(&origin).unwrap();
    let size = (513u64 << 20) + 137;
    let blob = sender
        .pool()
        .put_blob(io::repeat(0x51).take(size), size)
        .unwrap();
    let tree = sender
        .pool()
        .put_metadata(&MetadataObject::Tree(vec![TreeEntry {
            name: b"wide.bin".to_vec(),
            mode: Mode::File,
            child: blob,
        }]))
        .unwrap();
    let identity = Identity {
        name: b"Fixture".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let tip = sender
        .pool()
        .put_metadata(&MetadataObject::Commit(Commit {
            root: tree,
            parents: Vec::new(),
            author: identity.clone(),
            committer: identity,
            message: b"real wide profile Blob".to_vec(),
            git_witness: None,
        }))
        .unwrap();
    let branch = "main".parse().unwrap();
    sender.compare_and_set_branch(&branch, None, tip).unwrap();
    assert!(
        legacy
            .push(&sender, &Revision::Commit(tip), &branch, None)
            .is_err()
    );
    assert!(legacy.head(&branch).unwrap().is_none());
    let first = remote
        .push(&sender, &Revision::Commit(tip), &branch, None)
        .unwrap();
    assert_eq!(first.commit, tip.to_string());
    assert!(first.payload_bytes > (8 << 20) && first.payload_bytes < (10 << 20));
    drop(sender);
    fs::rename(&origin, tmp.path().join("producer-offline")).unwrap();
    let received = tmp.path().join("receiver");
    fs::create_dir(&received).unwrap();
    let receiver = Repository::initialize(&received).unwrap();
    let tracking = "tracking".parse().unwrap();
    remote
        .fetch_at(&branch, &receiver, &tracking, None, Some(tip))
        .unwrap();
    assert_eq!(receiver.read_branch(&tracking).unwrap(), Some(tip));
    receiver.pool().verify_blob(blob).unwrap();
    receiver.verify(true).unwrap();
}

#[test]
#[ignore = "requires isolated S3-compatible fixture bucket"]
fn actual_provider_preserves_ref_page_scope_and_cli_continuation() {
    let endpoint = std::env::var("RAVEL_S3_TEST_ENDPOINT").unwrap();
    let bucket = std::env::var("RAVEL_S3_TEST_BUCKET").unwrap();
    let prefix = format!("qualified-ref-pages/{}", uuid::Uuid::new_v4());
    let remote = S3Remote::initialize(&S3Config {
        endpoint: &endpoint,
        bucket: &bucket,
        region: "us-east-1",
        prefix: &prefix,
    })
    .unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(tmp.path()).unwrap();
    fs::write(tmp.path().join("data"), b"independent ref-page control").unwrap();
    repo.stage_files(vec!["data".parse().unwrap()]).unwrap();
    let head = repo
        .commit_staged(
            &"main".parse().unwrap(),
            Identity {
                name: b"Fixture".to_vec(),
                email: b"fixture@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            b"exact pages".to_vec(),
        )
        .unwrap();
    for name in [
        "release/v3",
        "release",
        "release/v1",
        "releases/v1",
        "release/v2",
    ] {
        remote
            .push(&repo, &Revision::Commit(head), &name.parse().unwrap(), None)
            .unwrap();
    }
    let page = |after: Option<&str>| {
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_ravel"));
        command.args([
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
            "--limit",
            "2",
            "--scope",
            "release",
        ]);
        if let Some(after) = after {
            command.args(["--after", after]);
        }
        let result = command.output().unwrap();
        assert!(result.status.success(), "{result:?}");
        serde_json::from_slice::<serde_json::Value>(&result.stdout).unwrap()
    };
    let first = page(None);
    assert_eq!(first["branches"].as_array().unwrap().len(), 2);
    assert_eq!(
        first["branches"][0],
        serde_json::json!({"branch":"release/v1","head":head.to_string()})
    );
    assert_eq!(
        first["branches"][1],
        serde_json::json!({"branch":"release/v2","head":head.to_string()})
    );
    let cursor = first["next_after"].as_str().unwrap();
    assert_eq!(cursor, "release/v2");
    let rest = page(Some(cursor));
    assert_eq!(
        rest["branches"],
        serde_json::json!([{"branch":"release/v3","head":head.to_string()}])
    );
    assert!(rest["next_after"].is_null());
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires real isolated S3 and 560 MiB of scratch for wide artifact validation"]
fn actual_s3_wide_artifact_has_independent_push_fetch_and_projection_budgets() {
    use std::{
        io::{Read, Seek, SeekFrom},
        process::Command,
    };
    let endpoint = std::env::var("RAVEL_S3_TEST_ENDPOINT").unwrap();
    let bucket = std::env::var("RAVEL_S3_TEST_BUCKET").unwrap();
    let prefix = format!("ravel-wide-artifact/{}", uuid::Uuid::new_v4());
    let remote = S3Remote::initialize(&S3Config {
        endpoint: &endpoint,
        region: "us-east-1",
        bucket: &bucket,
        prefix: &prefix,
    })
    .unwrap();
    let temp = tempfile::tempdir().unwrap();
    let sender = temp.path().join("sender");
    fs::create_dir(&sender).unwrap();
    let repo = Repository::initialize(&sender).unwrap();
    let size = (8u64 << 20) + (256 << 10);
    let names: Vec<_> = (0..64).map(|i| format!("part{i:02}.bin")).collect();
    let total = size * names.len() as u64;
    let task = format!(
        "printf 'ravel' > part00.bin; truncate -s {size} part00.bin;          printf 'end!' | dd of=part00.bin bs=1 seek={} conv=notrunc status=none; {}",
        size - 4,
        names[1..]
            .iter()
            .map(|name| format!("ln part00.bin {name}"))
            .collect::<Vec<_>>()
            .join("; "),
    );
    fs::write(
        sender.join("pipeline.toml"),
        format!(
            "schema=1\nname='wide'\n[[tasks]]\nname='build'\nargv={}\noutputs={}\n",
            serde_json::json!(["/bin/sh", "-ec", task]),
            serde_json::json!(&names),
        ),
    )
    .unwrap();
    let pipeline = "pipeline.toml".parse().unwrap();
    repo.stage_files(vec![pipeline]).unwrap();
    let head = repo
        .commit_staged(
            &"main".parse().unwrap(),
            Identity {
                name: b"Fixture".to_vec(),
                email: b"fixture@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            b"artifact source".to_vec(),
        )
        .unwrap();
    let plan = repo
        .pipeline_plan(&Revision::Commit(head), &"pipeline.toml".parse().unwrap())
        .unwrap();
    let store = ravel::run_store::RunStore::open(&sender.join(".ravel"), true)
        .unwrap()
        .with_artifact_byte_budget(Some(total));
    let run = store
        .run_trusted_host(&plan, |into| {
            repo.materialize(&Revision::Commit(head), into).map(|_| ())
        })
        .unwrap();
    assert_eq!(run.state, "succeeded");
    let artifact = store.run_artifacts(run.id).unwrap().remove(0).1;
    let id = artifact.id.parse().unwrap();
    assert!(
        remote
            .push_artifact(&store, id)
            .unwrap_err()
            .to_string()
            .contains("byte budget")
    );
    let total_text = total.to_string();
    let receipt = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(&sender)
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
            "artifact-push",
            &artifact.id,
            "--artifact-budget",
            &total_text,
        ])
        .output()
        .unwrap();
    assert!(
        receipt.status.success(),
        "{}",
        String::from_utf8_lossy(&receipt.stderr)
    );
    let receipt: serde_json::Value = serde_json::from_slice(&receipt.stdout).unwrap();
    assert_eq!(receipt["artifact_transfer"]["logical_bytes"], total);
    assert_eq!(receipt["artifact_transfer"]["unique_body_bytes"], size);
    assert_eq!(receipt["artifact_transfer"]["uploaded_body_bytes"], size);
    fs::rename(&sender, temp.path().join("unavailable-sender")).unwrap();
    let dest = temp.path().join("restored");
    assert!(
        remote
            .fetch_artifact(id, &dest)
            .unwrap_err()
            .to_string()
            .contains("byte budget")
    );
    assert!(!dest.exists());
    assert!(
        remote
            .fetch_artifact_paths_with_budget(
                id,
                &dest,
                &["part17.bin".parse().unwrap()],
                Some(size - 1),
            )
            .is_err()
    );
    let selected = temp.path().join("selected");
    let projection = remote
        .fetch_artifact_paths(id, &selected, &["part17.bin".parse().unwrap()])
        .unwrap();
    assert_eq!(projection.selected_logical_bytes, size);
    assert_eq!(fs::read_dir(selected).unwrap().count(), 1);
    assert_eq!(
        remote
            .fetch_artifact_resuming(id, &dest, &[], Some(total), &temp.path().join("resume"))
            .map(|(projection, stats)| {
                assert_eq!(stats.fetched_bytes, size);
                projection.artifact
            })
            .unwrap(),
        artifact
    );
    let (_, retry) = remote
        .fetch_artifact_resuming(
            id,
            &temp.path().join("resumed-only"),
            &["part17.bin".parse().unwrap()],
            None,
            &temp.path().join("resume"),
        )
        .unwrap();
    assert_eq!(retry.reused_bytes, size);
    assert_eq!(retry.fetched_bytes, 0);
    let first = dest.join(&names[0]);
    fs::write(first, b"independent ordinary file").unwrap();
    for row in names.into_iter().skip(1) {
        let mut file = fs::File::open(dest.join(row)).unwrap();
        assert_eq!(file.metadata().unwrap().len(), size);
        let mut first = [0; 5];
        file.read_exact(&mut first).unwrap();
        assert_eq!(&first, b"ravel");
        file.seek(SeekFrom::End(-4)).unwrap();
        let mut last = [0; 4];
        file.read_exact(&mut last).unwrap();
        assert_eq!(&last, b"end!");
    }
}

#[test]
#[ignore = "requires a real isolated endpoint and >64 MiB of temporary data"]
fn exact_layout_allows_range_reads_without_fetching_an_unrelated_segment() {
    use object_store::{ObjectStore, aws::AmazonS3Builder, path::Path as S3Path};
    use ravel::format::{Kind, MetadataObject};
    use std::io::Write;
    const PART: usize = 8 << 20;
    let length = (64 << 20) + 137;
    let endpoint = std::env::var("RAVEL_S3_TEST_ENDPOINT").unwrap();
    let bucket = std::env::var("RAVEL_S3_TEST_BUCKET").unwrap();
    let prefix = format!("ravel-range-fixture/{}", uuid::Uuid::new_v4());
    let remote = S3Remote::initialize(&S3Config {
        endpoint: &endpoint,
        region: "us-east-1",
        bucket: &bucket,
        prefix: &prefix,
    })
    .unwrap();
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("source");
    fs::create_dir(&root).unwrap();
    let repo = Repository::initialize(&root).unwrap();
    let mut data = fs::File::create(root.join("payload")).unwrap();
    for marker in 0..8u8 {
        data.write_all(&vec![marker; PART]).unwrap();
    }
    data.write_all(&[8; 137]).unwrap();
    drop(data);
    let main = "main".parse().unwrap();
    repo.stage_files(vec!["payload".parse().unwrap()]).unwrap();
    let head = repo
        .commit_staged(
            &main,
            Identity {
                name: b"Fixture".to_vec(),
                email: b"fixture@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            b"segmented".to_vec(),
        )
        .unwrap();
    let commit = repo
        .inspect_revision(&Revision::Commit(head))
        .unwrap()
        .commit;
    let MetadataObject::Tree(entries) = repo.pool().get_metadata(commit.root, Kind::Tree).unwrap()
    else {
        panic!("expected the exact fixture Tree");
    };
    let blob = entries[0].child;
    remote
        .push(&repo, &Revision::Commit(head), &main, None)
        .unwrap();
    let failed = remote
        .verify_repository_blob_layout(blob, Some(length - 1))
        .unwrap_err();
    assert!(failed.to_string().contains("byte budget"));
    let layout = remote
        .verify_repository_blob_layout(blob, Some(length))
        .unwrap();
    assert_eq!(layout.parts, 9);
    let digest = layout.layout.parse().unwrap();
    let impossible = temp.path().join("must-not-exist");
    assert!(
        remote
            .export_repository_blob_range(blob, blob, 0, 1, &impossible, None)
            .is_err()
    );
    assert!(
        remote
            .export_repository_blob_range(blob, digest, u64::MAX, 17, &impossible, None)
            .is_err()
    );
    assert!(
        remote
            .export_repository_blob_range(blob, digest, length, 1, &impossible, None)
            .is_err()
    );
    assert!(!impossible.exists());
    let tail = temp.path().join("end");
    let short = remote
        .export_repository_blob_range(blob, digest, length - 17, 17, &tail, None)
        .unwrap();
    assert_eq!(short.fetched_body_bytes, 137);
    assert_eq!(fs::read(&tail).unwrap(), [8; 17]);

    // This is our disposable fixture prefix. Change only the unrelated final
    // part; the receiver must still read the independently pinned early range.
    let body = ravel::object::blob_id(&[8; 137]);
    let key = S3Path::parse(format!("{prefix}/project-object-parts/v1/{body}")).unwrap();
    let client = AmazonS3Builder::from_env()
        .with_endpoint(&endpoint)
        .with_bucket_name(&bucket)
        .with_region("us-east-1")
        .with_allow_http(endpoint.starts_with("http://"))
        .build()
        .unwrap();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(client.put(&key, vec![7; 137].into()))
        .unwrap();
    assert!(remote.verify_repository_blob_layout(blob, None).is_err());
    let proof = std::process::Command::new(env!("CARGO_BIN_EXE_ravel"))
        .args(["--json", "--at"])
        .arg(&root)
        .args([
            "remote",
            "s3",
            "--endpoint",
            &endpoint,
            "--bucket",
            &bucket,
            "--prefix",
            &prefix,
            "blob-layout",
            &blob.to_string(),
            "--local-proof",
        ])
        .output()
        .unwrap();
    assert!(
        proof.status.success(),
        "{}",
        String::from_utf8_lossy(&proof.stderr)
    );
    let proof: serde_json::Value = serde_json::from_slice(&proof.stdout).unwrap();
    assert_eq!(proof["blob_layout"]["layout"], layout.layout);
    assert_eq!(proof["blob_layout"]["verification"], "complete_local_blob");
    let witness = temp.path().join("range.witness");
    let range_cli = || {
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_ravel"));
        command.args([
            "--json",
            "remote",
            "s3",
            "--endpoint",
            &endpoint,
            "--bucket",
            &bucket,
            "--prefix",
            &prefix,
        ]);
        command
    };
    let witness_proof = range_cli()
        .args(["blob-range-witness", &blob.to_string(), "--into"])
        .arg(&witness)
        .arg("--at")
        .arg(&root)
        .output()
        .unwrap();
    assert!(
        witness_proof.status.success(),
        "{}",
        String::from_utf8_lossy(&witness_proof.stderr)
    );
    let witness_proof: serde_json::Value = serde_json::from_slice(&witness_proof.stdout).unwrap();
    let witness_proof = &witness_proof["blob_range_witness"];
    assert_eq!(witness_proof["layout"], layout.layout);
    assert_eq!(
        witness_proof["witness_bytes"],
        80 + length.div_ceil(64 << 10) as usize * 32
    );
    assert!(
        remote
            .export_repository_blob_range(blob, digest, length - 17, 17, &impossible, None)
            .is_err()
    );
    let offset = PART as u64 - 7;
    let undersized = remote
        .export_repository_blob_range(
            blob,
            digest,
            offset,
            17,
            &impossible,
            Some(2 * PART as u64 - 1),
        )
        .unwrap_err();
    assert!(undersized.to_string().contains("byte budget"));
    assert!(!impossible.exists());

    fs::rename(&root, temp.path().join("original-offline")).unwrap();
    let result = temp.path().join("range");
    let cmd = std::process::Command::new(env!("CARGO_BIN_EXE_ravel"))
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
            "blob-range",
            &blob.to_string(),
            "--expect-layout",
            &layout.layout,
            "--offset",
            &offset.to_string(),
            "--length",
            "17",
            "--download-budget",
            &(2 * PART).to_string(),
            "--into",
        ])
        .arg(&result)
        .output()
        .unwrap();
    assert!(
        cmd.status.success(),
        "{}",
        String::from_utf8_lossy(&cmd.stderr)
    );
    let proof: serde_json::Value = serde_json::from_slice(&cmd.stdout).unwrap();
    assert_eq!(proof["blob_range"]["fetched_body_bytes"], 2 * PART);
    let small = temp.path().join("narrow-range");
    let read = |budget, destination, witness_id| ravel::s3_remote::RepositoryWitnessRead {
        blob,
        expect_layout: digest,
        witness: &witness,
        expect_witness: witness_id,
        offset,
        length: 17,
        into: destination,
        download_budget: Some(budget),
    };
    let witness_id = witness_proof["witness"].as_str().unwrap();
    let pin = witness_id.parse().unwrap();
    let rejected = remote
        .export_repository_witness_range(read((128 << 10) - 1, &small, pin))
        .unwrap_err();
    assert!(rejected.to_string().contains("byte budget"));
    assert!(!small.exists());
    assert!(
        remote
            .export_repository_witness_range(read(128 << 10, &small, digest))
            .is_err()
    );
    assert!(!small.exists());
    let narrow = range_cli()
        .args([
            "blob-range",
            &blob.to_string(),
            "--expect-layout",
            &layout.layout,
            "--offset",
            &offset.to_string(),
            "--length",
            "17",
            "--download-budget",
            "131072",
            "--expect-witness",
            witness_id,
            "--witness",
        ])
        .arg(&witness)
        .arg("--into")
        .arg(&small)
        .output()
        .unwrap();
    assert!(
        narrow.status.success(),
        "{}",
        String::from_utf8_lossy(&narrow.stderr)
    );
    let narrow: serde_json::Value = serde_json::from_slice(&narrow.stdout).unwrap();
    let narrow = &narrow["blob_range"];
    assert_eq!(narrow["fetched_body_bytes"], 128 << 10);
    assert_eq!(narrow["fetched_parts"], 2);
    assert_eq!(fs::read(&small).unwrap(), fs::read(&result).unwrap());
    println!(
        "17 cross-part bytes: {} whole-part vs {} pinned range bytes; {}-byte witness",
        2 * PART,
        narrow["fetched_body_bytes"],
        witness_proof["witness_bytes"],
    );
    assert_eq!(proof["blob_range"]["fetched_parts"], 2);
    assert_eq!(
        fs::read(&result).unwrap(),
        [[0; 7].as_slice(), [1; 10].as_slice()].concat()
    );
    assert!(
        remote
            .export_repository_blob_range(blob, digest, 0, 1, &result, None)
            .is_err()
    );
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "streams a single 513 MiB build artifact against a real isolated S3 provider"]
fn single_wide_artifact_restores_without_a_second_full_temporary_copy() {
    use std::io::{Read, Seek, SeekFrom};
    let endpoint = std::env::var("RAVEL_S3_TEST_ENDPOINT").unwrap();
    let bucket = std::env::var("RAVEL_S3_TEST_BUCKET").unwrap();
    let prefix = format!("ravel-single-wide-direct/{}", uuid::Uuid::new_v4());
    let remote = S3Remote::initialize_wide(&S3Config {
        endpoint: &endpoint,
        region: "us-east-1",
        bucket: &bucket,
        prefix: &prefix,
    })
    .unwrap();
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("sender");
    fs::create_dir(&root).unwrap();
    let sender = Repository::initialize(&root).unwrap();
    let size = (513u64 << 20) + 137;
    let command = format!(
        "printf 'start' > single.bin; truncate -s {size} single.bin;          printf 'stop!' | dd of=single.bin bs=1 seek={} conv=notrunc status=none",
        size - 5,
    );
    fs::write(root.join("pipeline.toml"), format!(
        "schema=1\nname='wide-direct'\n[[tasks]]\nname='single'\nargv={}\noutputs=['single.bin']\n",
        serde_json::json!(["/bin/sh", "-ec", command]),
    )).unwrap();
    let def = "pipeline.toml".parse().unwrap();
    sender.stage_files(vec![def]).unwrap();
    let head = sender
        .commit_staged(
            &"main".parse().unwrap(),
            Identity {
                name: b"Fixture".to_vec(),
                email: b"fixture@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            b"large build".to_vec(),
        )
        .unwrap();
    let plan = sender
        .pipeline_plan(&Revision::Commit(head), &"pipeline.toml".parse().unwrap())
        .unwrap();
    let store = ravel::run_store::RunStore::open(&root.join(".ravel"), true)
        .unwrap()
        .with_artifact_byte_budget(Some(size));
    let run = store
        .run_trusted_host(&plan, |at| {
            sender.materialize(&Revision::Commit(head), at).map(|_| ())
        })
        .unwrap();
    assert_eq!(run.state, "succeeded");
    let census = store.artifact_census(true).unwrap();
    assert_eq!(census.known_loose.files, 1);
    assert_eq!(census.unique_payload_bytes, size);
    assert_eq!(census.unavailable_payloads + census.damaged_payloads, 0);
    assert!(
        store
            .artifact_census_with_budget(true, Some(size - 1))
            .is_err()
    );
    let mut outputs = store.run_artifacts(run.id).unwrap();
    let artifact = outputs.pop().unwrap().1;
    let id = artifact.id.parse().unwrap();
    let sent = remote
        .push_artifact_with_budget(&store, id, Some(size))
        .unwrap();
    assert_eq!(sent.logical_bytes, size);
    assert!(sent.uploaded_body_bytes < (24 << 20));
    drop(store);
    drop(sender);
    // These are scratch bytes generated by this fixture, never a live repository.
    // The receiver's peak disk usage must fit without a second 513 MiB staging pool.
    fs::remove_dir_all(&root).unwrap();
    let output = temp.path().join("receiver");
    assert!(
        remote
            .fetch_artifact(id, &output)
            .unwrap_err()
            .to_string()
            .contains("byte budget")
    );
    assert!(!output.exists());
    assert_eq!(
        remote
            .fetch_artifact_with_budget(id, &output, Some(size))
            .unwrap(),
        artifact
    );
    let mut body = fs::File::open(output.join("single.bin")).unwrap();
    assert_eq!(body.metadata().unwrap().len(), size);
    let mut probe = [0; 5];
    body.read_exact(&mut probe).unwrap();
    assert_eq!(&probe, b"start");
    body.seek(SeekFrom::Start(93 << 20)).unwrap();
    body.read_exact(&mut probe).unwrap();
    assert_eq!(probe, [0; 5]);
    body.seek(SeekFrom::End(-5)).unwrap();
    body.read_exact(&mut probe).unwrap();
    assert_eq!(&probe, b"stop!");
    println!(
        "single exact {size}-byte build artifact, {} uploaded part bytes; sender absent",
        sent.uploaded_body_bytes
    );
}
