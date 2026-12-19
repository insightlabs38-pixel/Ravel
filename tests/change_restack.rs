use ravel::{
    change_sets::ChangeSelection,
    changes::RevisionCapture,
    format::Identity,
    object::ObjectId,
    project::{ComponentSpec, Project},
    repository::Repository,
    selector::Revision,
    snapshots::SnapshotSelector,
};
use std::{collections::BTreeMap, fs, path::Path, process::Command};

fn identity() -> Identity {
    Identity {
        name: b"Restack fixture".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 20,
        offset_minutes: 0,
    }
}

fn commit(repo: &Repository, path: &str, text: &[u8]) -> ObjectId {
    fs::write(repo.info().root.join(path), text).unwrap();
    repo.stage_files(vec![path.parse().unwrap()]).unwrap();
    repo.commit_staged(&"main".parse().unwrap(), identity(), b"fixture".to_vec())
        .unwrap()
}

fn cli(root: &Path, source: ObjectId, onto: ObjectId, name: &str) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_ravel"))
        .args(["--json", "--at"])
        .arg(root)
        .args([
            "change",
            "restack",
            &source.to_string(),
            "--onto",
            &onto.to_string(),
            "--into",
            name,
            "--author-name",
            "Fixture",
            "--author-email",
            "fixture@example.test",
        ])
        .output()
        .unwrap()
}

#[test]
fn restack_derives_exact_native_change_and_pins_it_in_an_independent_project() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    fs::create_dir(root.join("app")).unwrap();
    let repo = Repository::initialize(&root.join("app")).unwrap();
    let main = "main".parse().unwrap();
    let base = commit(&repo, "feature", b"unchanged in base\n");
    let change = repo
        .create_change("proposal", "isolated candidate", &Revision::Current)
        .unwrap();
    fs::write(root.join("app/feature"), b"frozen change bytes\n").unwrap();
    let frozen = repo
        .revise_change(
            "proposal",
            RevisionCapture {
                include: vec!["feature".parse().unwrap()],
                remove: vec![],
                author: identity(),
                message: "preserve exact provenance".into(),
                expected: change.current.id,
            },
        )
        .unwrap();
    let onto = commit(&repo, "notes", b"independent newer base\n");
    fs::write(root.join("app/feature"), b"untracked edit after freezing\n").unwrap();
    fs::write(root.join("app/pending"), b"staged separately\n").unwrap();
    repo.stage_files(vec!["pending".parse().unwrap()]).unwrap();
    let staged = repo.staged_entries().unwrap();

    let result = cli(&root.join("app"), frozen.id, onto, "carry");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let receipt: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(receipt["restacked"]["source"], frozen.id.to_string());
    assert_eq!(receipt["restacked"]["old_base"], base.to_string());
    assert_eq!(receipt["restacked"]["onto"], onto.to_string());
    let carried = repo.change("carry").unwrap();
    assert_eq!(carried.current.base, onto);
    let diff = repo
        .diff_commit(Some(onto), carried.current.proposed, true)
        .unwrap();
    assert_eq!(diff.len(), 1);
    assert_eq!(diff[0].path, "feature");
    assert_eq!(
        diff[0].text.as_ref().unwrap().edits[1].text,
        "frozen change bytes\n"
    );
    assert_eq!(repo.change("proposal").unwrap().current.id, frozen.id);
    assert_eq!(repo.read_branch(&main).unwrap(), Some(onto));
    assert_eq!(repo.staged_entries().unwrap(), staged);
    assert_eq!(
        fs::read(root.join("app/feature")).unwrap(),
        b"untracked edit after freezing\n"
    );

    let reopened = Repository::open(&root.join("app")).unwrap();
    let provenance = reopened.change_source("carry").unwrap().unwrap();
    assert_eq!(provenance.change, change.id);
    assert_eq!(provenance.revision, frozen.id.to_string());
    assert_eq!(provenance.onto, Some(onto.to_string()));
    assert_eq!(provenance.created_revision, carried.current.id.to_string());

    fs::create_dir(root.join("library")).unwrap();
    let library = Repository::initialize(&root.join("library")).unwrap();
    let lib = commit(&library, "api", b"independent source\n");
    fs::create_dir(root.join("project")).unwrap();
    let project = Project::initialize(&root.join("project"), "restack").unwrap();
    for (name, member) in [("app", &reopened), ("library", &library)] {
        project
            .add_component(
                member,
                ComponentSpec {
                    name: name.into(),
                    mount: name.into(),
                    role: "source".into(),
                    requires: vec![],
                },
            )
            .unwrap();
    }
    let operation = project
        .prepare_snapshot(&main, None, &BTreeMap::new())
        .unwrap()
        .operation;
    let active = project.resume_snapshot(operation).unwrap();
    project
        .create_change_set(
            "restacked-work",
            "independent exact sources",
            &SnapshotSelector::Id(active.id),
            &BTreeMap::from([(
                "app".into(),
                ChangeSelection {
                    change: "carry".into(),
                    revision: Some(carried.current.id),
                },
            )]),
        )
        .unwrap();
    let proposed = project.prepare_change_set("restacked-work", &main).unwrap();
    assert_eq!(
        proposed
            .snapshot
            .pins
            .iter()
            .find(|pin| pin.repository == reopened.info().id)
            .unwrap()
            .commit,
        carried.current.proposed
    );
    assert_eq!(
        proposed
            .snapshot
            .pins
            .iter()
            .find(|pin| pin.repository == library.info().id)
            .unwrap()
            .commit,
        lib
    );
    assert_eq!(project.snapshot_ref(&main).unwrap(), Some(active.id));

    let conflict = commit(&repo, "feature", b"incompatible newer change\n");
    let rejected = cli(&root.join("app"), frozen.id, conflict, "not-published");
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("conflicting path(s) [feature]"));
    assert!(repo.change("not-published").is_err());
    assert_eq!(repo.read_branch(&main).unwrap(), Some(conflict));
    assert_eq!(repo.change("proposal").unwrap().current.id, frozen.id);
    repo.verify(true).unwrap();
}
