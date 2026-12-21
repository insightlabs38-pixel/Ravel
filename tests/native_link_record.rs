use ravel::repository::Repository;
use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn ravel(at: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ravel"))
        .current_dir(at)
        .arg("--json")
        .args(args)
        .output()
        .unwrap()
}

fn accepted(result: Output) -> Value {
    assert!(result.status.success(), "{result:?}");
    serde_json::from_slice(&result.stdout).unwrap()
}

fn git(at: &Path, args: &[&str]) -> Vec<u8> {
    let result = Command::new("git")
        .current_dir(at)
        .args(args)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    result.stdout
}

#[test]
fn native_links_are_exact_commits_without_touching_the_active_index_or_checkout() {
    let scratch = tempfile::tempdir().unwrap();
    let at = scratch.path();
    let source = at.join("source");
    fs::create_dir_all(source.join("docs/nested")).unwrap();
    fs::write(source.join("docs/original"), "the original target").unwrap();
    fs::write(source.join("docs/nested/second"), "the second target").unwrap();
    accepted(ravel(&source, &["init"]));
    accepted(ravel(
        &source,
        &["add", "docs/original", "docs/nested/second"],
    ));
    let author = [
        "--author-name",
        "Fixture",
        "--author-email",
        "fixture@example.test",
    ];
    accepted(ravel(
        &source,
        &[&["commit", "-m", "Pin ordinary files"][..], &author].concat(),
    ));
    accepted(ravel(&source, &["branch", "review"]));

    let repo = Repository::open(&source).unwrap();
    let main = "main".parse().unwrap();
    let review = "review".parse().unwrap();
    let baseline = repo.read_branch(&main).unwrap().unwrap().to_string();
    fs::write(source.join("staged"), "an unrelated staged edit").unwrap();
    accepted(ravel(&source, &["add", "staged"]));
    fs::write(source.join("staged"), "an even newer working edit").unwrap();
    let before = accepted(ravel(&source, &["status"]));

    let record = |branch, baseline, path, target, extra: &[&str]| {
        ravel(
            &source,
            &[
                &[
                    "link-record",
                    path,
                    "--target",
                    target,
                    "--branch",
                    branch,
                    "--expect-native",
                    baseline,
                    "-m",
                    "Record a portable symbolic link",
                ][..],
                &author[..],
                extra,
            ]
            .concat(),
        )
    };
    for (branch, path, target, extra) in [
        (
            "main",
            "docs/nested/up",
            "../original",
            vec!["--expect-absent"],
        ),
        (
            "review",
            "docs/original",
            "nested/second",
            vec!["--expect-absent"],
        ),
        (
            "review",
            "docs/Original",
            "nested/second",
            vec!["--expect-absent"],
        ),
        (
            "review",
            "docs/nested/up",
            "../../missing",
            vec!["--expect-absent"],
        ),
        (
            "review",
            "docs/nested/up",
            "../../../outside",
            vec!["--expect-absent"],
        ),
        (
            "review",
            "docs/nested/up",
            "../original",
            vec!["--expect-absent", "--object-budget", "1"],
        ),
    ] {
        let failed = record(branch, &baseline, path, target, &extra);
        assert!(!failed.status.success(), "{failed:?}");
        assert_eq!(
            repo.read_branch(&review).unwrap().unwrap().to_string(),
            baseline
        );
    }

    let fresh = accepted(record(
        "review",
        &baseline,
        "docs/nested/up",
        "../original",
        &["--expect-absent"],
    ));
    let fresh = &fresh["link_record"];
    assert_eq!(fresh["resolved_target"], "docs/original");
    let first = fresh["commit"].as_str().unwrap();
    assert!(
        !record(
            "review",
            first,
            "docs/nested/indirect",
            "up",
            &["--expect-absent"]
        )
        .status
        .success()
    );
    let rebind = accepted(record(
        "review",
        first,
        "docs/nested/up",
        "second",
        &["--expect-link", fresh["link_blob"].as_str().unwrap()],
    ));
    let next = rebind["link_record"]["commit"].as_str().unwrap();
    assert_ne!(next, first);
    assert_eq!(
        rebind["link_record"]["resolved_target"],
        "docs/nested/second"
    );
    assert!(
        !record(
            "review",
            first,
            "docs/nested/up",
            "../original",
            &["--expect-absent"]
        )
        .status
        .success()
    );
    assert_eq!(
        repo.read_branch(&review).unwrap().unwrap().to_string(),
        next
    );
    assert_eq!(
        repo.read_branch(&main).unwrap().unwrap().to_string(),
        baseline
    );
    assert_eq!(accepted(ravel(&source, &["status"])), before);
    assert_eq!(
        fs::read(source.join("staged")).unwrap(),
        b"an even newer working edit"
    );
    assert!(!source.join("docs/nested/up").exists());

    let literal = at.join("literal");
    accepted(ravel(
        &source,
        &[
            "materialize",
            "review",
            "--literal-links",
            "--into",
            literal.to_str().unwrap(),
        ],
    ));
    assert_eq!(fs::read(literal.join("docs/nested/up")).unwrap(), b"second");
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let physical = at.join("physical");
        accepted(ravel(
            &source,
            &[
                "materialize",
                "review",
                "--safe-links",
                "--into",
                physical.to_str().unwrap(),
            ],
        ));
        assert_eq!(
            fs::read_link(physical.join("docs/nested/up")).unwrap(),
            Path::new("second")
        );
        assert_eq!(
            fs::read(physical.join("docs/nested/up")).unwrap(),
            b"the second target"
        );
    }
    if Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success())
    {
        for algorithm in ["sha1", "sha256"] {
            let handoff = at.join(algorithm);
            accepted(ravel(
                &source,
                &[
                    "git",
                    "export",
                    "--from",
                    "review",
                    "--branch",
                    "review",
                    "--algorithm",
                    algorithm,
                    "--into",
                    handoff.to_str().unwrap(),
                ],
            ));
            let row = git(
                &handoff,
                &["ls-tree", "refs/heads/review:docs/nested", "up"],
            );
            assert!(row.starts_with(b"120000 blob ") && row.ends_with(b"\tup\n"));
            assert_eq!(
                git(&handoff, &["show", "refs/heads/review:docs/nested/up"]),
                b"second"
            );
            git(&handoff, &["fsck", "--strict"]);
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn explicit_link_index_validates_only_frozen_native_targets_and_migrates_once() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().unwrap();
    let at = tmp.path();
    accepted(ravel(at, &["init"]));
    let state = at.join(".ravel/state.sqlite");
    let version = || {
        let db = rusqlite::Connection::open(&state).unwrap();
        db.query_row("PRAGMA user_version", [], |row| row.get::<_, u32>(0))
            .unwrap()
    };
    fs::create_dir_all(at.join("docs/examples")).unwrap();
    fs::write(at.join("docs/examples/guide"), "ordinary pinned content").unwrap();
    fs::write(at.join("before"), "preexisting staged entry").unwrap();
    accepted(ravel(at, &["add", "before"]));
    let prior = version();
    assert!(prior < 20);

    symlink("examples", at.join("docs/current")).unwrap();
    symlink("docs/examples", at.join("alias-parent")).unwrap();
    symlink("../escape", at.join("outside")).unwrap();
    fs::write(at.join("not-staged"), "do not publish this entry").unwrap();
    assert!(!ravel(at, &["add", "docs/current"]).status.success());
    assert!(
        !ravel(at, &["add", "--safe-links", "alias-parent/guide"])
            .status
            .success()
    );
    assert!(
        !ravel(at, &["add", "--safe-links", "--recursive", "."])
            .status
            .success()
    );
    assert!(
        !ravel(at, &["add", "--safe-links", "not-staged", "outside"])
            .status
            .success()
    );
    assert_eq!(version(), prior);

    let database = rusqlite::Connection::open(&state).unwrap();
    database
        .execute_batch(
            "CREATE TRIGGER reject_index_advance BEFORE UPDATE ON index_clock
         BEGIN SELECT RAISE(ABORT, 'test rollback after staging'); END;",
        )
        .unwrap();
    assert!(
        !ravel(at, &["add", "--safe-links", "docs/current"])
            .status
            .success()
    );
    assert_eq!(version(), prior);
    database
        .execute_batch("DROP TRIGGER reject_index_advance;")
        .unwrap();
    drop(database);

    let links = accepted(ravel(
        at,
        &["add", "--safe-links", "docs/examples/guide", "docs/current"],
    ));
    assert_eq!(links["staged"].as_array().unwrap().len(), 2);
    assert_eq!(version(), 20);
    let native = Repository::open(at).unwrap();
    let before = native.staged_entries().unwrap();
    assert_eq!(before.len(), 3);
    assert_eq!(before[1].path.as_str(), "docs/current");
    assert_eq!(before[1].mode, ravel::format::Mode::Symlink);
    assert_eq!(before[1].id, ravel::object::blob_id(b"examples"));

    let commit = |message| {
        ravel(
            at,
            &[
                "commit",
                "-m",
                message,
                "--author-name",
                "Fixture",
                "--author-email",
                "fixture@example.test",
            ],
        )
    };
    // A changed working target and untracked descendant are not part of the
    // prospective Tree. Commit exactly the staged link and regular target.
    fs::remove_file(at.join("docs/current")).unwrap();
    symlink("missing", at.join("docs/current")).unwrap();
    accepted(commit("Commit the staged directory target"));
    assert!(native.staged_entries().unwrap().is_empty());
    let branch = "main".parse().unwrap();
    let tip = native.read_branch(&branch).unwrap();
    assert!(tip.is_some());
    let fresh = tmp.path().join("fresh");
    accepted(ravel(
        at,
        &[
            "materialize",
            "main",
            "--safe-links",
            "--into",
            fresh.to_str().unwrap(),
        ],
    ));
    assert_eq!(
        fs::read_link(fresh.join("docs/current")).unwrap(),
        Path::new("examples")
    );
    assert_eq!(
        fs::read(fresh.join("docs/current/guide")).unwrap(),
        b"ordinary pinned content"
    );
    assert!(!fresh.join("not-staged").exists());
    assert_eq!(
        fs::read_link(at.join("docs/current")).unwrap(),
        Path::new("missing")
    );

    accepted(ravel(at, &["add", "--safe-links", "docs/current"]));
    let failed = commit("Refuse a dangling staged link");
    assert!(!failed.status.success());
    assert!(
        String::from_utf8_lossy(&failed.stderr).contains("does not exist in the destination tree")
    );
    assert_eq!(native.read_branch(&branch).unwrap(), tip);
    assert_eq!(native.staged_entries().unwrap().len(), 1);
    accepted(ravel(at, &["unstage", "docs/current"]));
    assert!(native.staged_entries().unwrap().is_empty());
    assert_eq!(version(), 20);

    fs::remove_file(at.join("docs/current")).unwrap();
    symlink("../before", at.join("docs/current")).unwrap();
    accepted(ravel(at, &["add", "--safe-links", "docs/current"]));
    accepted(commit(
        "Retarget to an ordinary file in the parent directory",
    ));
    accepted(ravel(at, &["verify", "--deep"]));
    assert_eq!(
        fs::read(at.join("docs/current")).unwrap(),
        b"preexisting staged entry"
    );
}
