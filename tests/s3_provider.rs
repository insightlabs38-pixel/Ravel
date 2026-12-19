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
}
