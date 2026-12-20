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
                git_witness: None,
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
    let both1 = create(
        b"a1",
        b"b-source-one",
        vec![base],
        b"first conflicting delta",
    );
    let both2 = create(
        b"a2",
        b"b-source-two",
        vec![both1],
        b"second conflicting delta",
    );
    let onto = create(b"a0", b"b-destination", vec![base], b"other base");
    let main = "main".parse().unwrap();
    let original = "original".parse().unwrap();
    repo.compare_and_set_branch(&main, None, onto).unwrap();
    repo.compare_and_set_branch(&original, None, step2).unwrap();
    fs::write(root.join("a"), b"dirty active worktree").unwrap();
    let run_with = |tip: ObjectId, name: &str, choices: &[String]| {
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
            .args(
                choices
                    .iter()
                    .flat_map(|choice| ["--resolve", choice.as_str()]),
            )
            .output()
            .unwrap()
    };
    let run = |tip, name| run_with(tip, name, &[]);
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
    let first_choice = format!("{both1}:b=base");
    let second_choice = format!("{both2}:b=theirs");
    let untouched_events = reopened.operations(100).unwrap().len();
    for (n, choices) in [
        vec![first_choice.clone()],
        vec![format!("{both1}:a=base"), second_choice.clone()],
        vec![
            first_choice.clone(),
            first_choice.clone(),
            second_choice.clone(),
        ],
        vec![
            format!("{base}:b=ours"),
            first_choice.clone(),
            second_choice.clone(),
        ],
        vec![format!("{step1}:b=ours")],
    ]
    .into_iter()
    .enumerate()
    {
        let name = format!("refused-{n}");
        let revision = if n == 4 { step2 } else { both2 };
        assert!(!run_with(revision, &name, &choices).status.success());
        assert!(
            reopened
                .read_branch(&name.parse().unwrap())
                .unwrap()
                .is_none()
        );
        assert_eq!(reopened.operations(100).unwrap().len(), untouched_events);
    }
    let resolved = run_with(both2, "resolved", &[second_choice, first_choice]);
    assert!(resolved.status.success(), "{resolved:?}");
    let receipt: serde_json::Value = serde_json::from_slice(&resolved.stdout).unwrap();
    let rows = receipt["stack"]["steps"].as_array().unwrap();
    assert_eq!(
        rows[0]["resolutions"],
        serde_json::json!([{"path":"b","choice":"base"}])
    );
    assert_eq!(
        rows[1]["resolutions"],
        serde_json::json!([{"path":"b","choice":"theirs"}])
    );
    for row in rows {
        let operation: uuid::Uuid = row["operation"].as_str().unwrap().parse().unwrap();
        let choices = reopened.replay_choices(operation).unwrap();
        assert_eq!(choices.len(), 1);
        assert_eq!(
            serde_json::to_value(choices.values().next().unwrap()).unwrap(),
            row["resolutions"][0]["choice"]
        );
        assert_eq!(
            reopened
                .replay_provenance(operation)
                .unwrap()
                .unwrap()
                .commit
                .to_string(),
            row["source"]
        );
    }
    let first_resolved = Revision::Commit(rows[0]["result"].as_str().unwrap().parse().unwrap());
    let final_resolved = Revision::Commit(rows[1]["result"].as_str().unwrap().parse().unwrap());
    let first_export = root.join("resolved-first");
    let final_export = root.join("resolved-final");
    reopened
        .materialize(&first_resolved, &first_export)
        .unwrap();
    reopened
        .materialize(&final_resolved, &final_export)
        .unwrap();
    assert_eq!(fs::read(first_export.join("b")).unwrap(), b"b0");
    assert_eq!(fs::read(final_export.join("a")).unwrap(), b"a2");
    assert_eq!(fs::read(final_export.join("b")).unwrap(), b"b-source-two");
    assert_eq!(fs::read(root.join("a")).unwrap(), b"dirty active worktree");
    assert_eq!(reopened.read_branch(&main).unwrap(), Some(onto));
    assert_eq!(
        reopened.operations(100).unwrap().len(),
        untouched_events + 3
    );
    reopened.verify(true).unwrap();
}
