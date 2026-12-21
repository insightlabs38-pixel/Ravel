use serde_json::Value;
use std::{fs, path::Path, process::Command};

fn call(root: &Path, args: &[&str], success: bool) -> std::process::Output {
    let output = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--json")
        .arg("--at")
        .arg(root)
        .args(args)
        .output()
        .unwrap();
    assert_eq!(
        output.status.success(),
        success,
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn json(root: &Path, args: &[&str]) -> Value {
    serde_json::from_slice(&call(root, args, true).stdout).unwrap()
}

fn commit(root: &Path, message: &str) -> String {
    json(
        root,
        &[
            "commit",
            "--author-name",
            "A",
            "--author-email",
            "a@example.test",
            "-m",
            message,
        ],
    )["commit"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn cli_diff_separates_worktree_index_and_exact_revisions() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    json(root, &["init"]);
    fs::write(root.join("file"), b"keep\nbase\n").unwrap();
    fs::write(root.join("rename-from"), b"unique\n").unwrap();
    fs::write(root.join("binary"), b"\0a").unwrap();
    json(root, &["add", "file", "rename-from", "binary"]);
    let first = commit(root, "first");
    json(root, &["branch", "baseline"]);
    fs::write(root.join("file"), b"keep\nstaged\n").unwrap();
    fs::rename(root.join("rename-from"), root.join("rename-to")).unwrap();
    fs::write(root.join("binary"), b"\0b").unwrap();
    json(root, &["rm", "--cached", "rename-from"]);
    json(root, &["add", "file", "rename-to", "binary"]);
    fs::write(root.join("file"), b"keep\nworking\n").unwrap();
    fs::write(root.join("untracked"), b"untracked").unwrap();

    let working = json(root, &["diff"]);
    assert_eq!(working["paths"].as_array().unwrap().len(), 1);
    let f = &working["paths"][0];
    assert_eq!(f["path"], "file");
    assert_eq!(f["text"]["edits"][0]["text"], "staged\n");
    assert_eq!(f["text"]["edits"][1]["text"], "working\n");
    assert_eq!(f["text"]["edits"][0]["line"], 2);
    assert_eq!(f["text"]["edits"][1]["line"], 2);

    let staged = json(root, &["diff", "--staged"]);
    assert_eq!(staged["paths"].as_array().unwrap().len(), 3);
    assert_eq!(staged["paths"][0]["text"]["kind"], "binary");
    assert!(staged["paths"][0]["text"]["inserted"].is_null());
    assert_eq!(staged["paths"][1]["text"]["edits"][0]["text"], "base\n");
    assert_eq!(staged["paths"][1]["text"]["edits"][1]["text"], "staged\n");
    assert_eq!(staged["paths"][2]["kind"], "rename");
    assert_eq!(staged["paths"][2]["prior_path"], "rename-from");
    assert_eq!(staged["paths"][2]["path"], "rename-to");
    let second = commit(root, "second");
    assert_eq!(
        json(
            root,
            &[
                "diff",
                "--from",
                "baseline",
                "--to",
                &format!("commit:{second}")
            ]
        ),
        staged
    );
    assert_eq!(
        json(root, &["diff", "--from", &first, "--to", "branch:main"]),
        staged
    );
    let stat = json(root, &["diff", "--stat", "--from", &first, "--to", &second]);
    assert_eq!(stat["paths"][1]["text"]["inserted"], 1);
    assert_eq!(stat["paths"][1]["text"]["deleted"], 1);
    assert!(
        stat["paths"][1]["text"]["edits"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        json(
            root,
            &["diff", "--name-only", "--from", &first, "--to", &second]
        ),
        serde_json::json!({"schema":1,"paths":["binary","file","rename-from","rename-to"],"payload_verified":false}),
    );
    call(root, &["diff", "--name-only"], false);
    call(
        root,
        &[
            "diff",
            "--name-only",
            "--stat",
            "--from",
            &first,
            "--to",
            &second,
        ],
        false,
    );
    call(root, &["diff", "--from", "main"], false);
    call(
        root,
        &["diff", "--staged", "--from", "main", "--to", "baseline"],
        false,
    );
    assert_eq!(fs::read(root.join("file")).unwrap(), b"keep\nworking\n");
}

#[cfg(unix)]
#[test]
fn worktree_diff_refuses_to_follow_a_tracked_path_replaced_with_a_symlink() {
    let temp = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let root = temp.path();
    json(root, &["init"]);
    fs::write(root.join("file"), b"tracked\n").unwrap();
    json(root, &["add", "file"]);
    commit(root, "first");
    fs::remove_file(root.join("file")).unwrap();
    fs::write(outside.path().join("file"), b"keep private\n").unwrap();
    std::os::unix::fs::symlink(outside.path().join("file"), root.join("file")).unwrap();
    let value = json(root, &["diff"]);
    assert_eq!(value["paths"][0]["kind"], "incompatible");
    assert!(value["paths"][0]["text"].is_null());
    assert!(!value.to_string().contains("keep private"));
}

#[test]
fn identical_content_does_not_turn_ambiguous_moves_into_renames() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    json(root, &["init"]);
    for path in ["a", "b"] {
        fs::write(root.join(path), b"same\n").unwrap();
    }
    json(root, &["add", "a", "b"]);
    commit(root, "first");
    json(root, &["rm", "--cached", "a", "b"]);
    fs::write(root.join("c"), b"same\n").unwrap();
    json(root, &["add", "c"]);
    let value = json(root, &["diff", "--staged"]);
    let kinds: Vec<_> = value["paths"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["delete", "delete", "add"]);
}

#[test]
fn exact_diff_reports_sparse_edits_across_a_large_file_without_reading_dirty_bytes() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    json(root, &["init"]);
    let mut lines: Vec<_> = (0..6000).map(|n| format!("row-{n:05}\n")).collect();
    fs::write(root.join("large"), lines.concat()).unwrap();
    json(root, &["add", "large"]);
    let before = commit(root, "before large file");
    lines[50] = "first exact edit\n".into();
    lines[5600] = "last exact edit\n".into();
    fs::write(root.join("large"), lines.concat()).unwrap();
    json(root, &["add", "large"]);
    let after = commit(root, "two sparse edits");
    fs::write(root.join("large"), b"dirty and unrelated\n").unwrap();

    let first = json(root, &["diff", "--from", &before, "--to", &after]);
    let patch = &first["paths"][0]["text"];
    assert_eq!(patch["kind"], "text");
    assert_eq!(patch["inserted"], 2);
    assert_eq!(patch["deleted"], 2);
    assert_eq!(patch["edits_omitted"], false);
    assert_eq!(
        patch["edits"],
        serde_json::json!([
            {"kind":"remove","line":51,"text":"row-00050\n"},
            {"kind":"add","line":51,"text":"first exact edit\n"},
            {"kind":"remove","line":5601,"text":"row-05600\n"},
            {"kind":"add","line":5601,"text":"last exact edit\n"}
        ])
    );
    let stat = json(root, &["diff", "--stat", "--from", &before, "--to", &after]);
    assert_eq!(stat["paths"][0]["text"]["inserted"], 2);
    assert_eq!(stat["paths"][0]["text"]["deleted"], 2);
    assert_eq!(stat["paths"][0]["text"]["edits"], serde_json::json!([]));
    assert_eq!(
        fs::read(root.join("large")).unwrap(),
        b"dirty and unrelated\n"
    );
}

#[test]
fn revision_diff_prunes_a_nested_unchanged_tree_and_keeps_global_renames() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    json(root, &["init"]);
    for name in ["left", "right", "stable"] {
        fs::create_dir_all(root.join("top").join(name)).unwrap();
    }
    fs::write(root.join("top/left/original"), b"same exact content").unwrap();
    fs::write(root.join("top/right/changed"), b"before").unwrap();
    fs::write(root.join("top/stable/untouched"), b"unchanged").unwrap();
    json(
        root,
        &[
            "add",
            "top/left/original",
            "top/right/changed",
            "top/stable/untouched",
        ],
    );
    let old = commit(root, "old");
    fs::rename(root.join("top/left/original"), root.join("top/right/new")).unwrap();
    fs::write(root.join("top/right/changed"), b"after").unwrap();
    json(root, &["rm", "--cached", "top/left/original"]);
    json(root, &["add", "top/right/new", "top/right/changed"]);
    let new = commit(root, "new");
    let rows = json(root, &["diff", "--from", &old, "--to", &new]);
    let rows = rows["paths"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    let rename = rows.iter().find(|row| row["kind"] == "rename").unwrap();
    assert_eq!(rename["prior_path"], "top/left/original");
    assert_eq!(rename["path"], "top/right/new");
    assert!(
        rows.iter()
            .any(|row| row["kind"] == "modify" && row["path"] == "top/right/changed")
    );
    assert_eq!(
        json(root, &["diff", "--from", &old, "--to", &old])["paths"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
}

#[test]
fn name_only_diff_verifies_changed_tree_metadata_without_claiming_blob_health() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    json(root, &["init"]);
    fs::write(root.join("file"), b"one").unwrap();
    json(root, &["add", "file"]);
    let first = commit(root, "one");
    fs::write(root.join("file"), b"two").unwrap();
    json(root, &["add", "file"]);
    let second = commit(root, "two");
    let pool = root.join(".ravel/pool/objects");
    let id = ravel::object::blob_id(b"two").to_string();
    fs::remove_file(pool.join(&id[..2]).join(&id[2..])).unwrap();
    assert_eq!(
        json(
            root,
            &["diff", "--name-only", "--from", &first, "--to", &second]
        )["paths"],
        serde_json::json!(["file"]),
    );
    call(
        root,
        &["diff", "--stat", "--from", &first, "--to", &second],
        false,
    );
    let repo = ravel::repository::Repository::open(root).unwrap();
    let commit = repo.inspect_revision(&second.parse().unwrap()).unwrap();
    let tree = commit.commit.root.to_string();
    fs::remove_file(pool.join(&tree[..2]).join(&tree[2..])).unwrap();
    call(
        root,
        &["diff", "--name-only", "--from", &first, "--to", &second],
        false,
    );
}

#[test]
fn literal_name_only_scope_does_not_open_a_different_changed_tree() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    json(root, &["init"]);
    for dir in ["selected", "unavailable"] {
        fs::create_dir(root.join(dir)).unwrap();
        fs::write(root.join(dir).join("file"), b"one").unwrap();
    }
    json(root, &["add", "--recursive", "."]);
    let first = commit(root, "before");
    fs::write(root.join("selected/file"), b"two selected").unwrap();
    fs::write(root.join("unavailable/file"), b"two unavailable").unwrap();
    json(root, &["add", "--recursive", "."]);
    let second = commit(root, "after");
    let repo = ravel::repository::Repository::open(root).unwrap();
    let new = repo.inspect_revision(&second.parse().unwrap()).unwrap();
    let ravel::format::MetadataObject::Tree(entries) = repo
        .pool()
        .get_metadata(new.commit.root, ravel::format::Kind::Tree)
        .unwrap()
    else {
        panic!("expected a Tree");
    };
    let id = entries
        .iter()
        .find(|e| e.name == b"unavailable")
        .unwrap()
        .child
        .to_string();
    fs::remove_file(
        root.join(".ravel/pool/objects")
            .join(&id[..2])
            .join(&id[2..]),
    )
    .unwrap();
    let all = ["diff", "--name-only", "--from", &first, "--to", &second];
    let mut scoped = all.to_vec();
    scoped.extend(["--path", "selected"]);
    assert_eq!(
        json(root, &scoped)["paths"],
        serde_json::json!(["selected/file"])
    );
    let choices = root.join("paths.txt");
    let mut manifest = String::from("selected/file\r\n");
    for n in 0..80 {
        manifest.push_str(&format!("selected/not-present-{n}\r\n"));
    }
    fs::write(&choices, &manifest).unwrap();
    let mut from_file = all.to_vec();
    from_file.extend(["--paths-from", choices.to_str().unwrap()]);
    assert_eq!(
        json(root, &from_file)["paths"],
        serde_json::json!(["selected/file"])
    );
    let short = (manifest.len() - 1).to_string();
    from_file.extend(["--paths-byte-budget", &short]);
    call(root, &from_file, false);
    call(root, &all, false);
}

#[test]
fn literal_diff_scopes_keep_cross_directory_renames_and_global_ambiguity() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    json(root, &["init"]);
    for dir in ["src", "generated", "src-extra", "external"] {
        fs::create_dir(root.join(dir)).unwrap();
    }
    let put = |path, bytes: &[u8]| fs::write(root.join(path), bytes).unwrap();
    put("src/keep", b"before\n");
    put("src/rename", b"unique cross-directory\n");
    put("src/ambiguous", b"duplicate\n");
    put("external/ambiguous", b"duplicate\n");
    put("src-extra/no", b"do not select\n");
    json(root, &["add", "--recursive", "."]);
    let first = commit(root, "before");
    put("src/keep", b"staged\n");
    put("src-extra/no", b"outside\n");
    fs::rename(root.join("src/rename"), root.join("generated/new")).unwrap();
    fs::rename(root.join("src/ambiguous"), root.join("generated/same")).unwrap();
    fs::remove_file(root.join("external/ambiguous")).unwrap();
    json(root, &["add", "--recursive", "--include-deletions", "."]);
    put("src/keep", b"working\n");
    put("src-extra/no", b"also working, still outside\n");
    put("src/untracked", b"not a tracked diff\n");

    let full = json(root, &["diff", "--staged"]);
    let rows = full["paths"].as_array().unwrap();
    let staged_selected = json(
        root,
        &["diff", "--staged", "--path", "src", "--path", "src/keep"],
    );
    let choose = |row: &&Value| {
        ["path", "prior_path"]
            .into_iter()
            .any(|field| row[field].as_str().is_some_and(|s| s.starts_with("src/")))
    };
    assert_eq!(
        staged_selected["paths"],
        serde_json::to_value(rows.iter().filter(choose).collect::<Vec<_>>()).unwrap()
    );
    assert_eq!(
        staged_selected["paths"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| (&r["path"], &r["kind"]))
            .collect::<Vec<_>>(),
        vec![
            (&Value::from("generated/new"), &Value::from("rename")),
            (&Value::from("src/ambiguous"), &Value::from("delete")),
            (&Value::from("src/keep"), &Value::from("modify")),
        ]
    );
    let working = json(root, &["diff", "--path", "src"]);
    assert_eq!(working["paths"].as_array().unwrap().len(), 1);
    assert_eq!(working["paths"][0]["text"]["edits"][1]["text"], "working\n");
    assert_eq!(
        json(root, &["diff", "--path", "not-found"])["paths"],
        serde_json::json!([])
    );
    let second = commit(root, "after");
    assert_eq!(
        json(
            root,
            &["diff", "--from", &first, "--to", &second, "--path", "src"]
        ),
        staged_selected
    );
    assert_eq!(
        json(
            root,
            &[
                "diff",
                "--name-only",
                "--from",
                &first,
                "--to",
                &second,
                "--path",
                "src"
            ]
        ),
        serde_json::json!({"schema":1,"paths":["src/ambiguous","src/keep","src/rename"],"payload_verified":false})
    );
    assert_eq!(
        json(
            root,
            &[
                "diff",
                "--stat",
                "--from",
                &first,
                "--to",
                &second,
                "--path",
                "generated/new"
            ]
        )["paths"][0],
        staged_selected["paths"][0]
    );
    let mut excessive = vec!["diff"];
    for _ in 0..33 {
        excessive.extend(["--path", "src"]);
    }
    call(root, &excessive, false);
}
