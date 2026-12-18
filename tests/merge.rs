use ravel::{
    format::{Commit, Identity, MetadataObject, Mode, TreeEntry},
    merge::{ConflictKind, MergeKind},
    object::ObjectId,
    repository::Repository,
};

fn commit(repo: &Repository, parents: Vec<ObjectId>, data: &[(&str, Mode, &[u8])]) -> ObjectId {
    let items = data
        .iter()
        .map(|(name, mode, data)| TreeEntry {
            name: name.as_bytes().to_vec(),
            mode: *mode,
            child: repo.pool().put_blob(*data, data.len() as u64).unwrap(),
        })
        .collect();
    let root = repo
        .pool()
        .put_metadata(&MetadataObject::Tree(items))
        .unwrap();
    let who = Identity {
        name: b"A".to_vec(),
        email: b"a@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    repo.pool()
        .put_metadata(&MetadataObject::Commit(Commit {
            root,
            parents,
            author: who.clone(),
            committer: who,
            message: b"fixture".to_vec(),
        }))
        .unwrap()
}

#[test]
fn merge_plan_combines_text_and_modes_but_leaves_conflicts_and_worktree_intact() {
    let temp = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(temp.path()).unwrap();
    let base = commit(
        &repo,
        vec![],
        &[
            ("binary", Mode::File, b"\0base"),
            ("deleted", Mode::File, b"base"),
            ("mode", Mode::File, b"base"),
            ("text", Mode::File, b"one\ntwo\nthree\n"),
        ],
    );
    let ours = commit(
        &repo,
        vec![base],
        &[
            ("binary", Mode::File, b"\0our"),
            ("mode", Mode::Executable, b"base"),
            ("text", Mode::File, b"ONE\ntwo\nthree\n"),
        ],
    );
    let theirs = commit(
        &repo,
        vec![base],
        &[
            ("binary", Mode::File, b"\0their"),
            ("deleted", Mode::File, b"changed"),
            ("mode", Mode::File, b"content change"),
            ("text", Mode::File, b"one\ntwo\nTHREE\n"),
        ],
    );
    let main = "main".parse().unwrap();
    let topic = "topic".parse().unwrap();
    repo.compare_and_set_branch(&main, None, ours).unwrap();
    repo.compare_and_set_branch(&topic, None, theirs).unwrap();
    let work = temp.path().join("text");
    std::fs::write(&work, b"worktree not part of planning").unwrap();
    let plan = repo.plan_merge(&"topic".parse().unwrap()).unwrap();
    assert_eq!(plan.kind, MergeKind::ThreeWay);
    assert_eq!(plan.base, Some(base));
    assert_eq!(plan.ours, Some(ours));
    assert_eq!(plan.theirs, theirs);
    let text = "text".parse().unwrap();
    assert_eq!(plan.synthesized[&text], b"ONE\ntwo\nTHREE\n");
    assert!(
        repo.pool().verify_blob(plan.files[&text].1).is_err(),
        "planning must not write the generated content"
    );
    assert_eq!(plan.files[&"mode".parse().unwrap()].0, Mode::Executable);
    assert_eq!(
        plan.conflicts
            .iter()
            .map(|c| (c.path.as_str(), c.kind))
            .collect::<Vec<_>>(),
        [
            ("binary", ConflictKind::OverlappingContent),
            ("deleted", ConflictKind::DeleteModify)
        ]
    );
    assert_eq!(
        std::fs::read(work).unwrap(),
        b"worktree not part of planning"
    );
    assert_eq!(repo.read_branch(&main).unwrap(), Some(ours));
    assert_eq!(
        repo.plan_merge(&ravel::selector::Revision::Commit(base))
            .unwrap()
            .kind,
        MergeKind::UpToDate
    );
}

#[test]
fn fast_forward_pins_exact_target_and_unrelated_plan_refuses() {
    let temp = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(temp.path()).unwrap();
    let base = commit(&repo, vec![], &[("f", Mode::File, b"base")]);
    let forward = commit(&repo, vec![base], &[("f", Mode::File, b"next")]);
    let separate = commit(&repo, vec![], &[("f", Mode::File, b"unrelated")]);
    repo.compare_and_set_branch(&"main".parse().unwrap(), None, base)
        .unwrap();
    let plan = repo
        .plan_merge(&ravel::selector::Revision::Commit(forward))
        .unwrap();
    assert_eq!(plan.kind, MergeKind::FastForward);
    assert_eq!(plan.theirs, forward);
    assert!(plan.synthesized.is_empty());
    assert!(
        repo.plan_merge(&ravel::selector::Revision::Commit(separate))
            .is_err()
    );
}
