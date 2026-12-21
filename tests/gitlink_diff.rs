use ravel::{
    format::{Commit, Identity, MetadataObject, Mode, TreeEntry},
    object::ObjectId,
    repository::Repository,
};
use serde_json::Value;
use std::process::Command;

fn commit(
    repo: &Repository,
    entries: &[(&str, Mode, ObjectId)],
    parent: Option<ObjectId>,
) -> ObjectId {
    let mut entries = entries
        .iter()
        .map(|(name, mode, child)| TreeEntry {
            name: name.as_bytes().to_vec(),
            mode: *mode,
            child: *child,
        })
        .collect::<Vec<_>>();
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    let root = repo
        .pool()
        .put_metadata(&MetadataObject::Tree(entries))
        .unwrap();
    let author = Identity {
        name: b"Fixture".to_vec(),
        email: b"test@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    repo.pool()
        .put_metadata(&MetadataObject::Commit(Commit {
            root,
            parents: parent.into_iter().collect(),
            author: author.clone(),
            committer: author,
            message: b"typed diff fixture".to_vec(),
            git_witness: None,
        }))
        .unwrap()
}

#[test]
fn committed_diff_reports_typed_gitlink_add_remove_repin_move_and_mode_change() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let repo = Repository::initialize(home).unwrap();
    let blob = |body: &[u8]| repo.pool().put_blob(body, body.len() as u64).unwrap();
    let old = blob(&[1; 20]);
    let new = blob(&[2; 20]);
    let moved = blob(&[3; 32]);
    let deleted = blob(&[4; 32]);
    let added = blob(&[5; 20]);
    let before = commit(
        &repo,
        &[
            ("previous", Mode::Gitlink, moved),
            ("gone", Mode::Gitlink, deleted),
            ("pin", Mode::Gitlink, old),
            ("mode", Mode::Gitlink, old),
            ("notes", Mode::File, blob(b"ordinary before\n")),
        ],
        None,
    );
    let after = commit(
        &repo,
        &[
            ("moved", Mode::Gitlink, moved),
            ("added", Mode::Gitlink, added),
            ("pin", Mode::Gitlink, new),
            ("mode", Mode::File, old),
            ("notes", Mode::File, blob(b"ordinary after\n")),
        ],
        Some(before),
    );
    repo.compare_and_set_branch(&"before".parse().unwrap(), None, before)
        .unwrap();
    repo.compare_and_set_branch(&"after".parse().unwrap(), None, after)
        .unwrap();

    let raw = |json, extra: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ravel"));
        command.arg("--at").arg(home);
        if json {
            command.arg("--json");
        }
        let result = command
            .args(["diff", "--from", "branch:before", "--to", "branch:after"])
            .args(extra)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        result.stdout
    };
    let report: Value = serde_json::from_slice(&raw(true, &[])).unwrap();
    let rows = report["paths"].as_array().unwrap();
    let row = |name: &str| rows.iter().find(|item| item["path"] == name).unwrap();
    let pins = |name: &str| &row(name)["gitlink"];
    assert_eq!(pins("pin")["before"]["commit"], "01".repeat(20));
    assert_eq!(pins("pin")["after"]["commit"], "02".repeat(20));
    assert_eq!(pins("pin")["after"]["algorithm"], "sha1");
    assert_eq!(row("moved")["prior_path"], "previous");
    assert_eq!(row("moved")["kind"], "rename");
    assert_eq!(pins("moved")["after"]["commit"], "03".repeat(32));
    assert_eq!(pins("moved")["before"], pins("moved")["after"]);
    assert_eq!(pins("moved")["after"]["algorithm"], "sha256");
    assert!(pins("gone")["after"].is_null());
    assert!(pins("added")["before"].is_null());
    assert!(pins("mode")["after"].is_null());
    assert!(row("pin")["text"].is_null());
    assert!(row("notes").get("gitlink").is_none());
    assert_eq!(row("notes")["text"]["inserted"], 1);

    let printed = String::from_utf8(raw(false, &["--path", "previous"])).unwrap();
    assert!(printed.contains(&format!(
        "R previous -> moved  (Gitlink sha256:{} -> sha256:{})",
        "03".repeat(32),
        "03".repeat(32)
    )));
    let names: Value =
        serde_json::from_slice(&raw(true, &["--name-only", "--path", "pin"])).unwrap();
    assert_eq!(names["paths"], serde_json::json!(["pin"]));
    assert_eq!(names["payload_verified"], false);
}
