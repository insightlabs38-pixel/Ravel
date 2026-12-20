use ravel::{
    format::{Commit, Identity, MetadataObject, Mode, TreeEntry},
    object::ObjectId,
    repository::Repository,
};
use std::{fs, process::Command};

#[test]
fn replay_preview_uses_source_parent_and_never_applies_a_merge_or_worktree_write() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let repo = Repository::initialize(root).unwrap();
    let who = Identity {
        name: b"A".to_vec(),
        email: b"a@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let make = |a: &[u8], b: &[u8], parents: Vec<ObjectId>| {
        let mut entries = Vec::new();
        for (name, data) in [(b"a", a), (b"b", b)] {
            entries.push(TreeEntry {
                name: name.to_vec(),
                mode: Mode::File,
                child: repo.pool().put_blob(data, data.len() as u64).unwrap(),
            });
        }
        let tree = repo
            .pool()
            .put_metadata(&MetadataObject::Tree(entries))
            .unwrap();
        repo.pool()
            .put_metadata(&MetadataObject::Commit(Commit {
                git_witness: None,
                root: tree,
                parents,
                author: who.clone(),
                committer: who.clone(),
                message: b"fixture".to_vec(),
            }))
            .unwrap()
    };
    let initial = make(b"before", b"common", vec![]);
    let source_parent = make(b"before", b"added by source parent", vec![initial]);
    let source = make(b"picked", b"added by source parent", vec![source_parent]);
    let destination = make(b"before", b"destination only", vec![initial]);
    let merge = make(
        b"picked",
        b"added by source parent",
        vec![source_parent, initial],
    );
    let branch = "main".parse().unwrap();
    repo.compare_and_set_branch(&branch, None, destination)
        .unwrap();
    fs::write(root.join("a"), b"unrelated dirty bytes").unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--json")
            .arg("--at")
            .arg(root)
            .arg("cherry-pick-plan")
            .args(args)
            .output()
            .unwrap()
    };

    let read = |args: &[&str]| {
        let result = run(args);
        assert!(result.status.success(), "{result:?}");
        serde_json::from_slice::<serde_json::Value>(&result.stdout).unwrap()
    };
    let simple = read(&[&source.to_string()]);
    assert_eq!(simple["base"], source_parent.to_string());
    assert_eq!(simple["ours"], destination.to_string());
    assert_eq!(simple["changed"], serde_json::json!(["a"]));
    assert_eq!(simple["conflicts"], serde_json::json!([]));
    assert_eq!(simple["applied"], false);
    assert!(!run(&[&merge.to_string()]).status.success());
    assert!(
        !run(&[&merge.to_string(), "--mainline", "0"])
            .status
            .success()
    );
    assert!(
        !run(&[&source.to_string(), "--mainline", "1"])
            .status
            .success()
    );
    let first = read(&[&merge.to_string(), "--mainline", "1"]);
    assert_eq!(first["changed"], serde_json::json!(["a"]));
    assert_eq!(first["conflicts"], serde_json::json!([]));
    let second = read(&[&merge.to_string(), "--mainline", "2"]);
    assert_eq!(second["base"], initial.to_string());
    assert_eq!(second["conflicts"][0]["path"], "b");
    assert_eq!(repo.read_branch(&branch).unwrap(), Some(destination));
    assert_eq!(fs::read(root.join("a")).unwrap(), b"unrelated dirty bytes");
    assert!(!root.join("b").exists());

    #[cfg(any(unix, windows))]
    {
        let apply = || {
            Command::new(env!("CARGO_BIN_EXE_ravel"))
                .arg("--json")
                .arg("--at")
                .arg(root)
                .args([
                    "cherry-pick",
                    &source.to_string(),
                    "--committer-name",
                    "C",
                    "--committer-email",
                    "c@example.test",
                ])
                .output()
                .unwrap()
        };
        assert!(!apply().status.success());
        assert_eq!(repo.read_branch(&branch).unwrap(), Some(destination));
        assert!(repo.pending_switch().unwrap().is_none());
        fs::write(root.join("a"), b"before").unwrap();
        let completed = apply();
        assert!(completed.status.success(), "{completed:?}");
        let receipt: serde_json::Value = serde_json::from_slice(&completed.stdout).unwrap();
        let new = receipt["commit"]
            .as_str()
            .unwrap()
            .parse::<ObjectId>()
            .unwrap();
        let op = receipt["operation"].as_str().unwrap().parse().unwrap();
        let reopened = Repository::open(root).unwrap();
        assert_eq!(reopened.current_branch().unwrap(), branch);
        assert_eq!(reopened.read_branch(&branch).unwrap(), Some(new));
        assert_eq!(fs::read(root.join("a")).unwrap(), b"picked");
        assert!(!root.join("b").exists(), "unrelated deletion must survive");
        let applied = reopened
            .inspect_revision(&ravel::selector::Revision::Commit(new))
            .unwrap()
            .commit;
        assert_eq!(applied.parents, vec![destination]);
        assert_eq!(applied.author, who);
        assert_eq!(applied.committer.name, b"C");
        let record = reopened.replay_provenance(op).unwrap().unwrap();
        assert_eq!(record.commit, source);
        assert_eq!(record.parent, Some(source_parent));
        let show = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--json")
            .arg("--at")
            .arg(root)
            .args(["op", "show", &op.to_string()])
            .output()
            .unwrap();
        assert!(show.status.success(), "{show:?}");
        let shown: serde_json::Value = serde_json::from_slice(&show.stdout).unwrap();
        assert_eq!(shown["operation"]["replay"]["source"], source.to_string());
        assert_eq!(shown["operation"]["kind"], "commit");
        assert_eq!(reopened.verify(true).unwrap().objects.commits, 5);
        let unchanged = apply();
        assert!(unchanged.status.success(), "{unchanged:?}");
        let unchanged: serde_json::Value = serde_json::from_slice(&unchanged.stdout).unwrap();
        assert_eq!(unchanged["phase"], "unchanged");
        assert_eq!(reopened.read_branch(&branch).unwrap(), Some(new));
        let undo = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--json")
            .arg("--at")
            .arg(root)
            .args([
                "op",
                "undo",
                &op.to_string(),
                "--author-name",
                "D",
                "--author-email",
                "d@example.test",
            ])
            .output()
            .unwrap();
        assert!(undo.status.success(), "{undo:?}");
        assert_eq!(fs::read(root.join("a")).unwrap(), b"before");
        assert_eq!(
            reopened.replay_provenance(op).unwrap().unwrap().commit,
            source
        );
        fs::write(root.join("b"), b"working after schema migration").unwrap();
        reopened.stage_files(vec!["b".parse().unwrap()]).unwrap();
        assert_eq!(reopened.verify(true).unwrap().staged, 1);
    }
}

