use ravel::{
    format::Identity, local_remote::LocalRemote, object::blob_id, repository::Repository,
    selector::Revision,
};
use std::{fs, path::Path};

fn commit_file(repo: &Repository, path: &str, data: &[u8]) -> ravel::object::ObjectId {
    fs::write(repo.info().root.join(path), data).unwrap();
    repo.stage_files(vec![path.parse().unwrap()]).unwrap();
    repo.commit_staged(
        &"main".parse().unwrap(),
        Identity {
            name: b"Local Transfer".to_vec(),
            email: b"fixture@example.test".to_vec(),
            seconds: 8910,
            offset_minutes: 0,
        },
        format!("fixture {path}").into_bytes(),
    )
    .unwrap()
}

fn new_repo(path: &Path) -> Repository {
    fs::create_dir(path).unwrap();
    Repository::initialize(path).unwrap()
}

fn damage_blob(root: &Path, bytes: &[u8]) -> (std::path::PathBuf, Vec<u8>) {
    let hex = blob_id(bytes).to_string();
    let path = root
        .join(".ravel/pool/objects")
        .join(&hex[..2])
        .join(&hex[2..]);
    let original = fs::read(&path).unwrap();
    let mut damaged = original.clone();
    *damaged.last_mut().unwrap() ^= 1;
    fs::write(&path, damaged).unwrap();
    (path, original)
}

#[test]
fn direct_local_transfer_matches_full_and_thin_bundle_receipts() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = new_repo(&tmp.path().join("source"));
    let root = tmp.path().join("remote");
    let remote = LocalRemote::initialize(&root).unwrap();
    let branch = "handoff".parse().unwrap();
    let content = vec![23; 2 * 1024 * 1024];
    let base = commit_file(&repo, "shared", &content);
    let full = tmp.path().join("reference.bundle");
    let full_receipt = repo.write_bundle(&Revision::Commit(base), &full).unwrap();
    let direct = remote
        .push(&repo, &Revision::Commit(base), &branch, None)
        .unwrap();
    assert_eq!(
        serde_json::to_value(direct).unwrap(),
        serde_json::to_value(full_receipt).unwrap()
    );

    let cloned = tmp.path().join("clone");
    let receipt = remote.clone_to(&branch, &cloned).unwrap();
    let client = Repository::open(&cloned).unwrap();
    let main = "main".parse().unwrap();
    assert_eq!(client.read_branch(&main).unwrap(), Some(base));
    assert_eq!(receipt.commit, base.to_string());
    assert_eq!(fs::read(cloned.join("shared")).unwrap(), content);

    let added = b"independent new record";
    let tip = commit_file(&repo, "new", added);
    let thin = tmp.path().join("increment.bundle");
    let thin_receipt = repo
        .write_bundle_from(&Revision::Commit(tip), Some(&Revision::Commit(base)), &thin)
        .unwrap();
    let direct = remote
        .push(&repo, &Revision::Commit(tip), &branch, Some(base))
        .unwrap();
    assert_eq!(
        serde_json::to_value(direct).unwrap(),
        serde_json::to_value(&thin_receipt).unwrap()
    );
    let track = "tracking".parse().unwrap();
    let fetched = remote.fetch(&branch, &client, &track, Some(base)).unwrap();
    assert_eq!(fetched.base, Some(base.to_string()));
    assert_eq!(fetched.payload_bytes, thin_receipt.payload_bytes);
    assert_eq!(fetched.objects, thin_receipt.objects);
    assert!(
        fetched.payload_bytes < 4096,
        "shared 2 MiB must not be recopied"
    );
    assert_eq!(client.read_branch(&track).unwrap(), Some(tip));
    assert_eq!(client.read_branch(&main).unwrap(), Some(base));
    assert!(!cloned.join("new").exists());
    client.verify(true).unwrap();
}

#[test]
fn direct_local_transfer_refuses_damaged_source_or_receiver_base_without_moving_refs() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("source");
    let remote_root = tmp.path().join("remote");
    let repo = new_repo(&source);
    let remote = LocalRemote::initialize(&remote_root).unwrap();
    let branch = "handoff".parse().unwrap();
    let old = vec![5; 70 * 1024];
    let new = vec![7; 72 * 1024];
    let base = commit_file(&repo, "old", &old);
    remote
        .push(&repo, &Revision::Commit(base), &branch, None)
        .unwrap();
    let tip = commit_file(&repo, "new", &new);
    let (path, original) = damage_blob(&source, &new);
    assert!(
        remote
            .push(&repo, &Revision::Commit(tip), &branch, Some(base))
            .is_err()
    );
    assert_eq!(remote.branches().unwrap(), vec![(branch.clone(), base)]);
    fs::write(path, original).unwrap();
    let (path, original) = damage_blob(&remote_root.join("data"), &old);
    assert!(
        remote
            .push(&repo, &Revision::Commit(tip), &branch, Some(base))
            .is_err()
    );
    assert_eq!(remote.branches().unwrap(), vec![(branch.clone(), base)]);
    fs::write(path, original).unwrap();
    remote
        .push(&repo, &Revision::Commit(tip), &branch, Some(base))
        .unwrap();
    assert_eq!(remote.branches().unwrap(), vec![(branch, tip)]);
    assert_eq!(
        repo.read_branch(&"main".parse().unwrap()).unwrap(),
        Some(tip)
    );
    Repository::open(&remote_root.join("data"))
        .unwrap()
        .verify(true)
        .unwrap();
}
