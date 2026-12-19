use ravel::{
    format::Identity,
    project::{ComponentSpec, Project},
    repository::Repository,
    snapshots::SnapshotSelector,
};
use std::{collections::BTreeMap, fs};

#[test]
fn workspace_listing_preserves_order_exact_pins_active_case_and_refuses_bad_rows() {
    let fixture = tempfile::tempdir().unwrap();
    let project_root = fixture.path().join("project");
    let component = fixture.path().join("component");
    fs::create_dir(&project_root).unwrap();
    fs::create_dir(&component).unwrap();
    let project = Project::initialize(&project_root, "view-list").unwrap();
    let repo = Repository::initialize(&component).unwrap();
    assert!(project.workspaces().unwrap().is_empty());
    let branch = "main".parse().unwrap();
    let who = Identity {
        name: b"Fixture".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    project
        .add_component(
            &repo,
            ComponentSpec {
                name: "component".into(),
                mount: "component".into(),
                role: "source".into(),
                requires: vec![],
            },
        )
        .unwrap();
    let capture = |bytes: &[u8], parent| {
        fs::write(component.join("source"), bytes).unwrap();
        repo.stage_files(vec!["source".parse().unwrap()]).unwrap();
        repo.commit_staged(&branch, who.clone(), bytes.to_vec())
            .unwrap();
        let pending = project
            .prepare_snapshot(
                &branch,
                parent,
                &BTreeMap::from([("component".into(), ravel::selector::Revision::Current)]),
            )
            .unwrap();
        project.resume_snapshot(pending.operation).unwrap().id
    };
    let first = capture(b"first", None);
    let second = capture(b"second", Some(first));
    let choices = [("Zulu", first), ("alpha", second), ("Beta", first)];
    for (name, commit) in choices {
        project
            .create_workspace(name, &SnapshotSelector::Id(commit))
            .unwrap();
    }
    let active = project.select_workspace("bETA").unwrap();
    assert_eq!(active.name, "Beta");
    let rows = project.workspaces().unwrap();
    assert_eq!(
        rows.iter()
            .map(|v| (v.name.as_str(), v.snapshot, v.active))
            .collect::<Vec<_>>(),
        [
            ("alpha", second, false),
            ("Beta", first, true),
            ("Zulu", first, false)
        ]
    );
    assert_eq!(rows[1].id, active.id);
    assert_eq!(project.workspace(None).unwrap().id, active.id);

    let path = project_root.join(".ravel-project/state.sqlite");
    let db = rusqlite::Connection::open(path).unwrap();
    db.execute(
        "UPDATE project_workspaces SET id='invalid UUID' WHERE name='alpha'",
        [],
    )
    .unwrap();
    assert!(project.workspaces().is_err());
    assert!(project.workspace(Some("alpha")).is_err());
    assert_eq!(project.workspace(None).unwrap().id, active.id);
}
