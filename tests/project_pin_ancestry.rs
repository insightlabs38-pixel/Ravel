use ravel::{
    format::{Commit, Identity, MetadataObject, Mode, TreeEntry},
    object::ObjectId,
    project::{ComponentSpec, Project},
    repository::Repository,
    selector::Revision,
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    process::Command,
};

#[test]
fn project_sets_contain_native_commits_via_independent_exact_component_ancestry() {
    let family = tempfile::tempdir().unwrap();
    let make = |name: &str| {
        let path = family.path().join(name);
        fs::create_dir(&path).unwrap();
        path
    };
    let source = make("engine");
    let other = make("driver");
    let project_dir = make("project");
    let engine = Repository::initialize(&source).unwrap();
    let driver = Repository::initialize(&other).unwrap();
    let project = Project::initialize(&project_dir, "released-patch-provenance").unwrap();
    let who = Identity {
        name: b"Fixture".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 2026,
        offset_minutes: 0,
    };
    let commit = |repo: &Repository, note: &[u8], parents| {
        let file = repo.pool().put_blob(note, note.len() as u64).unwrap();
        let tree = repo
            .pool()
            .put_metadata(&MetadataObject::Tree(vec![TreeEntry {
                name: b"file".to_vec(),
                mode: Mode::File,
                child: file,
            }]))
            .unwrap();
        repo.pool()
            .put_metadata(&MetadataObject::Commit(Commit {
                git_witness: None,
                root: tree,
                parents,
                author: who.clone(),
                committer: who.clone(),
                message: note.to_vec(),
            }))
            .unwrap()
    };
    let main = "main".parse().unwrap();
    let root = commit(&engine, b"old root", vec![]);
    let left = commit(&engine, b"unchanged branch wrt target", vec![root]);
    let patch = commit(&engine, b"contains the wanted change", vec![root]);
    let merge = commit(
        &engine,
        b"integrated on the second native parent",
        vec![left, patch],
    );
    let later = commit(&engine, b"later native changes", vec![merge]);
    let unrelated = commit(&driver, b"independently retained component", vec![]);
    engine.compare_and_set_branch(&main, None, root).unwrap();
    driver
        .compare_and_set_branch(&main, None, unrelated)
        .unwrap();
    let mut engine_id = None;
    for (name, repo) in [("engine", &engine), ("driver", &driver)] {
        let definition = project
            .add_component(
                repo,
                ComponentSpec {
                    name: name.into(),
                    mount: name.into(),
                    role: "code".into(),
                    requires: vec![],
                },
            )
            .unwrap();
        if name == "engine" {
            engine_id = Some(definition.id);
        }
    }
    let mut before = None;
    let mut rows = Vec::new();
    for selected in [root, left, patch, merge, later, left] {
        let pending = project
            .prepare_snapshot(
                &main,
                before,
                &BTreeMap::from([("engine".into(), Revision::Commit(selected))]),
            )
            .unwrap();
        let alive = project.resume_snapshot(pending.operation).unwrap();
        before = Some(alive.id);
        rows.push(alive.id);
    }
    let resolve = |emit: &str, selector: &str, wanted: ObjectId| {
        format!("{emit}({selector},{wanted},ancestors(main))")
    };
    let ident = engine_id.unwrap().to_string();
    let select = resolve("contains_commit", &ident, patch);
    let expected = BTreeSet::from([
        rows[2].to_string(),
        rows[3].to_string(),
        rows[4].to_string(),
    ]);
    let read = |at: &Path, expression: &str| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(at)
            .arg("--json")
            .args(["project", "snapshot", "query", expression])
            .output()
            .unwrap()
    };
    let result = read(&project_dir, &select);
    assert!(result.status.success(), "{result:?}");
    let value: Value = serde_json::from_slice(&result.stdout).unwrap();
    let actual = value["query"]["snapshots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_str().unwrap().to_owned())
        .collect::<BTreeSet<_>>();
    assert_eq!(actual, expected);
    let exact = project
        .query_snapshot_set(&resolve("pinned", "engine", patch), 20)
        .unwrap();
    assert_eq!(exact.total, 1);
    assert_eq!(exact.snapshots[0].id, rows[2].to_string());
    let unrelated_owner = project
        .query_snapshot_set(&resolve("contains_commit", "driver", patch), 20)
        .unwrap();
    assert_eq!(unrelated_owner.total, 0);
    assert_eq!(project.snapshot_ref(&main).unwrap(), before);
    let newest = rows.last().unwrap().to_string();
    let page = cli_page(&project_dir, &newest, patch);
    assert!(page["history_page"]["rows"].as_array().unwrap().is_empty());
    let anchor = page["history_page"]["next_anchor"].as_str().unwrap();
    let next = cli_page(&project_dir, anchor, patch);
    assert_eq!(
        next["history_page"]["rows"][0]["snapshot"],
        rows[4].to_string()
    );
    assert_eq!(engine.read_branch(&main).unwrap(), Some(root));
    assert_eq!(driver.read_branch(&main).unwrap(), Some(unrelated));
    fs::rename(&source, family.path().join("engine-offline")).unwrap();
    assert!(!read(&project_dir, &select).status.success());
    assert!(
        read(&project_dir, &resolve("pinned", "engine", patch))
            .status
            .success()
    );
}

fn cli_page(at: &Path, anchor: &str, wanted: ObjectId) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(at)
        .arg("--json")
        .args([
            "project",
            "snapshot",
            "history-page",
            anchor,
            "--contains-commit",
            &wanted.to_string(),
            "--component",
            "engine",
            "--scan",
            "1",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}
