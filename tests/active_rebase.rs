#![cfg(any(unix, windows))]

use ravel::{format::Identity, object::ObjectId, repository::Repository};
use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn identity() -> Identity {
    Identity {
        name: b"Fixture".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 1882,
        offset_minutes: 0,
    }
}

fn commit(repo: &Repository, path: &str, body: &[u8], message: &[u8]) -> ObjectId {
    fs::write(repo.info().root.join(path), body).unwrap();
    repo.stage_files(vec![path.parse().unwrap()]).unwrap();
    repo.commit_staged(
        &repo.current_branch().unwrap(),
        identity(),
        message.to_vec(),
    )
    .unwrap()
}

fn call(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(root)
        .arg("--json")
        .args(args)
        .output()
        .unwrap()
}

fn success(output: Output) -> Value {
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

const ACTOR: &[&str] = &[
    "--committer-name",
    "Fixture",
    "--committer-email",
    "fixture@example.test",
];

#[test]
fn two_commit_rewrite_updates_only_active_branch_and_retains_the_original_tip() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let repo = Repository::initialize(root).unwrap();
    let main = "main".parse().unwrap();
    let upstream = "upstream".parse().unwrap();
    let base = commit(&repo, "common", b"base fixture\n", b"base");
    success(call(root, &["branch", "upstream"]));
    let first = commit(&repo, "topic-a", b"first topic\n", b"first");
    let old = commit(&repo, "topic-b", b"second topic\n", b"second");
    success(call(root, &["switch", "upstream"]));
    let onto = commit(&repo, "upstream-file", b"upstream\n", b"upstream");
    success(call(root, &["switch", "main"]));

    let parked = repo
        .prepare_rebase(
            &ravel::selector::Revision::Commit(base),
            &ravel::selector::Revision::Commit(onto),
            identity(),
            ravel::stack_replay::StackChoices::new(),
        )
        .unwrap();
    let pending = success(call(root, &["rebase", "--pending"]));
    assert_eq!(pending["status"], "prepared");
    assert_eq!(pending["operation"], parked.operation.to_string());
    assert_eq!(
        success(call(root, &["rebase", "--abort"]))["status"],
        "aborted"
    );
    assert_eq!(repo.read_branch(&main).unwrap(), Some(old));
    assert!(!root.join("upstream-file").exists());

    let base = base.to_string();
    let from = ["rebase", "--base", &base, "--onto", "branch:upstream"];
    let mut args = from.to_vec();
    args.extend_from_slice(ACTOR);
    fs::write(root.join("upstream-file"), b"untracked obstruction\n").unwrap();
    let blocked = call(root, &args);
    assert!(!blocked.status.success(), "{blocked:?}");
    assert_eq!(repo.read_branch(&main).unwrap(), Some(old));
    assert!(repo.pending_switch().unwrap().is_none());
    assert_eq!(
        fs::read(root.join("upstream-file")).unwrap(),
        b"untracked obstruction\n"
    );
    fs::remove_file(root.join("upstream-file")).unwrap();
    fs::write(
        root.join("unrelated"),
        b"working data outside the operation\n",
    )
    .unwrap();
    let result = success(call(root, &args));
    let receipt = &result["rebase"];
    assert_eq!(result["status"], "completed");
    assert_eq!(receipt["source"], old.to_string());
    assert_eq!(receipt["onto"], onto.to_string());
    let steps = receipt["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 2);
    assert_eq!(steps[0]["source"], first.to_string());
    assert_eq!(steps[1]["source"], old.to_string());
    let new_first: ObjectId = steps[0]["result"].as_str().unwrap().parse().unwrap();
    let head: ObjectId = receipt["head"].as_str().unwrap().parse().unwrap();
    assert_ne!(head, old);
    assert_eq!(repo.read_branch(&main).unwrap(), Some(head));
    assert_eq!(repo.read_branch(&upstream).unwrap(), Some(onto));
    assert_eq!(
        repo.inspect_revision(&ravel::selector::Revision::Commit(new_first))
            .unwrap()
            .commit
            .parents,
        vec![onto]
    );
    assert_eq!(
        repo.inspect_revision(&ravel::selector::Revision::Commit(head))
            .unwrap()
            .commit
            .parents,
        vec![new_first]
    );
    for name in ["common", "topic-a", "topic-b", "upstream-file", "unrelated"] {
        assert!(root.join(name).is_file(), "{name}");
    }
    let operation = result["operation"].as_str().unwrap();
    let explained = success(call(root, &["op", "show", operation]));
    assert_eq!(explained["operation"]["rebase"], *receipt);
    assert_eq!(
        repo.inspect_revision(&ravel::selector::Revision::Commit(old))
            .unwrap()
            .id,
        old
    );
    assert_eq!(
        success(call(root, &["rebase", "--pending"]))["status"],
        "none"
    );
    repo.verify(true).unwrap();
    success(call(
        root,
        &[
            "op",
            "undo",
            operation,
            "--author-name",
            "Fixture",
            "--author-email",
            "fixture@example.test",
        ],
    ));
    assert!(!root.join("upstream-file").exists());
    assert_eq!(fs::read(root.join("topic-b")).unwrap(), b"second topic\n");
    assert_ne!(repo.read_branch(&main).unwrap(), Some(old)); // Undo is a fresh child.
}

#[test]
fn rebase_conflicts_refuse_before_publication_and_require_exact_per_source_choices() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let repo = Repository::initialize(root).unwrap();
    let main = "main".parse().unwrap();
    let base = commit(&repo, "choice", b"shared base\n", b"base").to_string();
    success(call(root, &["branch", "upstream"]));
    let old = commit(&repo, "choice", b"topic version\n", b"topic");
    success(call(root, &["switch", "upstream"]));
    let onto = commit(&repo, "choice", b"upstream version\n", b"upstream");
    success(call(root, &["switch", "main"]));

    let mut args = vec!["rebase", "--base", &base, "--onto", "branch:upstream"];
    args.extend_from_slice(ACTOR);
    let blocked = call(root, &args);
    assert_eq!(blocked.status.code(), Some(3), "{blocked:?}");
    assert_eq!(repo.read_branch(&main).unwrap(), Some(old));
    assert!(repo.pending_switch().unwrap().is_none());
    assert_eq!(fs::read(root.join("choice")).unwrap(), b"topic version\n");

    let bad = format!("{old}:unrelated=theirs");
    let wrong = call(root, &[args.as_slice(), &["--resolve", &bad]].concat());
    assert!(!wrong.status.success());
    assert_eq!(repo.read_branch(&main).unwrap(), Some(old));

    let good = format!("{old}:choice=theirs");
    let resolved = success(call(
        root,
        &[args.as_slice(), &["--resolve", &good]].concat(),
    ));
    let head = repo.read_branch(&main).unwrap().unwrap();
    assert_eq!(
        repo.inspect_revision(&ravel::selector::Revision::Commit(head))
            .unwrap()
            .commit
            .parents,
        vec![onto]
    );
    assert_ne!(head, old);
    // Same selected bytes is still an exact metadata-only rewrite.
    assert_eq!(fs::read(root.join("choice")).unwrap(), b"topic version\n");
    assert_eq!(resolved["rebase"]["steps"][0]["source"], old.to_string());
    assert_eq!(
        success(call(
            root,
            &["op", "show", resolved["operation"].as_str().unwrap()]
        ))["operation"]["rebase"],
        resolved["rebase"]
    );
    repo.verify(true).unwrap();
}

