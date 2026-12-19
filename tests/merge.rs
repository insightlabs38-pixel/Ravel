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

#[cfg(unix)]
#[test]
fn journaled_three_way_merge_creates_two_ordered_parents_and_verified_files() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let repo = Repository::initialize(root).unwrap();
    let base = commit(
        &repo,
        vec![],
        &[
            ("file", Mode::File, b"one\ntwo\nthree\n"),
            ("other", Mode::File, b"same"),
        ],
    );
    let left = commit(
        &repo,
        vec![base],
        &[
            ("file", Mode::File, b"ONE\ntwo\nthree\n"),
            ("other", Mode::File, b"same"),
        ],
    );
    let right = commit(
        &repo,
        vec![base],
        &[
            ("file", Mode::File, b"one\ntwo\nTHREE\n"),
            ("other", Mode::File, b"same"),
        ],
    );
    let main = "main".parse().unwrap();
    let topic = "topic".parse().unwrap();
    repo.compare_and_set_branch(&main, None, left).unwrap();
    repo.compare_and_set_branch(&topic, None, right).unwrap();
    std::fs::write(root.join("file"), b"dirty competing edit").unwrap();
    std::fs::write(root.join("other"), b"local unrelated edit").unwrap();
    let who = Identity {
        name: b"A".to_vec(),
        email: b"a@example.test".to_vec(),
        seconds: 2,
        offset_minutes: 0,
    };
    let revision = "topic".parse().unwrap();
    assert!(
        repo.prepare_merge(&revision, Some((who.clone(), b"merge".to_vec())))
            .is_err()
    );
    assert!(repo.pending_switch().unwrap().is_none());
    std::fs::write(root.join("file"), b"ONE\ntwo\nthree\n").unwrap();
    let prepared = repo
        .prepare_merge(&revision, Some((who, b"merge".to_vec())))
        .unwrap();
    assert_eq!(prepared.kind, MergeKind::ThreeWay);
    let operation = prepared.operation.unwrap();
    assert_eq!(repo.read_branch(&main).unwrap(), Some(left));
    assert_eq!(
        std::fs::read(root.join("file")).unwrap(),
        b"ONE\ntwo\nthree\n"
    );
    repo.apply_pending_switch(operation).unwrap();
    assert_eq!(
        repo.read_branch(&main).unwrap(),
        Some(prepared.resulting_commit)
    );
    assert_eq!(repo.read_branch(&topic).unwrap(), Some(right));
    assert_eq!(repo.current_branch().unwrap(), main);
    let merged = repo
        .inspect_revision(&ravel::selector::Revision::Commit(
            prepared.resulting_commit,
        ))
        .unwrap()
        .commit;
    assert_eq!(merged.parents, vec![left, right]);
    assert_eq!(
        std::fs::read(root.join("file")).unwrap(),
        b"ONE\ntwo\nTHREE\n"
    );
    assert_eq!(
        std::fs::read(root.join("other")).unwrap(),
        b"local unrelated edit"
    );

    let same_tree = commit(
        &repo,
        vec![prepared.resulting_commit],
        &[
            ("file", Mode::File, b"ONE\ntwo\nTHREE\n"),
            ("other", Mode::File, b"same"),
        ],
    );
    let fast = repo
        .prepare_merge(&ravel::selector::Revision::Commit(same_tree), None)
        .unwrap();
    assert_eq!(fast.kind, MergeKind::FastForward);
    assert_eq!(repo.read_branch(&main).unwrap(), Some(same_tree));
    assert!(repo.pending_switch().unwrap().is_none());
    repo.apply_pending_switch(fast.operation.unwrap()).unwrap();
}

#[cfg(unix)]
#[test]
fn cli_conflict_choices_survive_reopen_refuse_local_edits_and_continue_exactly() {
    use std::process::Command;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let repo = Repository::initialize(root).unwrap();
    let base = commit(&repo, vec![], &[("f", Mode::File, b"base\n")]);
    let left = commit(&repo, vec![base], &[("f", Mode::File, b"our version\n")]);
    let right = commit(
        &repo,
        vec![base],
        &[
            ("f", Mode::File, b"their version\n"),
            ("new", Mode::File, b"new file"),
        ],
    );
    let main = "main".parse().unwrap();
    repo.compare_and_set_branch(&main, None, left).unwrap();
    repo.compare_and_set_branch(&"topic".parse().unwrap(), None, right)
        .unwrap();
    std::fs::write(root.join("f"), b"our version\n").unwrap();
    std::fs::write(root.join("keep"), b"untracked local data").unwrap();
    let cli = |args: &[&str], success| {
        let output = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--json")
            .arg("--at")
            .arg(root)
            .args(args)
            .output()
            .unwrap();
        assert_eq!(
            output.status.success(),
            success,
            "{args:?}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice::<serde_json::Value>(if success {
            &output.stdout
        } else {
            &output.stderr
        })
        .unwrap()
    };
    let preview = cli(&["merge", "topic", "--preview"], true);
    assert_eq!(preview["conflicts"][0]["path"], "f");
    assert!(repo.pending_merge().unwrap().is_none());
    cli(&["merge", "topic"], false);
    let first = cli(&["merge", "--pending"], true);
    assert_eq!(first["phase"], "conflicted");
    assert!(first["choices"][0]["choice"].is_null());
    assert_eq!(repo.read_branch(&main).unwrap(), Some(left));
    assert_eq!(std::fs::read(root.join("f")).unwrap(), b"our version\n");
    assert!(!root.join("new").exists());
    cli(&["merge", "--abort"], true);
    assert!(repo.pending_merge().unwrap().is_none());

    cli(&["merge", "topic"], false);
    let pending = cli(&["merge", "--pending"], true);
    assert_ne!(pending["operation"], first["operation"]);
    cli(&["add", "f"], false);
    cli(&["status"], true);
    cli(&["merge", "--theirs", "not-a-conflict"], false);
    cli(&["merge", "--theirs", "f"], true);
    assert_eq!(
        cli(&["merge", "--pending"], true)["choices"][0]["choice"],
        "theirs"
    );
    let continue_args = [
        "merge",
        "--continue",
        "-m",
        "resolved",
        "--author-name",
        "A",
        "--author-email",
        "a@example.test",
    ];
    std::fs::write(root.join("f"), b"precious later local edit").unwrap();
    cli(&continue_args, false);
    assert_eq!(
        std::fs::read(root.join("f")).unwrap(),
        b"precious later local edit"
    );
    assert_eq!(
        cli(&["merge", "--pending"], true)["choices"][0]["choice"],
        "theirs"
    );
    assert_eq!(repo.read_branch(&main).unwrap(), Some(left));
    assert!(!root.join("new").exists());
    std::fs::write(root.join("f"), b"our version\n").unwrap();

    let completed = cli(&continue_args, true);
    assert_eq!(completed["operation"], pending["operation"]);
    let tip = repo.read_branch(&main).unwrap().unwrap();
    assert_eq!(completed["commit"], tip.to_string());
    let result = repo
        .inspect_revision(&ravel::selector::Revision::Commit(tip))
        .unwrap()
        .commit;
    assert_eq!(result.parents, vec![left, right]);
    assert_eq!(std::fs::read(root.join("f")).unwrap(), b"their version\n");
    assert_eq!(std::fs::read(root.join("new")).unwrap(), b"new file");
    assert_eq!(
        std::fs::read(root.join("keep")).unwrap(),
        b"untracked local data"
    );
    assert!(cli(&["merge", "--pending"], true)["phase"].is_null());
}

