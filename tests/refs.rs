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
