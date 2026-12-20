#![cfg(any(unix, windows))]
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
        let mut staged = vec!["file".parse().unwrap()];
        if bytes == b"first" {
            fs::write(source.join("removed"), b"original tracked file").unwrap();
            staged.push("removed".parse().unwrap());
        } else {
            fs::remove_file(source.join("removed")).unwrap();
            repo.stage_removals(&main, vec!["removed".parse().unwrap()])
                .unwrap();
            fs::write(source.join("added"), b"new tracked file").unwrap();
            staged.push("added".parse().unwrap());
        }
        repo.stage_files(staged).unwrap();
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
    let pull = |expect: String| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .args(["--json", "--at"])
            .arg(&client)
            .args(["remote", "pull"])
            .arg(&path)
            .args(["--expect-head", &expect])
            .output()
            .unwrap()
    };
    let stale_pull = pull(first.to_string());
    assert_eq!(stale_pull.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&stale_pull.stderr).contains(&second.to_string()));
    assert_eq!(fetched.read_branch(&main).unwrap(), Some(first));
    assert!(fetched.inspect_revision(&Revision::Commit(second)).is_err());
    let track = "track".parse().unwrap();
    let stale = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(&client)
        .args(["remote", "fetch"])
        .arg(&path)
        .args([
            "--into",
            "track",
            "--base",
            &first.to_string(),
            "--expect-head",
            &first.to_string(),
        ])
        .output()
        .unwrap();
    assert!(!stale.status.success());
    assert!(String::from_utf8_lossy(&stale.stderr).contains("expected"));
    assert_eq!(fetched.read_branch(&track).unwrap(), None);
    assert_eq!(fs::read(client.join("file")).unwrap(), b"first");
    let receipt = remote
        .fetch_at(&main, &fetched, &track, Some(first), Some(second))
        .unwrap();

    assert_eq!(receipt.base, Some(first.to_string()));
    assert_eq!(fetched.read_branch(&track).unwrap(), Some(second));
    assert_eq!(fetched.read_branch(&main).unwrap(), Some(first));
    fs::write(client.join("file"), b"keep local edit").unwrap();
    assert!(remote.pull_fast_forward(&main, &fetched).is_err());
    assert_eq!(fs::read(client.join("file")).unwrap(), b"keep local edit");
    assert_eq!(
        fs::read(client.join("removed")).unwrap(),
        b"original tracked file"
    );
    assert!(!client.join("added").exists());
    assert!(fetched.pending_switch().unwrap().is_none());
    fs::write(client.join("file"), b"first").unwrap();
    fs::write(client.join("added"), b"untracked obstruction").unwrap();
    assert!(!pull(second.to_string()).status.success());
    assert_eq!(
        fs::read(client.join("added")).unwrap(),
        b"untracked obstruction"
    );
    assert_eq!(fetched.read_branch(&main).unwrap(), Some(first));
    fs::remove_file(client.join("added")).unwrap();
    fs::write(client.join("unrelated"), b"keep untracked").unwrap();
    let applied = pull(second.to_string());
    assert!(
        applied.status.success(),
        "{}",
        String::from_utf8_lossy(&applied.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&applied.stdout).unwrap()["commit"],
        second.to_string()
    );
    assert_eq!(fs::read(client.join("file")).unwrap(), b"second");
    assert_eq!(fs::read(client.join("added")).unwrap(), b"new tracked file");
    assert_eq!(
        fs::read(client.join("unrelated")).unwrap(),
        b"keep untracked"
    );
    assert!(!client.join("removed").exists());
    assert_eq!(fetched.read_branch(&main).unwrap(), Some(second));
    assert_eq!(
        fetched.inspect_revision(&Revision::Current).unwrap().id,
        second
    );
    assert!(fetched.pending_switch().unwrap().is_none());
    assert!(pull(second.to_string()).status.success());
}
