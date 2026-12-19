use ravel::{
    format::{Identity, MetadataObject},
    object::ObjectId,
    repository::Repository,
    selector::Revision,
};
use std::{collections::BTreeSet, fs, process::Command};

fn record(repo: &Repository, entries: &[(&str, &[u8])], message: &[u8]) -> ObjectId {
    for &(name, bytes) in entries {
        fs::write(repo.info().root.join(name), bytes).unwrap();
    }
    repo.stage_files(
        entries
            .iter()
            .map(|(name, _)| name.parse().unwrap())
            .collect(),
    )
    .unwrap();
    repo.commit_staged(
        &"main".parse().unwrap(),
        Identity {
            name: b"A".to_vec(),
            email: b"a@example.test".to_vec(),
            seconds: 10,
            offset_minutes: 0,
        },
        message.to_vec(),
    )
    .unwrap()
}

#[test]
fn query_combines_exact_anchors_sets_and_first_parent_paths_without_worktree_reads() {
    let t = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(t.path()).unwrap();
    let root = record(&repo, &[("source", b"v1"), ("doc file", b"start")], b"root");
    let mid = record(&repo, &[("doc file", b"later")], b"doc update");
    let top = record(&repo, &[("source", b"v2")], b"source update");
    fs::write(t.path().join("source"), b"dirty user bytes").unwrap();
    let eval = |s: &str| {
        repo.query_history(s, 50)
            .unwrap()
            .commits
            .into_iter()
            .map(|row| row.id.parse::<ObjectId>().unwrap())
            .collect::<BTreeSet<_>>()
    };
    assert_eq!(eval("ancestors(@)"), BTreeSet::from([root, mid, top]));
    assert_eq!(
        eval(&format!("range({root},branch:main)")),
        BTreeSet::from([mid, top])
    );
    assert_eq!(
        eval("touches(source,ancestors(@))"),
        BTreeSet::from([root, top])
    );
    assert_eq!(
        eval("touches(\"doc file\",ancestors(@))"),
        BTreeSet::from([root, mid])
    );
    assert_eq!(
        eval(&format!("minus(union(@,{mid}),parents(@))")),
        BTreeSet::from([top])
    );
    assert_eq!(
        eval(&format!("intersect(ancestors(@),{root})")),
        BTreeSet::from([root])
    );
    let limited = repo.query_history("ancestors(@)", 1).unwrap();
    assert_eq!(limited.total, 3);
    assert_eq!(limited.commits.len(), 1);
    assert_eq!(
        fs::read(t.path().join("source")).unwrap(),
        b"dirty user bytes"
    );
    for bad in [
        "ancestors(@,)",
        "union(@)",
        "not_an_operation(@)",
        "touches(\"../unsafe\",@)",
        "@ trailing",
        "",
    ] {
        assert!(repo.query_history(bad, 50).is_err(), "{bad}");
    }
    let too_deep = format!("{}@{}", "ancestors(".repeat(24), ")".repeat(24));
    assert!(repo.query_history(&too_deep, 50).is_err());
    let cli = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(t.path())
        .args(["--json", "query", "ancestors(@)", "--limit", "2"])
        .output()
        .unwrap();
    assert!(
        cli.status.success(),
        "{}",
        String::from_utf8_lossy(&cli.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&cli.stdout).unwrap();
    assert_eq!(value["query"]["total"], 3);
    assert_eq!(value["query"]["commits"].as_array().unwrap().len(), 2);
}
#[test]
fn query_returns_all_maximal_common_ancestors_in_a_criss_cross_history() {
    let t = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(t.path()).unwrap();
    let root = record(&repo, &[("source", b"x")], b"root");
    let body = repo
        .inspect_revision(&Revision::Commit(root))
        .unwrap()
        .commit;
    let node = |parents: Vec<ObjectId>, message: &[u8]| {
        let mut node = body.clone();
        node.parents = parents;
        node.message = message.to_vec();
        repo.pool()
            .put_metadata(&MetadataObject::Commit(node))
            .unwrap()
    };
    let left = node(vec![root], b"left parent");
    let right = node(vec![root], b"right parent");
    let a = node(vec![left, right], b"one merge");
    let b = node(vec![right, left], b"mirror merge");
    let result = repo.query_history(&format!("bases({a},{b})"), 50).unwrap();
    let bases: BTreeSet<_> = result
        .commits
        .into_iter()
        .map(|row| row.id.parse::<ObjectId>().unwrap())
        .collect();
    assert_eq!(bases, BTreeSet::from([left, right]));
    assert!(
        repo.query_history(&format!("bases(ancestors({a}),{b})"), 50)
            .is_err()
    );
}
