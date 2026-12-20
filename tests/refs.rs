use ravel::{
    format::{Commit, Identity, MetadataObject, Mode, TreeEntry},
    object::{ObjectId, blob_id},
    refs::{BranchName, RefUpdate},
    repository::Repository,
};

fn commit(repo: &Repository, body: ObjectId, parent: Option<ObjectId>, message: &[u8]) -> ObjectId {
    let tree = repo
        .pool()
        .put_metadata(&MetadataObject::Tree(vec![TreeEntry {
            name: b"file".to_vec(),
            mode: Mode::File,
            child: body,
        }]))
        .unwrap();
    let person = Identity {
        name: b"Author".to_vec(),
        email: b"author@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    repo.pool()
        .put_metadata(&MetadataObject::Commit(Commit {
            git_witness: None,
            root: tree,
            parents: parent.into_iter().collect(),
            author: person.clone(),
            committer: person,
            message: message.to_vec(),
        }))
        .unwrap()
}

#[test]
fn branch_updates_refuse_unverified_objects_and_stale_preconditions() {
    let path = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(path.path()).unwrap();
    let main: BranchName = "main".parse().unwrap();
    let invalid = commit(&repo, blob_id(b"not stored"), None, b"invalid");
    assert!(repo.compare_and_set_branch(&main, None, invalid).is_err());
    assert_eq!(repo.read_branch(&main).unwrap(), None);
    let blob = repo.pool().put_blob(&b"valid"[..], 5).unwrap();
    assert!(repo.compare_and_set_branch(&main, None, blob).is_err());
    let first = commit(&repo, blob, None, b"first");
    let second = commit(&repo, blob, Some(first), b"second");
    assert_eq!(
        repo.compare_and_set_branch(&main, None, first).unwrap(),
        RefUpdate::Applied
    );
    assert_eq!(
        repo.compare_and_set_branch(&main, Some(first), first)
            .unwrap(),
        RefUpdate::Unchanged
    );
    assert_eq!(
        repo.compare_and_set_branch(&main, None, second).unwrap(),
        RefUpdate::Stale {
            current: Some(first)
        }
    );
    assert_eq!(
        repo.compare_and_set_branch(&main, Some(first), second)
            .unwrap(),
        RefUpdate::Applied
    );
    assert_eq!(
        Repository::open(path.path())
            .unwrap()
            .read_branch(&main)
            .unwrap(),
        Some(second)
    );
}

#[test]
fn two_concurrent_writers_cannot_both_advance_the_same_tip() {
    let path = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(path.path()).unwrap();
    let main: BranchName = "main".parse().unwrap();
    let blob = repo.pool().put_blob(&b"x"[..], 1).unwrap();
    let base = commit(&repo, blob, None, b"base");
    let left = commit(&repo, blob, Some(base), b"left");
    let right = commit(&repo, blob, Some(base), b"right");
    repo.compare_and_set_branch(&main, None, base).unwrap();
    let barrier = std::sync::Barrier::new(2);
    let outcomes = std::thread::scope(|s| {
        let a = s.spawn(|| {
            barrier.wait();
            repo.compare_and_set_branch(&main, Some(base), left)
                .unwrap()
        });
        let b = s.spawn(|| {
            barrier.wait();
            repo.compare_and_set_branch(&main, Some(base), right)
                .unwrap()
        });
        [a.join().unwrap(), b.join().unwrap()]
    });
    let winner = repo.read_branch(&main).unwrap().unwrap();
    assert_eq!(
        outcomes
            .iter()
            .filter(|v| **v == RefUpdate::Applied)
            .count(),
        1
    );
    assert!(outcomes.contains(&RefUpdate::Stale {
        current: Some(winner)
    }));
    assert!(winner == left || winner == right);
}

#[test]
fn excessive_tree_depth_never_publishes_a_branch_tip() {
    let path = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(path.path()).unwrap();
    let mut tree = repo
        .pool()
        .put_metadata(&MetadataObject::Tree(vec![]))
        .unwrap();
    for _ in 0..256 {
        tree = repo
            .pool()
            .put_metadata(&MetadataObject::Tree(vec![TreeEntry {
                name: b"sub".to_vec(),
                mode: Mode::Directory,
                child: tree,
            }]))
            .unwrap();
    }
    let author = Identity {
        name: b"Author".to_vec(),
        email: b"a@example.test".to_vec(),
        seconds: 0,
        offset_minutes: 0,
    };
    let id = repo
        .pool()
        .put_metadata(&MetadataObject::Commit(Commit {
            git_witness: None,
            root: tree,
            parents: vec![],
            author: author.clone(),
            committer: author,
            message: vec![],
        }))
        .unwrap();
    let main: BranchName = "main".parse().unwrap();
    let error = repo.compare_and_set_branch(&main, None, id).unwrap_err();
    assert_eq!(error.to_string(), "tree closure exceeds depth 256");
    assert_eq!(repo.read_branch(&main).unwrap(), None);
}

#[test]
fn active_branch_rename_preserves_index_dirty_bytes_and_atomic_provenance() {
    use std::{fs, process::Command};
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let repo = Repository::initialize(root).unwrap();
    let main: BranchName = "main".parse().unwrap();
    let new: BranchName = "trunk".parse().unwrap();
    let occupied: BranchName = "occupied".parse().unwrap();
    let who = Identity {
        name: b"A".to_vec(),
        email: b"a@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    fs::write(root.join("f"), b"base").unwrap();
    repo.stage_files(vec!["f".parse().unwrap()]).unwrap();
    let base = repo
        .commit_staged(&main, who.clone(), b"initial".to_vec())
        .unwrap();
    repo.compare_and_set_branch(&occupied, None, base).unwrap();
    fs::write(root.join("f"), b"staged bytes").unwrap();
    repo.stage_files(vec!["f".parse().unwrap()]).unwrap();
    fs::write(root.join("f"), b"dirty working bytes").unwrap();
    assert!(repo.rename_branch(&main, &new, blob_id(b"wrong")).is_err());
    assert!(repo.rename_branch(&main, &occupied, base).is_err());
    assert_eq!(repo.read_branch(&main).unwrap(), Some(base));

    let finished = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--json")
        .arg("--at")
        .arg(root)
        .args([
            "branch-rename",
            "main",
            "trunk",
            "--expect",
            &base.to_string(),
        ])
        .output()
        .unwrap();
    assert!(finished.status.success(), "{finished:?}");
    let receipt: serde_json::Value = serde_json::from_slice(&finished.stdout).unwrap();
    assert_eq!(receipt["tip"], base.to_string());
    assert_eq!(receipt["active_renamed"], true);
    assert_eq!(receipt["default_renamed"], true);
    let reopened = Repository::open(root).unwrap();
    assert_eq!(reopened.current_branch().unwrap(), new);
    assert_eq!(reopened.info().default_branch, "trunk");
    assert_eq!(reopened.read_branch(&main).unwrap(), None);
    assert_eq!(reopened.read_branch(&occupied).unwrap(), Some(base));
    assert_eq!(reopened.read_branch(&new).unwrap(), Some(base));
    assert_eq!(fs::read(root.join("f")).unwrap(), b"dirty working bytes");
    assert_eq!(reopened.verify(true).unwrap().staged, 1);
    let event = reopened
        .operation(receipt["operation"].as_str().unwrap().parse().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(event.from_branch.as_deref(), Some("main"));
    assert_eq!(event.subject, "trunk");
    assert_eq!(event.before, Some(base));
    assert_eq!(event.after, base);
    let advanced = reopened
        .commit_staged(&new, who, b"after rename".to_vec())
        .unwrap();
    assert_eq!(reopened.read_branch(&new).unwrap(), Some(advanced));
    let mut bytes = Vec::new();
    reopened
        .pool()
        .copy_blob(blob_id(b"staged bytes"), &mut bytes)
        .unwrap();
    assert_eq!(bytes, b"staged bytes");
    assert_eq!(fs::read(root.join("f")).unwrap(), b"dirty working bytes");
}

#[test]
fn concurrent_branch_rename_has_one_exact_winner() {
    let temp = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(temp.path()).unwrap();
    let source: BranchName = "topic".parse().unwrap();
    let base = commit(
        &repo,
        repo.pool().put_blob(b"x".as_slice(), 1).unwrap(),
        None,
        b"base",
    );
    repo.compare_and_set_branch(&source, None, base).unwrap();
    let left: BranchName = "left".parse().unwrap();
    let right: BranchName = "right".parse().unwrap();
    let results = std::thread::scope(|scope| {
        let left = scope.spawn(|| repo.rename_branch(&source, &left, base));
        let right = scope.spawn(|| repo.rename_branch(&source, &right, base));
        [left.join().unwrap(), right.join().unwrap()]
    });
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    assert_eq!(repo.read_branch(&source).unwrap(), None);
    let tips: Vec<_> = [left, right]
        .iter()
        .filter_map(|name| repo.read_branch(name).unwrap())
        .collect();
    assert_eq!(tips, vec![base]);
    assert_eq!(repo.current_branch().unwrap().as_str(), "main");
}
