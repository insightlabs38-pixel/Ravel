#![cfg(any(target_os = "linux", target_os = "macos", windows))]

use ravel::{
    format::Identity, local_remote::LocalRemote, object::ObjectId, refs::BranchName,
    repository::Repository, selector::Revision,
};
use std::{fs, path::Path};

fn linked_source(root: &Path, large: bool) -> Option<(Repository, ObjectId)> {
    fs::create_dir_all(root.join("linked")).unwrap();
    fs::write(root.join("linked/config"), b"exact remote target").unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("linked/config", root.join("configuration")).unwrap();
        std::os::unix::fs::symlink("linked", root.join("directory")).unwrap();
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::{symlink_dir, symlink_file};
        if let Err(error) = symlink_file("linked\\config", root.join("configuration"))
            .and_then(|()| symlink_dir("linked", root.join("directory")))
        {
            if error.raw_os_error() == Some(1314)
                && std::env::var_os("RAVEL_REQUIRE_WINDOWS_LINKS").is_none()
            {
                return None;
            }
            panic!("native remote fixture needs file and directory link permission: {error}");
        }
    }
    let repo = Repository::initialize(root).unwrap();
    if large {
        // A real segmented object under a link-bearing snapshot.
        let mut bytes = vec![7u8; (64 << 20) + 37];
        let last = bytes.len() - 1;
        bytes[last] = 23;
        fs::write(root.join("payload"), bytes).unwrap();
        repo.stage_files(vec!["payload".parse().unwrap()]).unwrap();
    }
    repo.stage_files_and_links(
        ["configuration", "directory", "linked/config"]
            .map(|path| path.parse().unwrap())
            .to_vec(),
    )
    .unwrap();
    let head = repo
        .commit_staged(
            &"main".parse().unwrap(),
            fixture_identity(),
            b"fixed remote pin".to_vec(),
        )
        .unwrap();
    Some((repo, head))
}

fn fixture_identity() -> Identity {
    Identity {
        name: b"Remote fixture".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    }
}

fn assert_checkout(into: &Path, expected: ObjectId) {
    let repo = Repository::open(into).unwrap();
    let main = "main".parse().unwrap();
    assert_eq!(repo.read_branch(&main).unwrap(), Some(expected));
    assert!(repo.status(&main, true).unwrap().is_empty());
    for (name, target) in [("configuration", "linked/config"), ("directory", "linked")] {
        let leaf = into.join(name);
        assert!(leaf.symlink_metadata().unwrap().is_symlink());
        assert_eq!(
            fs::read_link(leaf)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/"),
            target
        );
    }
    assert_eq!(
        fs::read(into.join("configuration")).unwrap(),
        b"exact remote target"
    );
    assert_eq!(
        fs::read(into.join("directory/config")).unwrap(),
        b"exact remote target"
    );
    repo.verify(true).unwrap();
}

