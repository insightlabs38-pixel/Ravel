#![cfg(unix)]
use ravel::{
    format::Identity, local_remote::LocalRemote, repository::Repository, selector::Revision,
};
use std::{fs, process::Command};

#[test]
fn filesystem_remote_push_clone_fetch_and_safe_pull() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let source = root.join("source");
    fs::create_dir(&source).unwrap();
    let repo = Repository::initialize(&source).unwrap();
    let who = Identity {
        name: b"A".to_vec(),
        email: b"a@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let main = "main".parse().unwrap();
    let put = |bytes: &[u8]| {
        fs::write(source.join("file"), bytes).unwrap();
        repo.stage_files(vec!["file".parse().unwrap()]).unwrap();
        repo.commit_staged(&main, who.clone(), bytes.to_vec())
            .unwrap()
    };
    let first = put(b"first");
    let path = root.join("remote");
    let remote = LocalRemote::initialize(&path).unwrap();
    remote.push(&repo, &Revision::Current, &main, None).unwrap();
    assert_eq!(
        remote
            .push(&repo, &Revision::Current, &main, Some(first))
            .unwrap()
            .objects,
        0
    );
    let client = root.join("clone");
    let output = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .args(["remote", "clone"])
        .arg(&path)
        .arg("--into")
        .arg(&client)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(fs::read(client.join("file")).unwrap(), b"first");
    let fetched = Repository::open(&client).unwrap();
    let second = put(b"second");
    assert!(remote.push(&repo, &Revision::Current, &main, None).is_err());
    remote
        .push(&repo, &Revision::Current, &main, Some(first))
        .unwrap();
    let track = "track".parse().unwrap();
    let receipt = remote.fetch(&main, &fetched, &track, Some(first)).unwrap();
    assert_eq!(receipt.base, Some(first.to_string()));
    assert_eq!(fetched.read_branch(&track).unwrap(), Some(second));
    assert_eq!(fetched.read_branch(&main).unwrap(), Some(first));
    fs::write(client.join("file"), b"keep local edit").unwrap();
    assert!(remote.pull_fast_forward(&main, &fetched).is_err());
    assert_eq!(fs::read(client.join("file")).unwrap(), b"keep local edit");
    fs::write(client.join("file"), b"first").unwrap();
    assert_eq!(remote.pull_fast_forward(&main, &fetched).unwrap(), second);
    assert_eq!(fs::read(client.join("file")).unwrap(), b"second");
}
