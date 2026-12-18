use ravel::{repository::Repository, selector::Revision};
use serde_json::Value;
use std::{fs, path::Path, process::Command};

fn cli(root: &Path, args: &[&str], success: bool) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--json")
        .arg("--at")
        .arg(root)
        .args(args)
        .output()
        .unwrap();
    assert_eq!(
        out.status.success(),
        success,
        "{args:?} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(if success { &out.stdout } else { &out.stderr }).unwrap()
}

#[test]
fn tags_and_show_share_verified_resolution_and_never_move_an_existing_tag() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    cli(root, &["init"], true);
    let commit = |message| {
        cli(
            root,
            &[
                "commit",
                "--author-name",
                "Author",
                "--author-email",
                "a@example.test",
                "-m",
                message,
            ],
            true,
        )
    };
    fs::write(root.join("file"), b"first\n").unwrap();
    cli(root, &["add", "file"], true);
    let first = commit("first");
    let first = first["commit"].as_str().unwrap();
    let light = cli(root, &["tag", "v1"], true);
    assert_eq!(light["tags"][0]["object"], first);
    assert!(light["tags"][0]["annotation"].is_null());
    fs::write(root.join("file"), b"second\n").unwrap();
    cli(root, &["add", "file"], true);
    let second = commit("second");
    let second = second["commit"].as_str().unwrap();
    let annotated = cli(
        root,
        &[
            "tag",
            "v2",
            "-m",
            "release notes",
            "--author-name",
            "Tagger",
            "--author-email",
            "tag@example.test",
        ],
        true,
    );
    assert_eq!(annotated["tags"][0]["target"], second);
    assert_ne!(annotated["tags"][0]["object"], second);
    assert_eq!(
        annotated["tags"][0]["annotation"]["tagger"]["name"],
        "Tagger"
    );
    assert_eq!(
        cli(root, &["tag", "v1", "--target", "main"], false)["code"],
        "TAG"
    );
    let listed = cli(root, &["tag"], true);
    assert_eq!(listed["tags"][0]["name"], "v1");
    assert_eq!(listed["tags"][0]["target"], first);
    assert_eq!(listed["tags"][1]["name"], "v2");
    let shown = cli(root, &["show", "tag:v2", "--stat"], true);
    assert_eq!(shown["id"], second);
    assert_eq!(shown["parents"][0], first);
    assert_eq!(shown["message"], "second");
    assert_eq!(shown["tag"]["annotation"]["message"], "release notes");
    assert_eq!(shown["paths"][0]["text"]["inserted"], 1);
    assert_eq!(shown["paths"][0]["text"]["deleted"], 1);
    let first_shown = cli(root, &["show", "tag:v1", "--stat"], true);
    assert_eq!(first_shown["paths"][0]["kind"], "add");
    assert_eq!(cli(root, &["show"], true)["id"], second);
    assert_eq!(
        cli(
            root,
            &["diff", "--from", "tag:v1", "--to", "tag:v2", "--stat"],
            true
        )["paths"],
        shown["paths"]
    );
}

#[test]
fn invalid_tag_or_commit_inputs_do_not_publish_refs() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let repo = Repository::initialize(root).unwrap();
    let blob = repo.pool().put_blob(&b"not a commit"[..], 12).unwrap();
    assert!(
        repo.create_tag(&"invalid".parse().unwrap(), blob, None)
            .is_err()
    );
    assert!(repo.tags().unwrap().is_empty());
    assert!(repo.inspect_revision(&Revision::Commit(blob)).is_err());
    assert!(
        repo.inspect_revision(&"tag:invalid".parse().unwrap())
            .is_err()
    );
    assert!("commit:abcd".parse::<Revision>().is_err());
    assert!("tag:../escape".parse::<Revision>().is_err());
}
