use ravel::{project::Project, repository::Repository, run_store::RunStore};
use rusqlite::{Connection, params};
use std::{fs, path::Path, process::Command};
use uuid::Uuid;

fn doctor(root: &Path, project: bool) -> serde_json::Value {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ravel"));
    command.args(["--json", "--at"]).arg(root);
    if project {
        command.arg("project");
    }
    let result = command.args(["doctor", "--runtime"]).output().unwrap();
    assert!(result.status.success(), "{result:?}");
    serde_json::from_slice(&result.stdout).unwrap()
}

#[test]
fn runtime_doctor_never_initializes_an_absent_runtime_and_distinguishes_profiles() {
    let t = tempfile::tempdir().unwrap();
    let native = t.path().join("native");
    let project = t.path().join("project");
    fs::create_dir(&native).unwrap();
    fs::create_dir(&project).unwrap();
    Repository::initialize(&native).unwrap();
    let project_repo = Project::initialize(&project, "diagnosis").unwrap();
    let from = native.join(".ravel");
    let project_runtime = project.join(".ravel-project/runtime");
    assert_eq!(doctor(&native, false)["runtime"]["initialized"], false);
    assert_eq!(doctor(&project, true)["runtime"]["initialized"], false);
    assert!(!from.join("runtime").exists());
    assert!(!project_runtime.exists());

    let store = RunStore::open(&from, true).unwrap();
    store.create_deployment("standalone", 49000).unwrap();
    project_repo.rollout_init("project-pages", 49001).unwrap();
    #[cfg(all(unix, feature = "backend"))]
    {
        store.create_backend("standalone-backend", 49002).unwrap();
        project_repo
            .rollout_init_backend("project-backend", 49003)
            .unwrap();
    }
    let standalone = doctor(&native, false);
    assert_eq!(standalone["runtime"]["deployments"][0]["profile"], "static");
    assert_eq!(
        standalone["runtime"]["deployments"][0]["recorded_status"],
        "stopped"
    );
    assert_eq!(standalone["live_probe"], false);
    let coherent = doctor(&project, true);
    let deployments = coherent["runtime"]["deployments"].as_array().unwrap();
    assert!(
        deployments
            .iter()
            .any(|row| row["profile"] == "project_static")
    );
    #[cfg(all(unix, feature = "backend"))]
    {
        assert!(
            deployments
                .iter()
                .any(|row| row["profile"] == "project_backend")
        );
        assert_eq!(
            standalone["runtime"]["deployments"][1]["profile"],
            "backend"
        );
    }
}

#[test]
fn diagnosis_distinguishes_failed_pending_and_inconsistent_observations_without_repairs() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    Repository::initialize(root).unwrap();
    let store = RunStore::open(&root.join(".ravel"), true).unwrap();
    let db = Connection::open(store.root().join("state.sqlite")).unwrap();
    for (name, port) in [("failed", 49011), ("pending", 49012), ("missing", 49013)] {
        store.create_deployment(name, port).unwrap();
    }
    let run = Uuid::new_v4();
    let base = Uuid::new_v4();
    let next = Uuid::new_v4();
    let pending = Uuid::new_v4();
    let lost = Uuid::new_v4();
    let data = [9u8; 32];
    db.execute(
        "INSERT INTO runs(id,history,content,pipeline,config,definition,state) VALUES(?1,?2,?2,?2,?2,'{}','succeeded')",
        params![run.to_string(), &data[..]],
    ).unwrap();
    for (name, id) in [("failed", base), ("failed", next), ("pending", pending)] {
        db.execute(
            "INSERT INTO static_generations(id,deployment,artifact,run,task)
            VALUES(?1,?2,?3,?4,'web')",
            params![id.to_string(), name, &data[..], run.to_string()],
        )
        .unwrap();
    }
    db.execute("UPDATE deployments SET desired=?1,serving=?2,error='health rejected candidate' WHERE name='failed'",
        params![next.to_string(),base.to_string()]).unwrap();
    db.execute(
        "UPDATE deployments SET desired=?1 WHERE name='pending'",
        [pending.to_string()],
    )
    .unwrap();
    db.pragma_update(None, "foreign_keys", false).unwrap();
    db.execute(
        "UPDATE deployments SET desired=?1 WHERE name='missing'",
        [lost.to_string()],
    )
    .unwrap();
    let doctor = doctor(root, false);
    assert_eq!(doctor["runtime"]["runs"]["succeeded"], 1);
    let rows = doctor["runtime"]["deployments"].as_array().unwrap();
    assert_eq!(rows[0]["recorded_status"], "failed_with_recorded_serving");
    assert_eq!(rows[0]["desired"], next.to_string());
    assert_eq!(rows[0]["serving"], base.to_string());
    assert_eq!(rows[1]["recorded_status"], "invalid_generation");
    assert_eq!(rows[2]["recorded_status"], "reconciliation_pending");
    assert_eq!(store.deployment("missing").unwrap().desired, Some(lost));
    assert_eq!(store.deployment("failed").unwrap().serving, Some(base));
}