#[cfg(any(unix, windows))]
#[test]
fn cli_records_exact_side_choices_for_every_conflict_and_refuses_partial_selection() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let repo = Repository::initialize(root).unwrap();
    let main = "main".parse().unwrap();
    let review = "review".parse().unwrap();
    let who = Identity {
        name: b"Author".to_vec(),
        email: b"author@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let capture = |branch, f: &[u8], g: &[u8]| {
        fs::write(root.join("f"), f).unwrap();
        fs::write(root.join("g"), g).unwrap();
        repo.stage_files(vec!["f".parse().unwrap(), "g".parse().unwrap()])
            .unwrap();
        repo.commit_staged(branch, who.clone(), b"exact history".to_vec())
            .unwrap()
    };
    let base = capture(&main, b"base f", b"base g");
    let source = capture(&main, b"source f", b"source g");
    repo.compare_and_set_branch(&review, None, base).unwrap();
    let select = repo.record_switch_intent(&review).unwrap();
    repo.apply_pending_switch(select).unwrap();
    let ours = capture(&review, b"local f", b"local g");
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--json")
            .arg("--at")
            .arg(root)
            .args(args)
            .output()
            .unwrap()
    };
    let id = source.to_string();
    let apply = |choices: &[&str]| {
        let mut args = vec![
            "cherry-pick",
            &id,
            "--committer-name",
            "Committer",
            "--committer-email",
            "committer@example.test",
        ];
        for choice in choices {
            args.extend(["--resolve", *choice]);
        }
        run(&args)
    };
    for choices in [
        &["f=theirs"][..],
        &["f=theirs", "f=base"][..],
        &["f=theirs", "h=base"][..],
    ] {
        assert!(!apply(choices).status.success());
        assert!(repo.pending_switch().unwrap().is_none());
        assert_eq!(repo.read_branch(&review).unwrap(), Some(ours));
        assert_eq!(fs::read(root.join("f")).unwrap(), b"local f");
        assert_eq!(fs::read(root.join("g")).unwrap(), b"local g");
    }
    let result = apply(&["g=base", "f=theirs"]);
    assert!(result.status.success(), "{result:?}");
    let result: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(result["phase"], "completed");
    assert_eq!(fs::read(root.join("f")).unwrap(), b"source f");
    assert_eq!(fs::read(root.join("g")).unwrap(), b"base g");
    assert_eq!(repo.read_branch(&main).unwrap(), Some(source));
    let commit = result["commit"].as_str().unwrap().parse().unwrap();
    assert_eq!(
        repo.inspect_revision(&ravel::selector::Revision::Commit(commit))
            .unwrap()
            .commit
            .parents,
        [ours]
    );
    let proof = run(&["op", "show", result["operation"].as_str().unwrap()]);
    assert!(proof.status.success(), "{proof:?}");
    let proof: serde_json::Value = serde_json::from_slice(&proof.stdout).unwrap();
    assert_eq!(
        proof["operation"]["replay"]["resolutions"],
        serde_json::json!([
            {"path":"f","choice":"theirs"}, {"path":"g","choice":"base"}
        ])
    );
    repo.verify(true).unwrap();
}
