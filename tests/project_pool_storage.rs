use ravel::{
    format::Identity,
    project::{ComponentSpec, Project},
    repository::Repository,
    shared_pool::SharedPool,
};
use serde_json::Value;
use std::{collections::BTreeMap, fs, path::Path, process::Command};

fn dir(root: &Path, name: &str) -> std::path::PathBuf {
    let path = root.join(name);
    fs::create_dir(&path).unwrap();
    path
}

fn observe(root: &Path, extra: &[&str]) -> Value {
    let done = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .args(["--json", "--at"])
        .arg(root)
        .args(["project", "doctor", "--storage"])
        .args(extra)
        .output()
        .unwrap();
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    serde_json::from_slice(&done.stdout).unwrap()
}

#[test]
fn project_storage_reports_each_physical_pool_once_and_an_unavailable_owner_explicitly() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let pool = SharedPool::initialize(&root.join("shared")).unwrap();
    let app = Repository::initialize_shared(&dir(root, "app"), &pool).unwrap();
    let lib = Repository::initialize_shared(&dir(root, "lib"), &pool).unwrap();
    let unrelated = Repository::initialize_shared(&dir(root, "unrelated"), &pool).unwrap();
    let config = Repository::initialize(&dir(root, "config")).unwrap();
    let project_path = dir(root, "product");
    let project = Project::initialize(&project_path, "physical-storage").unwrap();
    let who = Identity {
        name: b"Fixture".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let branch = "main".parse().unwrap();
    for (name, repo) in [
        ("app", &app),
        ("lib", &lib),
        ("config", &config),
        ("unrelated", &unrelated),
    ] {
        fs::write(
            repo.info().root.join("file"),
            format!("exact fixture {name}"),
        )
        .unwrap();
        repo.stage_files(vec!["file".parse().unwrap()]).unwrap();
        repo.commit_staged(&branch, who.clone(), name.as_bytes().to_vec())
            .unwrap();
        if name != "unrelated" {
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
    }
    let pending = project
        .prepare_snapshot(&branch, None, &BTreeMap::new())
        .unwrap();
    let snapshot = project.resume_snapshot(pending.operation).unwrap();
    let expected_shared =
        serde_json::to_value(app.pool().observe_bound_storage().unwrap()).unwrap();
    let expected_private =
        serde_json::to_value(config.pool().observe_bound_storage().unwrap()).unwrap();
    let first = observe(&project_path, &[]);
    let report = &first["storage"];
    assert_eq!(report["snapshot"], snapshot.id.to_string());
    assert_eq!(report["scope"], "published_snapshot_bound_pools");
    assert_eq!(report["advisory"], true);
    assert_eq!(report["complete"], true);
    assert_eq!(report["unavailable"], serde_json::json!([]));
    let pools = report["pools"].as_array().unwrap();
    assert_eq!(pools.len(), 2);
    assert_eq!(pools[0]["pool"], app.info().pool_id.to_string());
    assert_eq!(pools[0]["components"].as_array().unwrap().len(), 2);
    assert_eq!(pools[0]["components"][0]["name"], "app");
    assert_eq!(pools[0]["components"][1]["name"], "lib");
    assert_eq!(pools[0]["storage"], expected_shared);
    assert_eq!(pools[1]["components"][0]["name"], "config");
    assert_eq!(pools[1]["storage"], expected_private);
    assert_eq!(observe(&project_path, &[&snapshot.id.to_string()]), first);
    assert_eq!(project.snapshot_ref(&branch).unwrap(), Some(snapshot.id));

    let config_root = config.info().root.clone();
    let config_id = config.info().id;
    drop(config);
    fs::rename(config_root, root.join("config-offline")).unwrap();
    let next = observe(&project_path, &[]);
    let partial = &next["storage"];
    assert_eq!(partial["complete"], false);
    assert_eq!(partial["pools"].as_array().unwrap().len(), 1);
    assert_eq!(partial["pools"][0], pools[0]);
    assert_eq!(
        partial["unavailable"][0]["component"]["repository"],
        config_id.to_string()
    );
    assert_eq!(partial["unavailable"][0]["component"]["name"], "config");
    assert_eq!(project.snapshot_ref(&branch).unwrap(), Some(snapshot.id));
}

#[test]
fn independently_bound_copies_with_the_same_pool_identity_are_distinct_observations() {
    fn copy_closed(source: &Path, dest: &Path) {
        fs::create_dir(dest).unwrap();
        for item in fs::read_dir(source).unwrap() {
            let item = item.unwrap();
            let from = item.path();
            let to = dest.join(item.file_name());
            if item.file_type().unwrap().is_dir() {
                copy_closed(&from, &to);
            } else {
                fs::copy(from, to).unwrap();
            }
        }
    }

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let original = SharedPool::initialize(&root.join("original")).unwrap();
    let replica_path = root.join("replica");
    copy_closed(original.root(), &replica_path);
    let replica = SharedPool::open(&replica_path).unwrap();
    assert_eq!(original.id(), replica.id());
    let product = dir(root, "product");
    let project = Project::initialize(&product, "two-observed-physical-copies").unwrap();
    let branch = "main".parse().unwrap();
    let author = Identity {
        name: b"Fixture".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let mut reports = Vec::new();
    for (name, pool) in [("original-owner", &original), ("replica-owner", &replica)] {
        let member = Repository::initialize_shared(&dir(root, name), pool).unwrap();
        fs::write(member.info().root.join("file"), name.as_bytes()).unwrap();
        member.stage_files(vec!["file".parse().unwrap()]).unwrap();
        member
            .commit_staged(&branch, author.clone(), b"fixture".to_vec())
            .unwrap();
        project
            .add_component(
                &member,
                ComponentSpec {
                    name: name.into(),
                    mount: name.into(),
                    role: "source".into(),
                    requires: vec![],
                },
            )
            .unwrap();
        reports.push(serde_json::to_value(member.pool().observe_bound_storage().unwrap()).unwrap());
    }
    let pending = project
        .prepare_snapshot(&branch, None, &BTreeMap::new())
        .unwrap();
    project.resume_snapshot(pending.operation).unwrap();
    let view = observe(&product, &[]);
    assert_eq!(view["storage"]["complete"], true);
    let pools = view["storage"]["pools"].as_array().unwrap();
    assert_eq!(pools.len(), 2);
    for ((report, row), name) in reports
        .iter()
        .zip(pools)
        .zip(["original-owner", "replica-owner"])
    {
        assert_eq!(row["pool"], original.id().to_string());
        assert_eq!(row["components"].as_array().unwrap().len(), 1);
        assert_eq!(row["components"][0]["name"], name);
        assert_eq!(&row["storage"], report);
    }
}
