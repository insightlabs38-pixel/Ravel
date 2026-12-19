use ravel::{
    format::{Commit, Identity, MetadataObject, Mode, TreeEntry},
    object::ObjectId,
    repository::Repository,
    selector::Revision,
};
use std::{fs, process::Command};

#[test]
fn replay_stack_publishes_one_new_branch_and_exact_provenance_or_nothing() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let repo = Repository::initialize(root).unwrap();
    let who = Identity {
        name: b"Source".to_vec(),
        email: b"source@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let create = |a: &[u8], b: &[u8], parents: Vec<ObjectId>, message: &[u8]| {
        let mut rows = Vec::new();
        for (name, contents) in [(b"a", a), (b"b", b)] {
            rows.push(TreeEntry {
                name: name.to_vec(),
                mode: Mode::File,
                child: repo
                    .pool()
                    .put_blob(contents, contents.len() as u64)
                    .unwrap(),
            });
        }
        let tree = repo
            .pool()
            .put_metadata(&MetadataObject::Tree(rows))
            .unwrap();
        repo.pool()
            .put_metadata(&MetadataObject::Commit(Commit {
                root: tree,
                parents,
                author: who.clone(),
                committer: who.clone(),
                message: message.to_vec(),
            }))
            .unwrap()
    };
    let base = create(b"a0", b"b0", vec![], b"base");
    let step1 = create(b"a1", b"b0", vec![base], b"first");
    let step2 = create(b"a2", b"b0", vec![step1], b"second");
    let bad = create(b"a1", b"b-source", vec![step1], b"conflicting second");
    let onto = create(b"a0", b"b-destination", vec![base], b"other base");
    let main = "main".parse().unwrap();
    let original = "original".parse().unwrap();
    repo.compare_and_set_branch(&main, None, onto).unwrap();
    repo.compare_and_set_branch(&original, None, step2).unwrap();
    fs::write(root.join("a"), b"dirty active worktree").unwrap();
    let run = |tip: ObjectId, name: &str| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--json")
            .arg("--at")
            .arg(root)
            .args([
                "replay-stack",
                "--base",
                &base.to_string(),
                "--source",
                &tip.to_string(),
                "--onto",
                &onto.to_string(),
                "--into",
                name,
                "--committer-name",
                "Replayer",
                "--committer-email",
                "replayer@example.test",
            ])
            .output()
            .unwrap()
    };
    let events_before = repo.operations(100).unwrap().len();
    let failed = run(bad, "conflicted");
    assert!(!failed.status.success(), "{failed:?}");
    let detail = String::from_utf8_lossy(&failed.stderr);
    assert!(detail.contains(&bad.to_string()));
    assert!(detail.contains("no branch was published"));
    assert!(
        repo.read_branch(&"conflicted".parse().unwrap())
            .unwrap()
            .is_none()
    );
    assert_eq!(repo.operations(100).unwrap().len(), events_before);

    let success = run(step2, "rebased");
    assert!(success.status.success(), "{success:?}");
    let decoded: serde_json::Value = serde_json::from_slice(&success.stdout).unwrap();
    let steps = decoded["stack"]["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 2);
    let first = steps[0]["result"]
        .as_str()
        .unwrap()
        .parse::<ObjectId>()
        .unwrap();
    let tip = steps[1]["result"]
        .as_str()
        .unwrap()
        .parse::<ObjectId>()
        .unwrap();
    let rebased = "rebased".parse().unwrap();
    let reopened = Repository::open(root).unwrap();
    assert_eq!(reopened.read_branch(&rebased).unwrap(), Some(tip));
    assert_eq!(reopened.read_branch(&main).unwrap(), Some(onto));
    assert_eq!(reopened.read_branch(&original).unwrap(), Some(step2));
    assert_eq!(reopened.current_branch().unwrap(), main);
    assert_eq!(fs::read(root.join("a")).unwrap(), b"dirty active worktree");
    assert!(!root.join("b").exists());
    let before = reopened
        .inspect_revision(&Revision::Commit(first))
        .unwrap()
        .commit;
    let after = reopened
        .inspect_revision(&Revision::Commit(tip))
        .unwrap()
        .commit;
    assert_eq!(before.parents, vec![onto]);
    assert_eq!(after.parents, vec![first]);
    assert_eq!(after.author, who);
    assert_eq!(after.committer.name, b"Replayer");
    assert_eq!(after.message, b"second");
    let source_map = reopened
        .replay_provenance(steps[1]["operation"].as_str().unwrap().parse().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(source_map.commit, step2);
    assert_eq!(source_map.parent, Some(step1));
    assert_eq!(reopened.operations(100).unwrap().len(), events_before + 3);
    let external = root.join("replayed-export");
    reopened
        .materialize(&Revision::Commit(tip), &external)
        .unwrap();
    assert_eq!(fs::read(external.join("a")).unwrap(), b"a2");
    assert_eq!(fs::read(external.join("b")).unwrap(), b"b-destination");
    assert!(!run(step2, "rebased").status.success());
    assert_eq!(reopened.read_branch(&rebased).unwrap(), Some(tip));
    let count = reopened.operations(100).unwrap().len();
    let race = std::thread::scope(|scope| {
        let a = scope.spawn(|| run(step2, "one-winner"));
        let b = scope.spawn(|| run(step2, "one-winner"));
        [a.join().unwrap(), b.join().unwrap()]
    });
    assert_eq!(race.iter().filter(|out| out.status.success()).count(), 1);
    assert!(
        reopened
            .read_branch(&"one-winner".parse().unwrap())
            .unwrap()
            .is_some()
    );
    assert_eq!(reopened.operations(100).unwrap().len(), count + 3);
    reopened.verify(true).unwrap();
}