#[test]
fn ordinary_and_packed_filesystem_clones_restore_only_checked_links() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let source_dir = root.join("owner");
    let Some((source, tip)) = linked_source(&source_dir, false) else {
        return;
    };
    let remote_path = root.join("bank");
    let remote = LocalRemote::initialize(&remote_path).unwrap();
    let main: BranchName = "main".parse().unwrap();
    remote
        .push(&source, &Revision::Current, &main, None)
        .unwrap();
    fs::write(source_dir.join("linked/config"), b"uncommitted owner state").unwrap();
    let rejected = root.join("wrong-ref");
    assert!(
        remote
            .clone_to_at(&main, Some(ravel::object::blob_id(b"wrong")), &rejected)
            .is_err()
    );
    assert!(!rejected.exists());
    for (name, packed) in [("ordinary", false), ("packed", true)] {
        let into = root.join(name);
        if packed {
            remote.clone_to_packed_at(&main, Some(tip), &into).unwrap();
        } else {
            remote.clone_to_at(&main, Some(tip), &into).unwrap();
        }
        assert_checkout(&into, tip);
        assert!(remote.clone_to_at(&main, Some(tip), &into).is_err());
    }

    // A later historical state may remove a target without removing the
    // link. It is valid exchange data, but not a checked working checkout.
    source
        .stage_removals(&main, vec!["linked/config".parse().unwrap()])
        .unwrap();
    let dangling = source
        .commit_staged(
            &main,
            fixture_identity(),
            b"Remove configuration contents".to_vec(),
        )
        .unwrap();
    remote
        .push(&source, &Revision::Current, &main, Some(tip))
        .unwrap();
    let absent = root.join("missing-target");
    assert!(remote.clone_to_at(&main, Some(dangling), &absent).is_err());
    assert!(!absent.exists());
    for profile in ["automatic", "loose", "packed"] {
        let into = root.join(format!("history-{profile}"));
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_ravel"));
        command.args(["remote", "clone"]).arg(&remote_path).args([
            "--branch",
            "main",
            "--expect-head",
            &dangling.to_string(),
            "--no-checkout",
        ]);
        if profile != "automatic" {
            command.arg(format!("--{profile}"));
        }
        let result = command.arg("--into").arg(&into).output().unwrap();
        assert!(result.status.success(), "{profile}: {result:?}");
        assert_eq!(fs::read_dir(&into).unwrap().count(), 1);
        let verified = Repository::open(&into).unwrap();
        assert_eq!(verified.read_branch(&main).unwrap(), Some(dangling));
        verified.verify(true).unwrap();
    }
    assert_eq!(remote.branches().unwrap(), vec![(main, dangling)]);
    assert_eq!(
        fs::read(source_dir.join("linked/config")).unwrap(),
        b"uncommitted owner state"
    );
}

#[cfg(feature = "s3")]
#[test]
#[ignore = "requires an isolated S3-compatible fixture bucket"]
fn real_s3_checked_link_checkout_reuses_exact_resumed_parts() {
    use ravel::s3_remote::{S3Config, S3Remote};
    let endpoint = std::env::var("RAVEL_S3_TEST_ENDPOINT").unwrap();
    let bucket = std::env::var("RAVEL_S3_TEST_BUCKET").unwrap();
    let prefix = format!("ravel-checked-links/{}", uuid::Uuid::new_v4());
    let config = S3Config {
        endpoint: &endpoint,
        bucket: &bucket,
        region: "us-east-1",
        prefix: &prefix,
    };
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let owner = root.join("owner");
    let Some((source, tip)) = linked_source(&owner, true) else {
        return;
    };
    let remote = S3Remote::initialize(&config).unwrap();
    let branch: BranchName = "main".parse().unwrap();
    remote
        .push(&source, &Revision::Current, &branch, None)
        .unwrap();
    drop(source);
    fs::rename(owner, root.join("owner-offline")).unwrap();
    let direct = root.join("direct");
    remote.clone_to_at(&branch, Some(tip), &direct).unwrap();
    assert_checkout(&direct, tip);
    let payload = fs::read(direct.join("payload")).unwrap();
    assert_eq!(payload.len(), (64 << 20) + 37);
    assert_eq!(payload.last(), Some(&23));

    let stage = root.join("parts");
    let first = root.join("first");
    let second = root.join("second");
    let (_, before) = remote
        .clone_to_resuming_at(&branch, Some(tip), &first, &stage)
        .unwrap();
    let (_, after) = remote
        .clone_to_resuming_at(&branch, Some(tip), &second, &stage)
        .unwrap();
    assert!(before.fetched_parts > 0);
    assert_eq!(after.fetched_parts, 0);
    assert!(after.reused_parts > 0);
    assert_checkout(&second, tip);
    assert_eq!(fs::read(second.join("payload")).unwrap(), payload);
    let history = root.join("history");
    let (_, stats) = remote
        .clone_to_with_stage(&branch, Some(tip), &history, Some(&stage), false)
        .unwrap();
    let stats = stats.unwrap();
    assert_eq!(stats.fetched_parts, 0);
    assert!(stats.reused_parts > 0);
    assert_eq!(fs::read_dir(&history).unwrap().count(), 1);
    let verified = Repository::open(&history).unwrap();
    assert_eq!(verified.read_branch(&branch).unwrap(), Some(tip));
    verified.verify(true).unwrap();
}
