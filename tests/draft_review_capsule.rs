use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--json")
        .arg("--at")
        .arg(root)
        .args(args)
        .output()
        .unwrap()
}

fn ok(root: &Path, args: &[&str]) -> Value {
    let out = run(root, args);
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn text<'a>(value: &'a Value, field: &str) -> &'a str {
    value[field].as_str().unwrap()
}

fn small_repo(root: &Path, name: &str, file: &str, bytes: &[u8]) -> std::path::PathBuf {
    let path = root.join(name);
    fs::create_dir(&path).unwrap();
    ok(&path, &["init"]);
    fs::write(path.join(file), bytes).unwrap();
    ok(&path, &["add", file]);
    ok(
        &path,
        &[
            "commit",
            "-m",
            "base",
            "--author-name",
            "Example",
            "--author-email",
            "example@example.test",
        ],
    );
    path
}

fn capture(root: &Path, args: &[&str]) {
    let initial = ok(
        root,
        &[
            "change",
            "create",
            "review",
            "--description",
            "selected draft",
        ],
    );
    let mut command = vec![
        "change",
        "revise",
        "review",
        "--expect",
        text(&initial["change"]["current"], "id"),
        "-m",
        "new revision",
        "--author-name",
        "Example",
        "--author-email",
        "example@example.test",
    ];
    command.extend_from_slice(args);
    ok(root, &command);
}

