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
