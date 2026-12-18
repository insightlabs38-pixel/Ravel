use ravel::{
    format::{Identity, MetadataObject},
    object::ObjectId,
    project::{ComponentSpec, Project},
    repository::Repository,
    selector::Revision,
};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn directory(root: &Path, name: &str) -> PathBuf {
    let path = root.join(name);
    fs::create_dir(&path).unwrap();
    path
}
fn native(repo: &Repository, bytes: &[u8]) -> ObjectId {
    fs::write(repo.info().root.join("f"), bytes).unwrap();
    repo.stage_files(vec!["f".parse().unwrap()]).unwrap();
    repo.commit_staged(
        &"main".parse().unwrap(),
        Identity {
            name: b"A".to_vec(),
            email: b"a@example.test".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        },
        bytes.to_vec(),
    )
    .unwrap()
}
fn add(p: &Project, repo: &Repository, name: &str) {
    p.add_component(
        repo,
        ComponentSpec {
            name: name.into(),
            mount: name.into(),
            role: "source".into(),
            requires: Vec::new(),
        },
    )
    .unwrap();
}
fn cli(root: &Path, args: &[&str]) -> serde_json::Value {
    let out = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--json")
        .arg("--at")
        .arg(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn cli_snapshot_keeps_unchanged_components_pinned_and_separates_content_from_history() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let app = Repository::initialize(&directory(root, "app")).unwrap();
    let lib = Repository::initialize(&directory(root, "lib")).unwrap();
    let a0 = native(&app, b"app");
    let l0 = native(&lib, b"lib");
    let dir = directory(root, "project");
    let p = Project::initialize(&dir, "multi").unwrap();
    add(&p, &app, "app");
    add(&p, &lib, "lib");
    let proposed = cli(&dir, &["project", "snapshot", "prepare"]);
    let operation = proposed["intent"]["operation"].as_str().unwrap();
    assert_eq!(proposed["intent"]["phase"], "prepared");
    assert!(
        cli(&dir, &["project", "snapshot", "list"])["snapshots"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let l1 = native(&lib, b"lib independent advance");
    let first = cli(&dir, &["project", "snapshot", "resume", operation]);
    let old = first["snapshot"]["id"].as_str().unwrap();

    let mut same_state = app.inspect_revision(&Revision::Commit(a0)).unwrap().commit;
    same_state.parents = vec![a0];
    same_state.message = b"different history; same tree".to_vec();
    let a1 = app
        .pool()
        .put_metadata(&MetadataObject::Commit(same_state))
        .unwrap();
    app.compare_and_set_branch(&"main".parse().unwrap(), Some(a0), a1)
        .unwrap();
    let second = cli(&dir, &["project", "snapshot", "create", "--pin", "app=@"]);
    let new = second["snapshot"]["id"].as_str().unwrap();
    let compare = cli(&dir, &["project", "snapshot", "compare", old, new]);
    assert_eq!(compare["history_equal"], false);
    assert_eq!(compare["content_equal"], true);
    assert_eq!(compare["changes"].as_array().unwrap().len(), 1);
    assert_eq!(compare["changes"][0]["after"], a1.to_string());
    let lib_pin = second["snapshot"]["pins"]
        .as_array()
        .unwrap()
        .iter()
        .find(|pin| pin["repository"] == lib.info().id.to_string())
        .unwrap();
    assert_eq!(lib_pin["commit"], l0.to_string());
    assert_ne!(lib_pin["commit"], l1.to_string());
    assert_eq!(second["snapshot"]["parents"], serde_json::json!([old]));
    assert_eq!(
        p.snapshot(old.parse().unwrap())
            .unwrap()
            .unwrap()
            .pins
            .len(),
        2
    );

    let different = cli(&dir, &["project", "snapshot", "create", "--pin", "lib=@"]);
    let changed = different["snapshot"]["id"].as_str().unwrap();
    assert_eq!(
        cli(&dir, &["project", "snapshot", "compare", new, changed])["content_equal"],
        false
    );
    assert_eq!(lib.read_branch(&"main".parse().unwrap()).unwrap(), Some(l1));
}

#[test]
fn two_projects_share_a_repo_but_keep_distinct_exact_pins_and_retention() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let lib = Repository::initialize(&directory(root, "lib")).unwrap();
    let a = native(&lib, b"one");
    let b = native(&lib, b"two");
    let p = Project::initialize(&directory(root, "one"), "one").unwrap();
    let q = Project::initialize(&directory(root, "two"), "two").unwrap();
    add(&p, &lib, "lib");
    add(&q, &lib, "lib");
    let name = "main".parse().unwrap();
    let chosen = BTreeMap::from([("lib".to_owned(), Revision::Commit(a))]);
    let p_first = p.prepare_snapshot(&name, None, &chosen).unwrap();
    let q_first = q.prepare_snapshot(&name, None, &BTreeMap::new()).unwrap();
    let p_snap = p.resume_snapshot(p_first.operation).unwrap();
    let q_snap = q.resume_snapshot(q_first.operation).unwrap();
    assert_eq!(p_snap.pins[0].commit, a);
    assert_eq!(q_snap.pins[0].commit, b);
    assert_ne!(p_snap.content, q_snap.content);
    p.remove_component("lib").unwrap();
    assert!(p.components().unwrap().is_empty());
    assert_eq!(p.snapshot(p_snap.id).unwrap().unwrap(), p_snap);
    assert_eq!(q.snapshot_ref(&name).unwrap(), Some(q_snap.id));
    assert_eq!(lib.verify(true).unwrap().project_pins, 2);
}
