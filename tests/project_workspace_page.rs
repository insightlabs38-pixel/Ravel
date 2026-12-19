use ravel::{
    format::Identity,
    project::{ComponentSpec, Project},
    repository::Repository,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::Path,
    process::{Command, Output},
};

fn list(project: &Path, flags: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--json")
        .arg("--at")
        .arg(project)
        .args(["project", "workspace", "list"])
        .args(flags)
        .output()
        .unwrap()
}

fn page(project: &Path, flags: &[&str]) -> Value {
    let out = list(project, flags);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn bounded_workspace_pages_seek_past_a_closed_case_folded_name() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let src = root.join("source");
    let destination = root.join("project");
    fs::create_dir(&src).unwrap();
    fs::create_dir(&destination).unwrap();
    let repo = Repository::initialize(&src).unwrap();
    let project = Project::initialize(&destination, "page-fixture").unwrap();
    assert_eq!(page(&destination, &[]), json!({"schema":1,"workspaces":[]}));
    assert_eq!(
        page(&destination, &["--limit", "3"]),
        json!({"schema":1,"workspaces":[],"next_after":null})
    );
    fs::write(src.join("fixture"), b"material").unwrap();
    repo.stage_files(vec!["fixture".parse().unwrap()]).unwrap();
    let branch = "main".parse().unwrap();
    repo.commit_staged(
        &branch,
        Identity {
            name: b"Fixture".to_vec(),
            email: b"fixture@example.test".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        },
        b"for a published workspace pin".to_vec(),
    )
    .unwrap();
    project
        .add_component(
            &repo,
            ComponentSpec {
                name: "app".into(),
                mount: "app".into(),
                role: "source".into(),
                requires: Vec::new(),
            },
        )
        .unwrap();
    let pending = project
        .prepare_snapshot(&branch, None, &BTreeMap::new())
        .unwrap();
    let pin = project.resume_snapshot(pending.operation).unwrap().id;
    let from = "main".parse().unwrap();
    for name in ["ZZZ", "a-starter", "b-active"] {
        project.create_workspace(name, &from).unwrap();
    }
    let active = project.select_workspace("B-ACTIVE").unwrap();
    let db = destination.join(".ravel-project/state.sqlite");
    let mut connection = rusqlite::Connection::open(db).unwrap();
    connection.execute_batch("PRAGMA foreign_keys=ON").unwrap();
    let tx = connection.transaction().unwrap();
    for i in (0..1200).rev() {
        let name = format!("{}-{i:04}", if i % 2 == 0 { "B" } else { "m" });
        assert_eq!(
            tx.execute(
                "INSERT INTO project_workspaces
             SELECT ?1,?2,snapshot FROM project_workspaces WHERE name='a-starter'",
                rusqlite::params![uuid::Uuid::from_u128(i + 1).to_string(), name],
            )
            .unwrap(),
            1
        );
    }
    tx.commit().unwrap();
    drop(connection);

    let first = page(&destination, &["--limit", "603"]);
    let first_rows = first["workspaces"].as_array().unwrap();
    assert_eq!(first_rows.len(), 603);
    assert_eq!(first_rows[0]["name"], "a-starter");
    assert_eq!(
        first_rows[601],
        json!({
            "name": "b-active", "active":true, "snapshot":pin.to_string(), "id":active.id,
        })
    );
    assert_eq!(first["next_after"], "m-0001");
    project.close_workspace("m-0001").unwrap();
    let second = page(&destination, &["--limit", "700", "--after", "M-0001"]);
    let second_rows = second["workspaces"].as_array().unwrap();
    assert_eq!(second_rows.len(), 600);
    assert_eq!(second_rows[0]["name"], "m-0003");
    assert_eq!(second_rows.last().unwrap()["name"], "ZZZ");
    assert!(second["next_after"].is_null());
    let names: Vec<_> = first_rows
        .iter()
        .chain(second_rows)
        .map(|r| {
            assert_eq!(r["snapshot"], pin.to_string());
            r["name"].as_str().unwrap().to_ascii_lowercase()
        })
        .collect();
    assert!(names.windows(2).all(|w| w[0] < w[1]));
    assert_eq!(
        page(&destination, &["--limit", "1", "--after", "zzz"]),
        json!({
            "schema":1, "workspaces":[], "next_after":null
        })
    );
    assert!(page(&destination, &["--limit", "1", "--after", "m-1199"])["next_after"].is_null());
    for flags in [
        vec![],
        vec!["--limit", "1001"],
        vec!["--limit", "0"],
        vec!["--limit", "1", "--after", "outside/slash"],
        vec!["--after", "zzz"],
    ] {
        let error = list(&destination, &flags);
        assert!(
            !error.status.success() && error.stdout.is_empty(),
            "{flags:?}"
        );
    }
}
