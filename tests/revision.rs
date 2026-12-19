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
    let exact = cli(root, &["tag", "--show", "v2"], true);
    assert_eq!(exact, annotated);
    assert_eq!(
        cli(root, &["tag", "--show", "missing"], false)["code"],
        "TAG"
    );
    let out = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(root)
        .args(["tag", "--show", "v2"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let human = String::from_utf8(out.stdout).unwrap();
    assert!(human.contains(annotated["tags"][0]["object"].as_str().unwrap()));
    assert!(human.contains("release notes"));
    assert!(human.contains("Tagger <tag@example.test>"));
    assert_eq!(
        cli(root, &["branch", "maintenance", "--from", "tag:v1"], true)["tip"],
        first
    );
    assert_eq!(
        cli(root, &["branch", "release", "--from", "tag:v2"], true)["tip"],
        second
    );
    assert_eq!(
        cli(
            root,
            &["branch", "old", "--from", &format!("commit:{first}")],
            true
        )["tip"],
        first
    );
    assert_eq!(
        cli(root, &["branch", "current", "--from", "@"], true)["tip"],
        second
    );
    let hex_branch = "a".repeat(64);
    cli(root, &["branch", &hex_branch], true);
    assert_eq!(
        cli(
            root,
            &["branch", "legacy-source", "--from", &hex_branch],
            true
        )["tip"],
        second
    );
    assert_eq!(
        cli(root, &["branch", "missing", "--from", "tag:missing"], false)["code"],
        "BRANCH"
    );
    assert_eq!(
        cli(root, &["branch", "maintenance", "--from", "tag:v2"], false)["code"],
        "BRANCH"
    );
    assert_eq!(cli(root, &["show"], true)["id"], second);
    assert_eq!(fs::read(root.join("file")).unwrap(), b"second\n");
    assert_eq!(cli(root, &["show", "maintenance"], true)["id"], first);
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

#[test]
fn tag_pages_seek_exact_names_without_reading_unselected_targets() {
    use rusqlite::{Connection, params};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    cli(root, &["init"], true);
    fs::write(root.join("file"), b"content").unwrap();
    cli(root, &["add", "file"], true);
    let commit = cli(
        root,
        &[
            "commit",
            "--author-name",
            "Author",
            "--author-email",
            "a@example.test",
            "-m",
            "original",
        ],
        true,
    );
    let raw_id = |id: &str| {
        id.as_bytes()
            .chunks_exact(2)
            .map(|bytes| u8::from_str_radix(std::str::from_utf8(bytes).unwrap(), 16).unwrap())
            .collect::<Vec<_>>()
    };
    let id = raw_id(commit["commit"].as_str().unwrap());
    let repo = Repository::open(root).unwrap();
    let db_path = root.join(".ravel/state.sqlite");
    let mut db = Connection::open(&db_path).unwrap();
    let txn = db.transaction().unwrap();
    // Bulk fixture: real verified native commit, with mixed tag forms covered by
    // the CLI fixture above. Enough additional valid tag rows to
    // force more than one bounded page. No invalid targets in the main walk.
    let names: Vec<_> = ["A/start".to_owned(), "a/start".to_owned()]
        .into_iter()
        .chain((0..1025).map(|i| format!("release/{i:04}")))
        .collect();
    for name in &names {
        txn.execute(
            "INSERT INTO refs(namespace,name,object_id) VALUES('tag',?1,?2)",
            params![name, id.as_slice()],
        )
        .unwrap();
    }
    txn.commit().unwrap();

    let full = cli(root, &["tag"], true);
    assert_eq!(full.as_object().unwrap().len(), 2);
    let full = full["tags"].as_array().unwrap();
    assert_eq!(full.len(), names.len());
    assert!(
        full.iter()
            .zip(&names)
            .all(|(row, name)| row["name"] == name.as_str())
    );
    let first = cli(root, &["tag", "--limit", "1000"], true);
    let cursor = first["next_after"].as_str().unwrap();
    assert_eq!(cursor, names[999]);
    let last = cli(root, &["tag", "--limit", "1000", "--after", cursor], true);
    assert!(last["next_after"].is_null());
    assert_eq!(&first["tags"].as_array().unwrap()[..], &full[..1000]);
    assert_eq!(&last["tags"].as_array().unwrap()[..], &full[1000..]);
    let absent_cursor = cli(
        root,
        &["tag", "--limit", "1", "--after", "release/1023.5"],
        true,
    );
    assert_eq!(absent_cursor["tags"][0]["name"], "release/1024");
    assert!(absent_cursor["next_after"].is_null());
    let end = cli(
        root,
        &["tag", "--limit", "1", "--after", "release/zzzz"],
        true,
    );
    assert_eq!(end["tags"].as_array().unwrap().len(), 0);
    assert!(end["next_after"].is_null());
    assert!(repo.tag_page(None, 0).is_err());
    assert!(repo.tag_page(None, 1001).is_err());

    let bad = repo.pool().put_blob(&b"wrong"[..], 5).unwrap();
    db.execute(
        "UPDATE refs SET object_id=?1 WHERE namespace='tag' AND name='a/start'",
        [raw_id(&bad.to_string())],
    )
    .unwrap();
    // A lookahead is only an existence probe. A corrupt object on the next
    // page does not block this page, but cannot be emitted when selected.
    let before = cli(root, &["tag", "--limit", "1"], true);
    assert_eq!(before["next_after"], "A/start");
    assert_eq!(
        cli(root, &["tag", "--limit", "1", "--after", "A/start"], false)["code"],
        "TAG"
    );
    assert_eq!(cli(root, &["tag"], false)["code"], "TAG");
    assert_eq!(
        cli(root, &["tag", "--show", "a/start"], false)["code"],
        "TAG"
    );
    let later = cli(root, &["tag", "--limit", "1", "--after", "a/start"], true);
    assert_eq!(later["tags"][0]["name"], "release/0000");
    assert_eq!(
        cli(root, &["tag", "--show", "release/1024"], true)["tags"][0],
        full[1026]
    );
    let retained: i64 = db
        .query_row(
            "SELECT count(*) FROM refs WHERE namespace='tag'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(retained as usize, names.len());
}

#[test]
fn tag_page_can_resume_at_annotation_byte_bound() {
    use ravel::{format::Identity, object::ObjectId};
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    cli(root, &["init"], true);
    fs::write(root.join("file"), b"content").unwrap();
    cli(root, &["add", "file"], true);
    let committed = cli(
        root,
        &[
            "commit",
            "--author-name",
            "Author",
            "--author-email",
            "a@example.test",
            "-m",
            "original",
        ],
        true,
    );
    let commit: ObjectId = committed["commit"].as_str().unwrap().parse().unwrap();
    let repo = Repository::open(root).unwrap();
    let who = Identity {
        name: b"Tagger".to_vec(),
        email: b"tag@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let mut ids = Vec::new();
    for name in ["one", "three", "two"] {
        let record = repo
            .create_tag(
                &name.parse().unwrap(),
                commit,
                Some((who.clone(), vec![b'x'; 11 << 20])),
            )
            .unwrap();
        ids.push(record.id);
    }
    assert!(repo.tags().is_err());
    let page = repo.tag_page(None, 1000).unwrap();
    assert_eq!(
        page.tags.iter().map(|tag| tag.id).collect::<Vec<_>>(),
        ids[..2]
    );
    assert_eq!(page.next_after.as_ref().unwrap().as_str(), "three");
    let tail = repo.tag_page(page.next_after.as_ref(), 1000).unwrap();
    assert_eq!(tail.tags.len(), 1);
    assert_eq!(tail.tags[0].id, ids[2]);
    assert_eq!(tail.tags[0].target, commit);
    assert_eq!(
        tail.tags[0].annotation.as_ref().unwrap().message.len(),
        11 << 20
    );
    assert!(tail.next_after.is_none());
}