#[cfg(unix)]
#[test]
fn custom_conflict_bytes_are_pinned_reusable_and_replayed_without_touching_dirty_files() {
    use std::{fs, os::unix::fs::PermissionsExt, process::Command};
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let repo = Repository::initialize(root).unwrap();
    let base = commit(&repo, vec![], &[("config", Mode::File, b"base")]);
    let ours = commit(&repo, vec![base], &[("config", Mode::File, b"ours")]);
    let theirs = commit(&repo, vec![base], &[("config", Mode::File, b"theirs")]);
    let main = "main".parse().unwrap();
    repo.compare_and_set_branch(&main, None, ours).unwrap();
    fs::write(root.join("config"), b"ours").unwrap();
    fs::write(root.join("untouched"), b"keep").unwrap();
    let cli = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--json")
            .arg("--at")
            .arg(root)
            .arg("merge")
            .args(args)
            .output()
            .unwrap()
    };
    let start = cli(&[&theirs.to_string()]);
    assert!(
        !start.status.success()
            && String::from_utf8_lossy(&start.stderr).contains("stopped at 1 conflict"),
        "{start:?}"
    );
    let operation = repo.pending_merge().unwrap().unwrap().operation;
    let file = temp.path().join("assembled-resolution");
    fs::write(&file, b"resolved exact bytes\n").unwrap();
    let ready = cli(&[
        "--resolve-file",
        "config",
        "--using",
        file.to_str().unwrap(),
        "--executable",
    ]);
    assert!(ready.status.success(), "{ready:?}");
    let reopened = Repository::open(root).unwrap();
    let pinned = ravel::object::blob_id(b"resolved exact bytes\n");
    assert_eq!(
        reopened.pending_merge().unwrap().unwrap().conflicts[0].custom,
        Some((Mode::Executable, pinned))
    );
    assert!(reopened.verify(true).is_ok());
    assert_eq!(fs::read(root.join("config")).unwrap(), b"ours");
    assert_eq!(reopened.read_branch(&main).unwrap(), Some(ours));
    assert!(cli(&["--theirs", "config"]).status.success());
    assert!(
        reopened.pending_merge().unwrap().unwrap().conflicts[0]
            .custom
            .is_none()
    );
    assert!(
        cli(&[
            "--resolve-file",
            "config",
            "--using",
            file.to_str().unwrap(),
            "--executable"
        ])
        .status
        .success()
    );
    fs::write(&file, b"changed outside the repository").unwrap();
    fs::write(root.join("config"), b"new dirty edit").unwrap();
    let apply = [
        "--continue",
        "--message",
        "Resolve exact file",
        "--author-name",
        "A",
        "--author-email",
        "a@example.test",
    ];
    assert!(!cli(&apply).status.success());
    assert_eq!(fs::read(root.join("config")).unwrap(), b"new dirty edit");
    assert_eq!(
        reopened.pending_merge().unwrap().unwrap().operation,
        operation
    );
    fs::write(root.join("config"), b"ours").unwrap();
    let result = cli(&apply);
    assert!(result.status.success(), "{result:?}");
    assert_eq!(
        fs::read(root.join("config")).unwrap(),
        b"resolved exact bytes\n"
    );
    assert_ne!(
        fs::metadata(root.join("config"))
            .unwrap()
            .permissions()
            .mode()
            & 0o111,
        0
    );
    assert_eq!(fs::read(root.join("untouched")).unwrap(), b"keep");
    assert!(reopened.pending_merge().unwrap().is_none());
    let result = reopened
        .inspect_revision(&ravel::selector::Revision::Current)
        .unwrap();
    assert_eq!(result.commit.parents, vec![ours, theirs]);
    assert!(reopened.verify(true).is_ok());
}
