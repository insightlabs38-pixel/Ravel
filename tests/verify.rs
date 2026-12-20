use ravel::{format::Identity, repository::Repository};
use std::{
    fs,
    io::{Seek, SeekFrom, Write},
    process::Command,
};

#[test]
fn quick_and_deep_verification_distinguish_blob_content_and_keep_ref_state() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repo = Repository::initialize(root).unwrap();
    fs::write(root.join("content"), b"bytes to verify").unwrap();
    let staged = repo.stage_files(vec!["content".parse().unwrap()]).unwrap();
    let blob = staged[0].id;
    let branch = "main".parse().unwrap();
    let commit = repo
        .commit_staged(
            &branch,
            Identity {
                name: b"A".to_vec(),
                email: b"a@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            b"content".to_vec(),
        )
        .unwrap();
    repo.create_tag(&"stable".parse().unwrap(), commit, None)
        .unwrap();
    let call = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--json")
            .arg("--at")
            .arg(root)
            .args(args)
            .output()
            .unwrap()
    };
    let initial = call(&["verify", "--deep"]);
    assert!(initial.status.success());
    let value: serde_json::Value = serde_json::from_slice(&initial.stdout).unwrap();
    assert_eq!(value["verification"]["objects"]["commits"], 1);
    assert_eq!(value["verification"]["objects"]["blobs"], 1);
    assert_eq!(value["verification"]["tags"], 1);

    let hex = blob.to_string();
    let object = root
        .join(".ravel/pool/objects")
        .join(&hex[..2])
        .join(&hex[2..]);
    let mut raw = fs::OpenOptions::new().write(true).open(&object).unwrap();
    raw.seek(SeekFrom::End(-1)).unwrap();
    raw.write_all(b"X").unwrap();
    raw.sync_all().unwrap();
    drop(raw);
    assert!(call(&["doctor"]).status.success());
    let result = call(&["verify", "--deep"]);
    assert!(!result.status.success());
    let failure: serde_json::Value = serde_json::from_slice(&result.stderr).unwrap();
    assert_eq!(failure["code"], "VERIFY");
    assert!(failure["message"].as_str().unwrap().contains(&hex));
    assert_eq!(repo.read_branch(&branch).unwrap(), Some(commit));
    assert_eq!(fs::read(root.join("content")).unwrap(), b"bytes to verify");
}

#[cfg(unix)]
#[test]
fn verification_reports_a_pending_conflict_without_consuming_it() {
    use ravel::{
        format::{Commit, MetadataObject, Mode, TreeEntry},
        merge::StartedMerge,
    };
    let dir = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(dir.path()).unwrap();
    let person = Identity {
        name: b"A".to_vec(),
        email: b"a@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let make = |data: &[u8], parent| {
        let child = repo.pool().put_blob(data, data.len() as u64).unwrap();
        let root = repo
            .pool()
            .put_metadata(&MetadataObject::Tree(vec![TreeEntry {
                name: b"f".to_vec(),
                mode: Mode::File,
                child,
            }]))
            .unwrap();
        repo.pool()
            .put_metadata(&MetadataObject::Commit(Commit {
                git_witness: None,
                root,
                parents: parent,
                author: person.clone(),
                committer: person.clone(),
                message: data.to_vec(),
            }))
            .unwrap()
    };
    let base = make(b"a", vec![]);
    let ours = make(b"b", vec![base]);
    let theirs = make(b"c", vec![base]);
    repo.compare_and_set_branch(&"main".parse().unwrap(), None, ours)
        .unwrap();
    let StartedMerge::Conflicted(draft) = repo
        .start_merge(&ravel::selector::Revision::Commit(theirs), None)
        .unwrap()
    else {
        panic!("expected a merge conflict");
    };
    let report = repo.verify(true).unwrap();
    assert_eq!(report.pending_merge, Some(draft.operation));
    assert_eq!(report.objects.commits, 3);
    assert!(
        repo.pending_merge().unwrap().unwrap().conflicts[0]
            .choice
            .is_none()
    );
}

#[test]
fn targeted_tree_verification_separates_the_pinned_tree_from_broken_history() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    let repo = Repository::initialize(root).unwrap();
    let branch = "main".parse().unwrap();
    let identity = || Identity {
        name: b"Fixture".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    fs::write(root.join("payload"), b"obsolete retained version").unwrap();
    let old_entry = repo
        .stage_files(vec!["payload".parse().unwrap()])
        .unwrap()
        .remove(0);
    let old = repo
        .commit_staged(&branch, identity(), b"history".to_vec())
        .unwrap();
    fs::write(root.join("payload"), b"current exact tree").unwrap();
    repo.stage_files(vec!["payload".parse().unwrap()]).unwrap();
    let tip = repo
        .commit_staged(&branch, identity(), b"current".to_vec())
        .unwrap();
    fs::write(root.join("private-edit"), b"outside the verification scope").unwrap();
    let staged = repo
        .stage_files(vec!["private-edit".parse().unwrap()])
        .unwrap();
    let hex = old_entry.id.to_string();
    let historical = root
        .join(".ravel/pool/objects")
        .join(&hex[..2])
        .join(&hex[2..]);
    fs::remove_file(historical).unwrap(); // Remove only the owned, retained historical fixture.
    let cli = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .args(["--json", "--at"])
            .arg(root)
            .args(args)
            .output()
            .unwrap()
    };
    assert!(!cli(&["verify", "--deep"]).status.success());
    assert!(
        !cli(&["verify", "--revision", "@", "--deep"])
            .status
            .success()
    );
    let outdated = cli(&[
        "verify",
        "--revision",
        "@",
        "--expect-commit",
        &old.to_string(),
        "--tree-only",
        "--deep",
    ]);
    assert!(!outdated.status.success());
    assert!(String::from_utf8_lossy(&outdated.stderr).contains("expected Commit"));
    let output = cli(&[
        "verify",
        "--revision",
        "@",
        "--expect-commit",
        &tip.to_string(),
        "--tree-only",
        "--deep",
    ]);
    assert!(output.status.success(), "{output:?}");
    let got: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(got["revision_verification"]["commit"], tip.to_string());
    assert_eq!(got["revision_verification"]["scope"], "tree");
    assert_eq!(got["revision_verification"]["objects"]["blobs"], 1);
    assert_eq!(got["revision_verification"]["objects"]["commits"], 0);
    assert_eq!(repo.read_branch(&branch).unwrap(), Some(tip));
    assert_eq!(repo.staged_entries().unwrap(), staged);
    assert_eq!(
        fs::read(root.join("payload")).unwrap(),
        b"current exact tree"
    );
}