#[test]
fn existing_project_snapshots_keep_exact_native_pins_through_active_rebase() {
    use ravel::{
        project::{ComponentSpec, Project},
        selector::Revision,
        snapshots::SnapshotSelector,
    };
    use std::collections::BTreeMap;
    let t = tempfile::tempdir().unwrap();
    let folder = |name| {
        let path = t.path().join(name);
        fs::create_dir(&path).unwrap();
        path
    };
    let app_dir = folder("application");
    let lib_dir = folder("dependency");
    let project_dir = folder("composition");
    let app = Repository::initialize(&app_dir).unwrap();
    let lib = Repository::initialize(&lib_dir).unwrap();
    let base = commit(&app, "foundation", b"published base\n", b"base");
    success(call(&app_dir, &["branch", "upstream"]));
    let old = commit(&app, "feature", b"topic version\n", b"topic");
    success(call(&app_dir, &["switch", "upstream"]));
    let onto = commit(&app, "new-upstream", b"independent upstream\n", b"upstream");
    success(call(&app_dir, &["switch", "main"]));
    let library = commit(&lib, "api", b"exact dependency\n", b"dependency");
    let project = Project::initialize(&project_dir, "rebase-dogfood").unwrap();
    for (repo, name) in [(&app, "app"), (&lib, "lib")] {
        project
            .add_component(
                repo,
                ComponentSpec {
                    name: name.into(),
                    mount: name.into(),
                    role: "source".into(),
                    requires: vec![],
                },
            )
            .unwrap();
    }
    let main = "main".parse().unwrap();
    let prepared = project
        .prepare_snapshot(&main, None, &BTreeMap::new())
        .unwrap();
    let before = project.resume_snapshot(prepared.operation).unwrap();
    let base = base.to_string();
    let mut args = vec!["rebase", "--base", &base, "--onto", "branch:upstream"];
    args.extend_from_slice(ACTOR);
    let receipt = success(call(&app_dir, &args));
    let new: ObjectId = receipt["rebase"]["head"].as_str().unwrap().parse().unwrap();
    assert_ne!(old, new);
    assert_eq!(
        app.read_branch(&"upstream".parse().unwrap()).unwrap(),
        Some(onto)
    );
    assert_eq!(project.snapshot_ref(&main).unwrap(), Some(before.id));
    let kept = project
        .resolve_snapshot(&SnapshotSelector::Id(before.id))
        .unwrap();
    assert!(
        kept.pins
            .iter()
            .any(|pin| pin.repository == app.info().id && pin.commit == old)
    );
    assert!(
        kept.pins
            .iter()
            .any(|pin| pin.repository == lib.info().id && pin.commit == library)
    );

    let prepared = project
        .prepare_snapshot(
            &main,
            Some(before.id),
            &BTreeMap::from([("app".to_owned(), Revision::Current)]),
        )
        .unwrap();
    let after = project.resume_snapshot(prepared.operation).unwrap();
    assert!(
        after
            .pins
            .iter()
            .any(|pin| pin.repository == app.info().id && pin.commit == new)
    );
    assert!(
        after
            .pins
            .iter()
            .any(|pin| pin.repository == lib.info().id && pin.commit == library)
    );
    let old_files = t.path().join("old-exact");
    let new_files = t.path().join("new-exact");
    project
        .materialize_snapshot(&SnapshotSelector::Id(before.id), &old_files)
        .unwrap();
    project
        .materialize_snapshot(&SnapshotSelector::Id(after.id), &new_files)
        .unwrap();
    assert!(!old_files.join("app/new-upstream").exists());
    assert_eq!(
        fs::read(new_files.join("app/new-upstream")).unwrap(),
        b"independent upstream\n"
    );
    for path in ["app/feature", "lib/api"] {
        assert_eq!(
            fs::read(old_files.join(path)).unwrap(),
            fs::read(new_files.join(path)).unwrap()
        );
    }
    assert_eq!(project.verify_published_refs(true).unwrap().snapshots, 2);
}
