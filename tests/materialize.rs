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