#[test]
fn detached_review_matches_mounted_live_rows_without_owners_or_publication() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let originals = root.join("originals");
    fs::create_dir(&originals).unwrap();
    let project = originals.join("project");
    fs::create_dir(&project).unwrap();
    let app = small_repo(&originals, "app", "old.txt", b"retain the same payload\n");
    let assets = small_repo(&originals, "assets", "sample.bin", &[0, 20, 255, 255]);
    let config = small_repo(&originals, "config", "default", b"unchanged component");
    ok(&project, &["project", "init", "capsule"]);
    for (name, local, mount) in [
        ("app", &app, "source/app"),
        ("assets", &assets, "res"),
        ("config", &config, "defaults"),
    ] {
        ok(
            &project,
            &[
                "project",
                "component",
                "add",
                name,
                "--repo",
                local.to_str().unwrap(),
                "--mount",
                mount,
            ],
        );
    }
    let published = ok(&project, &["project", "snapshot", "create"]);
    let base = text(&published["snapshot"], "id");
    fs::rename(app.join("old.txt"), app.join("new.txt")).unwrap();
    capture(&app, &["--path", "new.txt", "--remove", "old.txt"]);
    fs::write(assets.join("sample.bin"), [0, 31, 255, 239]).unwrap();
    capture(&assets, &["--path", "sample.bin"]);
    let draft = ok(
        &project,
        &[
            "project",
            "change-set",
            "create",
            "portable",
            "--description",
            "exact selected changes",
            "--base",
            base,
            "--select",
            "app=review",
            "--select",
            "assets=review",
        ],
    );
    let selected = &draft["change_set"];
    assert_eq!(selected["phase"], "draft");
    let live = ok(
        &project,
        &["project", "change-set", "diff", "portable", "--patch"],
    );
    assert_eq!(live["review"]["paths"], 2);
    let file = root.join("review.ravel");
    let command = [
        "project",
        "change-set",
        "export-review",
        "portable",
        "--into",
        file.to_str().unwrap(),
    ];
    let receipt = ok(&project, &command);
    assert_eq!(
        receipt["review_capsule"]["selection"],
        selected["selection"]
    );
    let exact = fs::read(&file).unwrap();
    assert!(!run(&project, &command).status.success());
    assert_eq!(exact, fs::read(&file).unwrap());
    assert_eq!(
        ok(&project, &["project", "snapshot", "show"])["snapshot"]["id"],
        base
    );

    let previous = ok(&app, &["change", "show", "review"]);
    fs::write(app.join("new.txt"), b"a new selected draft").unwrap();
    ok(
        &app,
        &[
            "change",
            "revise",
            "review",
            "--expect",
            text(&previous["change"]["current"], "id"),
            "--path",
            "new.txt",
            "-m",
            "second draft",
            "--author-name",
            "Example",
            "--author-email",
            "example@example.test",
        ],
    );
    ok(
        &project,
        &[
            "project",
            "change-set",
            "create",
            "next",
            "--description",
            "a second draft",
            "--base",
            base,
            "--select",
            "app=review",
            "--select",
            "assets=review",
        ],
    );
    let next = root.join("next.ravel");
    ok(
        &project,
        &[
            "project",
            "change-set",
            "export-review",
            "next",
            "--into",
            next.to_str().unwrap(),
        ],
    );
    let live_next = ok(
        &project,
        &["project", "change-set", "diff", "next", "--patch"],
    );

    fs::rename(originals, root.join("offline")).unwrap();
    let scratch = root.join("scratch");
    fs::create_dir(&scratch).unwrap();
    let read = |path: &Path| {
        run(
            root,
            &[
                "project",
                "change-set",
                "read-review",
                path.to_str().unwrap(),
                "--scratch",
                scratch.to_str().unwrap(),
                "--patch",
            ],
        )
    };
    let offline = read(&file);
    assert!(
        offline.status.success(),
        "{}",
        String::from_utf8_lossy(&offline.stderr)
    );
    let output: Value = serde_json::from_slice(&offline.stdout).unwrap();
    assert_eq!(output["scope"], "offline_draft_review");
    assert_eq!(output["review"], live["review"]);
    assert_eq!(fs::read_dir(&scratch).unwrap().count(), 0);

    let preview = root.join("proposed-tree");
    let materialize = |path: &Path| {
        run(
            root,
            &[
                "project",
                "change-set",
                "materialize-review",
                path.to_str().unwrap(),
                "--scratch",
                scratch.to_str().unwrap(),
                "--into",
                preview.to_str().unwrap(),
            ],
        )
    };
    let rendered = materialize(&file);
    assert!(
        rendered.status.success(),
        "{}",
        String::from_utf8_lossy(&rendered.stderr)
    );
    let checked: Value = serde_json::from_slice(&rendered.stdout).unwrap();
    assert_eq!(checked["scope"], "offline_draft_materialization");
    assert_eq!(checked["published"], false);
    assert_eq!(
        checked["materialization"]["selection"],
        selected["selection"]
    );
    assert_eq!(checked["materialization"]["snapshot_base"], base);
    assert_eq!(checked["materialization"]["components"], 3);
    assert_eq!(checked["materialization"]["files"], 3);
    assert_eq!(
        fs::read(preview.join("source/app/new.txt")).unwrap(),
        b"retain the same payload\n"
    );
    assert!(!preview.join("source/app/old.txt").exists());
    assert_eq!(
        fs::read(preview.join("res/sample.bin")).unwrap(),
        [0, 31, 255, 239]
    );
    assert_eq!(
        fs::read(preview.join("defaults/default")).unwrap(),
        b"unchanged component"
    );
    assert!(!preview.join(".ravel-project").exists());
    assert!(!preview.join("source/app/.ravel").exists());
    assert!(!materialize(&file).status.success());
    assert_eq!(fs::read_dir(&scratch).unwrap().count(), 0);

    let delta = root.join("next.rvdelta");
    let made = ok(
        root,
        &[
            "project",
            "change-set",
            "review-delta",
            file.to_str().unwrap(),
            next.to_str().unwrap(),
            "--into",
            delta.to_str().unwrap(),
        ],
    );
    assert!(made["review_delta"]["borrowed_bytes"].as_u64().unwrap() > 0);
    assert!(delta.metadata().unwrap().len() < next.metadata().unwrap().len());
    let expanded = root.join("expanded.ravel");
    assert!(
        !run(
            root,
            &[
                "project",
                "change-set",
                "expand-review",
                next.to_str().unwrap(),
                delta.to_str().unwrap(),
                "--into",
                expanded.to_str().unwrap()
            ]
        )
        .status
        .success()
    );
    assert!(!expanded.exists());
    let good = ok(
        root,
        &[
            "project",
            "change-set",
            "expand-review",
            file.to_str().unwrap(),
            delta.to_str().unwrap(),
            "--into",
            expanded.to_str().unwrap(),
        ],
    );
    assert_eq!(good, made);
    assert_eq!(fs::read(&expanded).unwrap(), fs::read(&next).unwrap());
    let again = read(&expanded);
    assert!(again.status.success());
    let again: Value = serde_json::from_slice(&again.stdout).unwrap();
    assert_eq!(again["review"], live_next["review"]);
    assert_eq!(fs::read_dir(&scratch).unwrap().count(), 0);
    let mut corrupted = fs::read(&delta).unwrap();
    *corrupted.last_mut().unwrap() ^= 1;
    let corrupt_delta = root.join("corrupt.rvdelta");
    fs::write(&corrupt_delta, corrupted).unwrap();
    let refused = root.join("refused.ravel");
    assert!(
        !run(
            root,
            &[
                "project",
                "change-set",
                "expand-review",
                file.to_str().unwrap(),
                corrupt_delta.to_str().unwrap(),
                "--into",
                refused.to_str().unwrap()
            ]
        )
        .status
        .success()
    );
    assert!(!refused.exists());

    let bad = root.join("invalid.ravel");
    // Reject ordinary truncation and extra input before presenting a review.
    for variant in [
        exact[..exact.len() - 1].to_owned(),
        [exact.as_slice(), &[0]].concat(),
    ] {
        fs::write(&bad, variant).unwrap();
        let failed = read(&bad);
        assert!(!failed.status.success() && failed.stdout.is_empty());
        assert_eq!(fs::read_dir(&scratch).unwrap().count(), 0);
    }

    // Both increments remain complete native archives with their own valid
    // checksums. A well-formed container with mixed-up member inputs is not
    // a valid review even after using the ordinary outer checksum.
    const MAGIC: &[u8] = b"RAVEL-DRAFT-REVIEW\x01";
    let meta_offset = MAGIC.len() + 4;
    let meta_len = u32::from_le_bytes(exact[MAGIC.len()..meta_offset].try_into().unwrap()) as usize;
    let mut meta: Value =
        serde_json::from_slice(&exact[meta_offset..meta_offset + meta_len]).unwrap();
    let base_start = meta_offset + meta_len;
    let first = base_start + meta["base_bytes"].as_u64().unwrap() as usize;
    let second = first + meta["members"][0]["bytes"].as_u64().unwrap() as usize;
    let end = second + meta["members"][1]["bytes"].as_u64().unwrap() as usize;
    assert_eq!(end + 32, exact.len());
    let amount = meta["members"][0]["bytes"].clone();
    meta["members"][0]["bytes"] = meta["members"][1]["bytes"].clone();
    meta["members"][1]["bytes"] = amount;
    let header = serde_json::to_vec(&meta).unwrap();
    let mut wrong = MAGIC.to_vec();
    wrong.extend_from_slice(&(header.len() as u32).to_le_bytes());
    wrong.extend_from_slice(&header);
    wrong.extend_from_slice(&exact[base_start..first]);
    wrong.extend_from_slice(&exact[second..end]);
    wrong.extend_from_slice(&exact[first..second]);
    let digest = blake3::hash(&wrong);
    wrong.extend_from_slice(digest.as_bytes());
    fs::write(&bad, wrong).unwrap();
    let failed = read(&bad);
    assert!(!failed.status.success() && failed.stdout.is_empty());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("exact member binding"));
    assert_eq!(fs::read_dir(&scratch).unwrap().count(), 0);
}
