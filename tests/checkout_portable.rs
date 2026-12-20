#![cfg(any(unix, windows))]

use ravel::{format::Identity, repository::Repository};
use std::{fs, path::Path, process::Command};

fn run(root: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(root)
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn checkout_writes_an_exact_ordinary_tree_and_refuses_dirty_files() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let repo = Repository::initialize(root).unwrap();
    let main = "main".parse().unwrap();
    let first = "earlier".parse().unwrap();
    let who = Identity {
        name: b"Fixture".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 2025,
        offset_minutes: 0,
    };

    fs::write(root.join("tracked"), b"first").unwrap();
    repo.stage_files(vec!["tracked".parse().unwrap()]).unwrap();
    let before = repo
        .commit_staged(&main, who.clone(), b"initial".to_vec())
        .unwrap();
    repo.compare_and_set_branch(&first, None, before).unwrap();

    fs::write(root.join("tracked"), b"second").unwrap();
    fs::create_dir(root.join("nested")).unwrap();
    fs::write(root.join("nested/new"), b"exact new content").unwrap();
    repo.stage_files(vec![
        "tracked".parse().unwrap(),
        "nested/new".parse().unwrap(),
    ])
    .unwrap();
    let after = repo
        .commit_staged(&main, who, b"new files".to_vec())
        .unwrap();

    fs::write(root.join("tracked"), b"keep dirty version").unwrap();
    let refused = run(root, &["switch", "earlier"]);
    assert!(!refused.status.success());
    assert_eq!(
        fs::read(root.join("tracked")).unwrap(),
        b"keep dirty version"
    );
    assert_eq!(repo.current_branch().unwrap(), main);
    assert!(repo.pending_switch().unwrap().is_none());
    fs::write(root.join("tracked"), b"second").unwrap();

    let output = run(root, &["switch", "earlier"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(fs::read(root.join("tracked")).unwrap(), b"first");
    assert!(!root.join("nested/new").exists());
    assert_eq!(repo.read_branch(&first).unwrap(), Some(before));
    assert_eq!(repo.read_branch(&main).unwrap(), Some(after));

    let output = run(root, &["switch", "main"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(fs::read(root.join("tracked")).unwrap(), b"second");
    assert_eq!(
        fs::read(root.join("nested/new")).unwrap(),
        b"exact new content"
    );
    assert_eq!(repo.current_branch().unwrap(), main);
    assert!(repo.pending_switch().unwrap().is_none());
    repo.verify(true).unwrap();
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
#[test]
fn structural_switch_or_verified_fresh_materialization_preserves_exact_tips() {
    use ravel::{
        format::{Commit, MetadataObject, Mode, TreeEntry},
        object::ObjectId,
        refs::RefUpdate,
    };

    fn payload(i: usize) -> Vec<u8> {
        format!("independent child record {i:02}\n").into_bytes()
    }

    fn child_name(i: usize) -> String {
        format!("entry-{i:02}")
    }

    fn blob(repo: &Repository, bytes: &[u8]) -> ObjectId {
        repo.pool().put_blob(bytes, bytes.len() as u64).unwrap()
    }

    fn node(name: &str, mode: Mode, child: ObjectId) -> TreeEntry {
        TreeEntry {
            name: name.as_bytes().to_vec(),
            mode,
            child,
        }
    }

    fn expect_files(root: &Path, directory: bool) {
        assert_eq!(
            fs::read(root.join("anchor")).unwrap(),
            b"independent byte witness"
        );
        let slot = root.join("slot");
        if directory {
            assert_eq!(fs::read_dir(&slot).unwrap().count(), 32);
            for i in 0..32 {
                assert_eq!(fs::read(slot.join(child_name(i))).unwrap(), payload(i));
            }
        } else {
            assert_eq!(fs::read(slot).unwrap(), b"the original ordinary file");
        }
    }

    let who = Identity {
        name: b"Fixture".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 2025,
        offset_minutes: 0,
    };
    for start_directory in [false, true] {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().join("work");
        fs::create_dir(&root).unwrap();
        let repo = Repository::initialize(&root).unwrap();
        let main = "main".parse().unwrap();
        let other = "other".parse().unwrap();
        let anchor = blob(&repo, b"independent byte witness");
        let ordinary = blob(&repo, b"the original ordinary file");
        let children: Vec<_> = (0..32)
            .map(|i| node(&child_name(i), Mode::File, blob(&repo, &payload(i))))
            .collect();
        let directory = repo
            .pool()
            .put_metadata(&MetadataObject::Tree(children))
            .unwrap();
        let commit = |middle: TreeEntry, parents| {
            let tree = repo
                .pool()
                .put_metadata(&MetadataObject::Tree(vec![
                    node("anchor", Mode::File, anchor),
                    middle,
                ]))
                .unwrap();
            repo.pool()
                .put_metadata(&MetadataObject::Commit(Commit {
                    git_witness: None,
                    root: tree,
                    parents,
                    author: who.clone(),
                    committer: who.clone(),
                    message: b"immutable structural fixture".to_vec(),
                }))
                .unwrap()
        };
        let file_tip = commit(node("slot", Mode::File, ordinary), vec![]);
        let tree_tip = commit(node("slot", Mode::Directory, directory), vec![file_tip]);
        let (start, target) = if start_directory {
            (tree_tip, file_tip)
        } else {
            (file_tip, tree_tip)
        };
        assert_eq!(
            repo.compare_and_set_branch(&main, None, start).unwrap(),
            RefUpdate::Applied
        );
        assert_eq!(
            repo.compare_and_set_branch(&other, None, target).unwrap(),
            RefUpdate::Applied
        );
        fs::write(root.join("anchor"), b"independent byte witness").unwrap();
        if start_directory {
            fs::create_dir(root.join("slot")).unwrap();
            for i in 0..32 {
                fs::write(root.join("slot").join(child_name(i)), payload(i)).unwrap();
            }
        } else {
            fs::write(root.join("slot"), b"the original ordinary file").unwrap();
        }
        let switched = run(&root, &["switch", "other"]);
        if cfg!(windows) {
            assert!(!switched.status.success(), "{switched:?}");
            assert_eq!(repo.current_branch().unwrap(), main);
            expect_files(&root, start_directory);
        } else {
            assert!(switched.status.success(), "{switched:?}");
            assert_eq!(repo.current_branch().unwrap(), other);
            expect_files(&root, !start_directory);
        }
        assert_eq!(repo.read_branch(&main).unwrap(), Some(start));
        assert_eq!(repo.read_branch(&other).unwrap(), Some(target));
        assert!(repo.pending_switch().unwrap().is_none());

        let fresh = scratch.path().join("fresh");
        let proof = run(
            &root,
            &["materialize", "other", "--into", fresh.to_str().unwrap()],
        );
        assert!(proof.status.success(), "{proof:?}");
        expect_files(&fresh, !start_directory);
        expect_files(
            &root,
            if cfg!(windows) {
                start_directory
            } else {
                !start_directory
            },
        );
        assert_eq!(repo.read_branch(&main).unwrap(), Some(start));
        assert_eq!(repo.read_branch(&other).unwrap(), Some(target));
        repo.verify(true).unwrap();
    }
}
