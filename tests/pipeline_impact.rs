use ravel::{
    format::Identity,
    object::ObjectId,
    project::{ComponentSpec, Project},
    repository::Repository,
    selector::Revision,
    snapshots::SnapshotSelector,
};
use std::{collections::BTreeMap, fs, path::Path, process::Command};

const PIPELINE: &str = r#"
schema=1
name='impact'
[[tasks]]
name='prereq'
argv=['false']
inputs=['tools']
[[tasks]]
name='app'
argv=['false']
inputs=['APP']
needs=['prereq']
[[tasks]]
name='other'
argv=['false']
inputs=['app-extra']
needs=['prereq']
[[tasks]]
name='downstream'
argv=['false']
inputs=['delivery']
needs=['app']
[[tasks]]
name='always'
argv=['false']
"#;

fn commit(repo: &Repository, content: &[(&str, &str)]) -> ObjectId {
    let mut paths = Vec::new();
    for &(name, data) in content {
        let path = repo.info().root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, data).unwrap();
        paths.push(name.parse().unwrap());
    }
    repo.stage_files(paths).unwrap();
    repo.commit_staged(
        &"main".parse().unwrap(),
        Identity {
            name: b"A".to_vec(),
            email: b"a@example.test".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        },
        b"fixture".to_vec(),
    )
    .unwrap()
}
fn child(root: &Path, name: &str) -> std::path::PathBuf {
    let p = root.join(name);
    fs::create_dir(&p).unwrap();
    p
}
fn reasons(impact: &ravel::impact::Impact) -> BTreeMap<&str, (&str, bool)> {
    impact
        .tasks
        .iter()
        .map(|t| (t.name.as_str(), (t.reason, t.selected)))
        .collect()
}

#[test]
fn impact_follows_changes_forward_and_only_required_prerequisites_back() {
    let t = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(t.path()).unwrap();
    let base = commit(
        &repo,
        &[
            ("pipeline.toml", PIPELINE),
            ("app/nested/f", "before"),
            ("app-extra/f", "other"),
            ("tools/linker", "linker"),
        ],
    );
    let head = commit(&repo, &[("app/nested/f", "after")]);
    fs::write(t.path().join("app-extra/f"), "uncommitted").unwrap();
    let impact = repo
        .pipeline_impact(
            &Revision::Commit(head),
            &Revision::Commit(base),
            &"pipeline.toml".parse().unwrap(),
        )
        .unwrap();
    assert_eq!(impact.changed_regions, ["app/nested/f"]);
    assert!(!impact.full);
    let why = reasons(&impact);
    assert_eq!(why["app"], ("declared input changed", true));
    assert_eq!(why["prereq"], ("prerequisite of selected task", true));
    assert_eq!(why["downstream"], ("impacted dependency", true));
    assert_eq!(why["other"], ("no matched input or dependency", false));
    assert_eq!(why["always"], ("undeclared inputs", true));
    let cli = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .args(["--json", "--at"])
        .arg(t.path())
        .args([
            "pipeline",
            "impact",
            "pipeline.toml",
            "--baseline",
            &base.to_string(),
        ])
        .output()
        .unwrap();
    assert!(
        cli.status.success(),
        "{}",
        String::from_utf8_lossy(&cli.stderr)
    );
    let out: serde_json::Value = serde_json::from_slice(&cli.stdout).unwrap();
    assert_eq!(out["executed"], false);
    assert_eq!(out["impact"]["target"], head.to_string());
    assert!(!t.path().join(".ravel/runtime").exists());

    let moved = commit(&repo, &[("app-extra/deep/file", "new subtree")]);
    let expanded = repo
        .pipeline_impact(
            &Revision::Commit(moved),
            &Revision::Commit(head),
            &"pipeline.toml".parse().unwrap(),
        )
        .unwrap();
    assert_eq!(expanded.changed_regions, ["app-extra/deep"]);
    let why = reasons(&expanded);
    assert!(why["other"].1);
    assert!(!why["app"].1);
    let new_config = commit(
        &repo,
        &[("pipeline.toml", &format!("{PIPELINE}\n# new config\n"))],
    );
    let changed = repo
        .pipeline_impact(
            &Revision::Commit(new_config),
            &Revision::Commit(base),
            &"pipeline.toml".parse().unwrap(),
        )
        .unwrap();
    assert!(changed.full && changed.tasks.iter().all(|t| t.selected));
    assert_eq!(
        changed.fallback,
        Some("pipeline definition changed or is unavailable at baseline")
    );

    let reverse = repo
        .pipeline_impact(
            &Revision::Commit(head),
            &Revision::Commit(new_config),
            &"pipeline.toml".parse().unwrap(),
        )
        .unwrap();
    assert!(reverse.full && reverse.tasks.iter().all(|t| t.selected));
}
#[test]
fn project_impact_uses_mounted_pins_and_falls_back_on_composition_changes() {
    let t = tempfile::tempdir().unwrap();
    let app = Repository::initialize(&child(t.path(), "app")).unwrap();
    let lib = Repository::initialize(&child(t.path(), "lib")).unwrap();
    let definition = PIPELINE.replace("inputs=['APP']", "inputs=['libraries/lib/f']");
    commit(&app, &[("pipeline.toml", &definition)]);
    commit(&lib, &[("f", "old")]);
    let project = Project::initialize(&child(t.path(), "project"), "platform").unwrap();
    for (name, mount, repo) in [("app", "app", &app), ("lib", "libraries/lib", &lib)] {
        project
            .add_component(
                repo,
                ComponentSpec {
                    name: name.into(),
                    mount: mount.into(),
                    role: "source".into(),
                    requires: Vec::new(),
                },
            )
            .unwrap();
    }
    let branch = "main".parse().unwrap();
    let prepared = project
        .prepare_snapshot(&branch, None, &BTreeMap::new())
        .unwrap();
    let base = project.resume_snapshot(prepared.operation).unwrap();
    commit(&lib, &[("f", "new")]);
    let next = project
        .prepare_snapshot(
            &branch,
            Some(base.id),
            &BTreeMap::from([("lib".into(), Revision::Current)]),
        )
        .unwrap();
    let target = project.resume_snapshot(next.operation).unwrap();
    let base_selector = SnapshotSelector::Id(base.id);
    let target_selector = SnapshotSelector::Ref(branch);
    let impact = project
        .pipeline_impact(
            &target_selector,
            &base_selector,
            "app",
            &"pipeline.toml".parse().unwrap(),
        )
        .unwrap();
    assert_eq!(impact.changed_regions, ["libraries/lib/f"]);
    assert!(reasons(&impact)["app"].1);
    assert!(!reasons(&impact)["other"].1);
    project.remove_component("lib").unwrap();
    let branch = "main".parse().unwrap();
    let next = project
        .prepare_snapshot(&branch, Some(target.id), &BTreeMap::new())
        .unwrap();
    project.resume_snapshot(next.operation).unwrap();
    let fallback = project
        .pipeline_impact(
            &target_selector,
            &base_selector,
            "app",
            &"pipeline.toml".parse().unwrap(),
        )
        .unwrap();
    assert_eq!(fallback.fallback, Some("Project composition changed"));
    assert!(fallback.full && fallback.tasks.iter().all(|t| t.selected));
}
