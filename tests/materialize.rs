use ravel::{
    format::{Commit, Identity, MetadataObject, Mode, TreeEntry},
    repository::Repository,
    selector::Revision,
};
use std::fs;

#[test]
fn snapshot_refuses_canonical_case_aliases_and_does_not_overwrite_output() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    fs::create_dir(&source).unwrap();
    let repo = Repository::initialize(&source).unwrap();
    let data = repo.pool().put_blob(&b"original"[..], 8).unwrap();
    let who = Identity {
        name: b"A".to_vec(),
        email: b"a@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let snapshot = |mut names: Vec<Vec<u8>>| {
        names.sort();
        let entries = names
            .into_iter()
            .map(|name| TreeEntry {
                name,
                mode: Mode::File,
                child: data,
            })
            .collect();
        let root = repo
            .pool()
            .put_metadata(&MetadataObject::Tree(entries))
            .unwrap();
        Revision::Commit(
            repo.pool()
                .put_metadata(&MetadataObject::Commit(Commit {
                    git_witness: None,
                    root,
                    parents: Vec::new(),
                    author: who.clone(),
                    committer: who.clone(),
                    message: b"snapshot".to_vec(),
                }))
                .unwrap(),
        )
    };
    let alias = snapshot(vec![
        "É.txt".as_bytes().to_vec(),
        "e\u{301}.txt".as_bytes().to_vec(),
    ]);
    let target = temp.path().join("materialized");
    assert!(repo.materialize(&alias, &target).is_err());
    assert!(
        repo.materialize_paths(&alias, &target, &["É.txt".parse().unwrap()])
            .is_err()
    );
    assert!(!target.exists());
    let good = snapshot(vec![b"file".to_vec()]);
    fs::create_dir(&target).unwrap();
    fs::write(target.join("file"), b"keep existing output").unwrap();
    assert!(repo.materialize(&good, &target).is_err());
    assert_eq!(
        fs::read(target.join("file")).unwrap(),
        b"keep existing output"
    );
    assert!(!target.join(".ravel").exists());
}

#[test]
fn sparse_native_export_prunes_omitted_trees_and_rejects_missing_paths_atomically() {
    use std::process::Command;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let source = root.join("source");
    fs::create_dir(&source).unwrap();
    let repo = Repository::initialize(&source).unwrap();
    for dir in ["keep", "keep-other"] {
        fs::create_dir(source.join(dir)).unwrap();
    }
    fs::write(source.join("keep/one"), b"selected one").unwrap();
    fs::write(source.join("keep/two"), b"selected two").unwrap();
    fs::write(source.join("keep-other/three"), b"omitted broken file").unwrap();
    repo.stage_files(
        ["keep/one", "keep/two", "keep-other/three"]
            .into_iter()
            .map(|p| p.parse().unwrap())
            .collect(),
    )
    .unwrap();
    let branch = "main".parse().unwrap();
    let commit = repo
        .commit_staged(
            &branch,
            Identity {
                name: b"Fixture".to_vec(),
                email: b"fixture@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            b"picked snapshot".to_vec(),
        )
        .unwrap();
    let broken = ravel::object::blob_id(b"omitted broken file").to_string();
    let record = source
        .join(".ravel/pool/objects")
        .join(&broken[..2])
        .join(&broken[2..]);
    let mut bad = fs::read(&record).unwrap();
    *bad.last_mut().unwrap() ^= 1;
    fs::write(record, bad).unwrap();
    fs::write(source.join("keep/one"), b"dirty").unwrap();
    let run = |into: &std::path::Path, picks: &[&str]| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ravel"));
        cmd.arg("--json")
            .arg("--at")
            .arg(&source)
            .arg("materialize")
            .arg(commit.to_string())
            .arg("--into")
            .arg(into);
        for path in picks {
            cmd.arg("--path").arg(path);
        }
        cmd.output().unwrap()
    };
    let full = root.join("full");
    assert!(!run(&full, &[]).status.success());
    assert!(!full.exists());
    let one = root.join("one");
    let result = run(&one, &["keep/one"]);
    assert!(result.status.success(), "{result:?}");
    let receipt: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(
        receipt["sparse_export"]["source_commit"],
        commit.to_string()
    );
    assert_eq!(receipt["sparse_export"]["files"], 1);
    assert_eq!(fs::read(one.join("keep/one")).unwrap(), b"selected one");
    assert!(!one.join("keep/two").exists());
    assert!(!one.join("keep-other").exists());

    let tree = root.join("tree");
    assert!(run(&tree, &["keep"]).status.success());
    assert_eq!(fs::read(tree.join("keep/two")).unwrap(), b"selected two");
    assert!(!tree.join("keep-other").exists());
    for (name, picks) in [
        ("missing", vec!["keep/does-not-exist"]),
        ("file-parent", vec!["keep/one/child"]),
        ("duplicate", vec!["keep/one", "keep/one"]),
        ("requested-corruption", vec!["keep-other"]),
    ] {
        let into = root.join(name);
        assert!(!run(&into, &picks).status.success());
        assert!(!into.exists());
    }
    assert_eq!(fs::read(source.join("keep/one")).unwrap(), b"dirty");
    assert_eq!(repo.read_branch(&branch).unwrap(), Some(commit));
}

#[test]
fn unsupported_mode_names_the_exact_nested_leaf_before_creating_output() {
    let t = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(t.path()).unwrap();
    let file = repo.pool().put_blob(&b"literal bytes"[..], 13).unwrap();
    let link = repo.pool().put_blob(&b"ordinary.txt"[..], 12).unwrap();
    let dir = repo
        .pool()
        .put_metadata(&MetadataObject::Tree(vec![
            TreeEntry {
                name: b"link".to_vec(),
                mode: Mode::Symlink,
                child: link,
            },
            TreeEntry {
                name: b"ordinary.txt".to_vec(),
                mode: Mode::File,
                child: file,
            },
        ]))
        .unwrap();
    let root = repo
        .pool()
        .put_metadata(&MetadataObject::Tree(vec![TreeEntry {
            name: b"docs".to_vec(),
            mode: Mode::Directory,
            child: dir,
        }]))
        .unwrap();
    let who = Identity {
        name: b"Fixture".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let id = repo
        .pool()
        .put_metadata(&MetadataObject::Commit(Commit {
            git_witness: None,
            root,
            parents: Vec::new(),
            author: who.clone(),
            committer: who,
            message: b"plain path-identity fixture".to_vec(),
        }))
        .unwrap();
    let revision = Revision::Commit(id);
    let absent = t.path().join("not-created");
    let error = repo.materialize(&revision, &absent).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::Unsupported);
    assert!(
        error.to_string().contains("at docs/link: symbolic links"),
        "{error}"
    );
    assert!(!absent.exists());

    let selected = t.path().join("one");
    repo.materialize_paths(
        &revision,
        &selected,
        &["docs/ordinary.txt".parse().unwrap()],
    )
    .unwrap();
    assert_eq!(
        fs::read(selected.join("docs/ordinary.txt")).unwrap(),
        b"literal bytes"
    );
    assert!(!selected.join("docs/link").exists());
}
