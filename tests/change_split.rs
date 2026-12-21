use ravel::{
    changes::RevisionCapture, format::Identity, repository::Repository, selector::Revision,
};
use std::{fs, path::Path, process::Command};

fn person() -> Identity {
    Identity {
        name: b"Split fixture".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 11,
        offset_minutes: 0,
    }
}

fn call(root: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_ravel"))
        .args(["--json", "--at"])
        .arg(root)
        .args(args)
        .output()
        .unwrap()
}
fn json(output: std::process::Output) -> serde_json::Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn exact_change_split_retains_the_source_and_publishes_two_independent_partitions() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let repo = Repository::initialize(root).unwrap();
    let main = "main".parse().unwrap();
    fs::write(root.join("docs"), "old docs\n").unwrap();
    fs::write(root.join("obsolete"), "old file\n").unwrap();
    fs::write(root.join("stable"), "stable file\n").unwrap();
    repo.stage_files(vec![
        "docs".parse().unwrap(),
        "obsolete".parse().unwrap(),
        "stable".parse().unwrap(),
    ])
    .unwrap();
    let base = repo
        .commit_staged(&main, person(), b"base".to_vec())
        .unwrap();
    let original = repo
        .create_change("mixed", "docs and behavior", &Revision::Current)
        .unwrap();
    fs::write(root.join("docs"), "frozen docs\n").unwrap();
    fs::write(root.join("code"), "frozen behavior\n").unwrap();
    let frozen = repo
        .revise_change(
            "mixed",
            RevisionCapture {
                include: vec!["docs".parse().unwrap(), "code".parse().unwrap()],
                remove: vec!["obsolete".parse().unwrap()],
                author: person(),
                message: "mixed exact changes".into(),
                expected: original.current.id,
            },
        )
        .unwrap();
    fs::write(root.join("docs"), "later revision\n").unwrap();
    let newer = repo
        .revise_change(
            "mixed",
            RevisionCapture {
                include: vec!["docs".parse().unwrap()],
                remove: vec![],
                author: person(),
                message: "later changed bytes".into(),
                expected: frozen.id,
            },
        )
        .unwrap();
    fs::write(root.join("pending"), "user staged separately\n").unwrap();
    repo.stage_files(vec!["pending".parse().unwrap()]).unwrap();
    let index_before = repo.staged_entries().unwrap();
    let froze = frozen.id.to_string();
    let command = |left, right| {
        call(
            root,
            &[
                "change",
                "split",
                "mixed",
                "--revision",
                &froze,
                "--first",
                left,
                "--remainder",
                right,
                "--path",
                "docs",
                "--path",
                "obsolete",
                "--author-name",
                "Split fixture",
                "--author-email",
                "fixture@example.test",
            ],
        )
    };
    repo.create_change("already", "occupied", &Revision::Current)
        .unwrap();
    assert!(!command("rolled-back", "already").status.success());
    assert!(repo.change("rolled-back").is_err());
    let result = json(command("documentation", "behavior"));
    let split = &result["split"];
    assert_eq!(split["source"], original.id.to_string());
    assert_eq!(split["source_revision"], froze);
    assert_eq!(split["first_paths"], 2);
    assert_eq!(split["remainder_paths"], 1);
    assert_eq!(split["first"]["current"]["base"], base.to_string());
    assert_eq!(split["remainder"]["current"]["base"], base.to_string());
    assert_eq!(repo.change("mixed").unwrap().current.id, newer.id);
    assert_eq!(repo.staged_entries().unwrap(), index_before);
    assert_eq!(repo.read_branch(&main).unwrap(), Some(base));
    assert_eq!(fs::read(root.join("docs")).unwrap(), b"later revision\n");
    assert_eq!(fs::read(root.join("obsolete")).unwrap(), b"old file\n");
    let reopened = Repository::open(root).unwrap();
    let left = reopened.change("documentation").unwrap();
    let right = reopened.change("behavior").unwrap();
    let get_paths = |tip| {
        reopened
            .diff_commit(Some(base), tip, false)
            .unwrap()
            .into_iter()
            .map(|r| r.path)
            .collect::<Vec<_>>()
    };
    assert_eq!(get_paths(left.current.proposed), ["docs", "obsolete"]);
    assert_eq!(get_paths(right.current.proposed), ["code"]);
    let review = reopened
        .diff_commit(Some(base), left.current.proposed, true)
        .unwrap();
    assert_eq!(
        review[0].text.as_ref().unwrap().edits[1].text,
        "frozen docs\n"
    );

    let link = json(call(root, &["change", "source", "documentation"]));
    assert_eq!(link["source"]["change"], original.id.to_string());
    assert_eq!(link["source"]["revision"], froze);
    assert_eq!(
        link["source"]["created_revision"],
        left.current.id.to_string()
    );
    assert_eq!(link["source"]["partition"], "first");
    assert_eq!(
        json(call(root, &["change", "source", "behavior"]))["source"]["partition"],
        "remainder"
    );
    assert!(json(call(root, &["change", "source", "mixed"]))["source"].is_null());
    let joined = json(call(
        root,
        &[
            "change",
            "combine",
            &left.current.id.to_string(),
            &right.current.id.to_string(),
            "--into",
            "rejoined",
            "--author-name",
            "Split fixture",
            "--author-email",
            "fixture@example.test",
        ],
    ));
    assert_eq!(joined["combined"]["paths"], 3);
    let joined_change = reopened.change("rejoined").unwrap();
    assert_eq!(joined_change.current.base, base);
    let expected = reopened
        .inspect_revision(&Revision::Commit(frozen.proposed))
        .unwrap();
    let actual = reopened
        .inspect_revision(&Revision::Commit(joined_change.current.proposed))
        .unwrap();
    assert_eq!(actual.commit.root, expected.commit.root);
    let proof = json(call(root, &["change", "source", "rejoined"]));
    assert_eq!(proof["source"]["partition"], "combined");
    assert_eq!(proof["source"]["revision"], left.current.id.to_string());
    assert_eq!(
        proof["source"]["other"]["revision"],
        right.current.id.to_string()
    );
    assert_eq!(reopened.staged_entries().unwrap(), index_before);
    assert_eq!(reopened.read_branch(&main).unwrap(), Some(base));

    let overlap = reopened
        .create_change("overlap", "same path", &Revision::Current)
        .unwrap();
    fs::write(root.join("docs"), b"other overlapping docs\n").unwrap();
    let overlap = reopened
        .revise_change(
            "overlap",
            RevisionCapture {
                include: vec!["docs".parse().unwrap()],
                remove: vec![],
                author: person(),
                message: "overlapping body".into(),
                expected: overlap.current.id,
            },
        )
        .unwrap();
    let conflict = call(
        root,
        &[
            "change",
            "combine",
            &left.current.id.to_string(),
            &overlap.id.to_string(),
            "--into",
            "would-overlap",
            "--author-name",
            "Test",
            "--author-email",
            "test@example.test",
        ],
    );
    assert!(!conflict.status.success());
    assert!(String::from_utf8_lossy(&conflict.stderr).contains("both Changes edit docs"));
    assert!(reopened.change("would-overlap").is_err());
    reopened.verify(true).unwrap();
}

#[test]
fn file_to_directory_changes_cannot_be_separated_across_partitions() {
    use ravel::changes::ChangeSplit;
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let repo = Repository::initialize(root).unwrap();
    fs::write(root.join("slot"), "regular file\n").unwrap();
    fs::write(root.join("rest"), "previous bytes\n").unwrap();
    repo.stage_files(vec!["slot".parse().unwrap(), "rest".parse().unwrap()])
        .unwrap();
    let base = repo
        .commit_staged(&"main".parse().unwrap(), person(), b"base".to_vec())
        .unwrap();
    let start = repo
        .create_change("shape", "two compatible captures", &Revision::Current)
        .unwrap();
    let removed = repo
        .revise_change(
            "shape",
            RevisionCapture {
                include: vec![],
                remove: vec!["slot".parse().unwrap()],
                author: person(),
                message: "remove old leaf".into(),
                expected: start.current.id,
            },
        )
        .unwrap();
    fs::remove_file(root.join("slot")).unwrap();
    fs::create_dir(root.join("slot")).unwrap();
    fs::write(root.join("slot/leaf"), "now a directory\n").unwrap();
    fs::write(root.join("rest"), "part two\n").unwrap();
    let frozen = repo
        .revise_change(
            "shape",
            RevisionCapture {
                include: vec!["slot/leaf".parse().unwrap(), "rest".parse().unwrap()],
                remove: vec![],
                author: person(),
                message: "add nested file and other edit".into(),
                expected: removed.id,
            },
        )
        .unwrap();
    let split = |selected: &[&str]| {
        repo.split_change(
            "shape",
            ChangeSplit {
                revision: frozen.id,
                selected: selected.iter().map(|path| path.parse().unwrap()).collect(),
                first: "shape-part".into(),
                remainder: "other-part".into(),
                committer: person(),
            },
        )
    };
    assert!(split(&["slot"]).is_err());
    assert!(repo.change("shape-part").is_err());
    assert!(repo.change("other-part").is_err());
    let partition = split(&["slot", "slot/leaf"]).unwrap();
    assert_eq!(partition.first_paths, 2);
    assert_eq!(partition.remainder_paths, 1);
    let changes = repo
        .diff_commit(Some(base), partition.first.current.proposed, false)
        .unwrap();
    assert_eq!(
        changes.iter().map(|r| r.path.as_str()).collect::<Vec<_>>(),
        ["slot", "slot/leaf"]
    );
}

#[test]
fn changes_can_combine_separate_hunks_in_one_file_without_touching_the_workspace() {
    use ravel::object::blob_id;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let repo = Repository::initialize(root).unwrap();
    let main = "main".parse().unwrap();
    const BASE: &[u8] =
        b"left setting = old\nkeep one\nkeep two\nkeep three\nright setting = old\n";
    const LEFT: &[u8] =
        b"left setting = new\nkeep one\nkeep two\nkeep three\nright setting = old\n";
    const RIGHT: &[u8] =
        b"left setting = old\nkeep one\nkeep two\nkeep three\nright setting = new\n";
    const BOTH: &[u8] =
        b"left setting = new\nkeep one\nkeep two\nkeep three\nright setting = new\n";
    const CONFLICT: &[u8] =
        b"left setting = other\nkeep one\nkeep two\nkeep three\nright setting = old\n";
    fs::write(root.join("settings"), BASE).unwrap();
    repo.stage_files(vec!["settings".parse().unwrap()]).unwrap();
    let base = repo
        .commit_staged(&main, person(), b"base".to_vec())
        .unwrap();
    let capture = |change: &str, tip, data: &[u8]| {
        fs::write(root.join("settings"), data).unwrap();
        repo.revise_change(
            change,
            RevisionCapture {
                include: vec!["settings".parse().unwrap()],
                remove: vec![],
                author: person(),
                message: "captured settings".into(),
                expected: tip,
            },
        )
        .unwrap()
    };
    let start = |name| {
        repo.create_change(name, name, &Revision::Current)
            .unwrap()
            .current
            .id
    };
    let left = capture("left-side", start("left-side"), LEFT);
    let right = capture("right-side", start("right-side"), RIGHT);
    let conflict = capture("conflict", start("conflict"), CONFLICT);
    let newer = capture("left-side", left.id, CONFLICT);
    fs::write(root.join("settings"), b"uncommitted working data").unwrap();
    fs::write(root.join("unrelated"), b"independently staged bytes").unwrap();
    repo.stage_files(vec!["unrelated".parse().unwrap()])
        .unwrap();
    let index = repo.staged_entries().unwrap();
    let combine =
        |left: ravel::object::ObjectId, right: ravel::object::ObjectId, name, content_merge| {
            let left = left.to_string();
            let right = right.to_string();
            let mut args = vec![
                "change",
                "combine",
                &left,
                &right,
                "--into",
                name,
                "--author-name",
                "Test",
                "--author-email",
                "test@example.test",
            ];
            if content_merge {
                args.push("--merge-content");
            }
            call(root, &args)
        };
    assert!(
        !combine(left.id, right.id, "plain-refusal", false)
            .status
            .success()
    );
    let before = repo.pool().verify_blob(blob_id(BOTH));
    assert!(before.is_err());
    let refusal = combine(left.id, conflict.id, "conflicting-result", true);
    assert!(!refusal.status.success());
    assert!(String::from_utf8_lossy(&refusal.stderr).contains("settings (OverlappingContent)"));
    assert!(repo.change("conflicting-result").is_err());
    assert!(repo.pool().verify_blob(blob_id(BOTH)).is_err());
    let combined = json(combine(left.id, right.id, "derived", true));
    assert_eq!(combined["combined"]["paths"], 1);
    let opened = Repository::open(root).unwrap();
    let derived = opened.change("derived").unwrap();
    let inspection = opened
        .inspect_revision(&Revision::Commit(derived.current.proposed))
        .unwrap();
    assert_eq!(inspection.commit.parents, [base]);
    let diff = opened
        .diff_commit(Some(base), derived.current.proposed, true)
        .unwrap();
    assert_eq!(diff.len(), 1);
    assert_eq!(
        diff[0].after.as_deref(),
        Some(blob_id(BOTH).to_string().as_str())
    );
    opened.pool().verify_blob(blob_id(BOTH)).unwrap();
    let source = json(call(root, &["change", "source", "derived"]));
    assert_eq!(source["source"]["partition"], "combined-content");
    assert_eq!(source["source"]["revision"], left.id.to_string());
    assert_eq!(source["source"]["other"]["revision"], right.id.to_string());
    assert_eq!(opened.change("left-side").unwrap().current.id, newer.id);
    assert_eq!(opened.change("right-side").unwrap().current.id, right.id);
    assert_eq!(opened.staged_entries().unwrap(), index);
    assert_eq!(opened.read_branch(&main).unwrap(), Some(base));
    assert_eq!(
        fs::read(root.join("settings")).unwrap(),
        b"uncommitted working data"
    );
    opened.verify(true).unwrap();
}

#[test]
fn frozen_hunks_partition_one_file_and_recombine_without_touching_local_state() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let repo = Repository::initialize(root).unwrap();
    let main = "main".parse().unwrap();
    let base_bytes = b"north\nstable middle\nsouth\nstable tail\nlast-no-newline";
    let target = b"NORTH\nstable middle\nsouth\nstable tail\nlast-edited";
    let path = "text".parse().unwrap();
    fs::write(root.join("text"), base_bytes).unwrap();
    repo.stage_files(vec![path]).unwrap();
    let base = repo
        .commit_staged(&main, person(), b"base".to_vec())
        .unwrap();
    let origin = repo
        .create_change("mixed-hunks", "one file and a note", &Revision::Current)
        .unwrap();
    let capture = |body: &[u8], expected| {
        fs::write(root.join("text"), body).unwrap();
        repo.revise_change(
            "mixed-hunks",
            RevisionCapture {
                include: vec!["text".parse().unwrap(), "note".parse().unwrap()],
                remove: vec![],
                author: person(),
                message: "coherent text revision".into(),
                expected,
            },
        )
        .unwrap()
    };
    fs::write(root.join("note"), b"complete independent note\n").unwrap();
    let frozen = capture(target, origin.current.id);
    let newer = capture(b"worktree now points at newer content\n", frozen.id);
    fs::write(root.join("private"), b"independent index bytes").unwrap();
    repo.stage_files(vec!["private".parse().unwrap()]).unwrap();
    let staged = repo.staged_entries().unwrap();
    let revision = frozen.id.to_string();
    let get_plan = |rev: &str| json(call(root, &["change", "hunks", rev, "text"]));
    let plan = get_plan(&revision);
    let hunks = plan["plan"]["hunks"].as_array().unwrap();
    assert_eq!(hunks.len(), 2);
    assert_eq!(hunks[0]["base_line"], 1);
    assert_eq!(hunks[1]["removed"][0], "last-no-newline");
    assert_eq!(hunks[1]["inserted"][0], "last-edited");
    let chosen = hunks[0]["id"].as_str().unwrap();
    let other = hunks[1]["id"].as_str().unwrap();
    let stale = get_plan(&newer.id.to_string());
    let wrong_id = stale["plan"]["hunks"][0]["id"].as_str().unwrap();
    assert_ne!(chosen, wrong_id);
    let split = |extra: &[&str]| {
        let command = [
            "change",
            "split",
            "mixed-hunks",
            "--revision",
            &revision,
            "--first",
            "part-north",
            "--remainder",
            "part-tail",
            "--hunk-file",
            "text",
            "--author-name",
            "Fixture",
            "--author-email",
            "fixture@example.test",
        ];
        let arguments: Vec<_> = command.into_iter().chain(extra.iter().copied()).collect();
        call(root, &arguments)
    };
    for bad in [
        vec!["--hunk", wrong_id],
        vec!["--hunk", chosen, "--hunk", chosen],
        vec!["--hunk", chosen, "--hunk", other],
        vec!["--hunk", chosen, "--path", "text"],
    ] {
        assert!(!split(&bad).status.success(), "{bad:?}");
        assert!(repo.change("part-north").is_err());
        assert!(repo.change("part-tail").is_err());
    }
    let split = json(split(&["--hunk", chosen, "--path", "note"]));
    assert_eq!(split["split"]["first_paths"], 2);
    assert_eq!(split["split"]["remainder_paths"], 1);
    assert_eq!(repo.staged_entries().unwrap(), staged);
    assert_eq!(repo.read_branch(&main).unwrap(), Some(base));
    assert_eq!(repo.change("mixed-hunks").unwrap().current.id, newer.id);
    assert_eq!(
        fs::read(root.join("text")).unwrap(),
        b"worktree now points at newer content\n"
    );
    let left = repo.change("part-north").unwrap();
    let right = repo.change("part-tail").unwrap();
    let left_dir = temp.path().join("materialized-first");
    let right_dir = temp.path().join("materialized-tail");
    repo.materialize(&Revision::Commit(left.current.proposed), &left_dir)
        .unwrap();
    repo.materialize(&Revision::Commit(right.current.proposed), &right_dir)
        .unwrap();
    assert_eq!(
        fs::read(left_dir.join("text")).unwrap(),
        b"NORTH\nstable middle\nsouth\nstable tail\nlast-no-newline"
    );
    assert_eq!(
        fs::read(right_dir.join("text")).unwrap(),
        b"north\nstable middle\nsouth\nstable tail\nlast-edited"
    );
    assert!(left_dir.join("note").is_file());
    assert!(!right_dir.join("note").exists());
    let joined = repo
        .combine_changes_merging_content(
            "joined-hunks",
            left.current.id,
            right.current.id,
            person(),
        )
        .unwrap();
    assert_eq!(
        repo.inspect_revision(&Revision::Commit(joined.change.current.proposed))
            .unwrap()
            .commit
            .root,
        repo.inspect_revision(&Revision::Commit(frozen.proposed))
            .unwrap()
            .commit
            .root
    );
    assert_eq!(
        repo.change_source("part-north").unwrap().unwrap().revision,
        revision
    );
}

#[test]
fn detached_combine_carries_exact_edits_across_a_unique_move_only() {
    use ravel::object::blob_id;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let repo = Repository::initialize(root).unwrap();
    let main = "main".parse().unwrap();
    let original = b"unique origin content\n";
    let edited = b"an independent edit follows the move\n";
    fs::write(root.join("original"), original).unwrap();
    repo.stage_files(vec!["original".parse().unwrap()]).unwrap();
    let base = repo
        .commit_staged(&main, person(), b"base".to_vec())
        .unwrap();
    let source = |name| {
        repo.create_change(name, name, &Revision::Commit(base))
            .unwrap()
            .current
            .id
    };
    let mover = source("mover");
    let editor = source("editor");
    let divergent = source("divergent");
    let capture = |name, expected, to: &str| {
        fs::remove_file(root.join("original")).unwrap();
        fs::write(root.join(to), original).unwrap();
        let revision = repo
            .revise_change(
                name,
                RevisionCapture {
                    include: vec![to.parse().unwrap()],
                    remove: vec!["original".parse().unwrap()],
                    author: person(),
                    message: format!("Move to {to}"),
                    expected,
                },
            )
            .unwrap();
        fs::remove_file(root.join(to)).unwrap();
        fs::write(root.join("original"), original).unwrap();
        revision
    };
    let moved = capture("mover", mover, "destination");
    let alternative = capture("divergent", divergent, "alternative");
    fs::write(root.join("original"), edited).unwrap();
    let edited_change = repo
        .revise_change(
            "editor",
            RevisionCapture {
                include: vec!["original".parse().unwrap()],
                remove: vec![],
                author: person(),
                message: "Edit the original".into(),
                expected: editor,
            },
        )
        .unwrap();
    fs::write(root.join("original"), b"independent working bytes\n").unwrap();
    fs::write(root.join("unrelated"), b"staged independently\n").unwrap();
    repo.stage_files(vec!["unrelated".parse().unwrap()])
        .unwrap();
    let index = repo.staged_entries().unwrap();

    assert!(
        repo.combine_changes("plain", moved.id, edited_change.id, person())
            .is_err()
    );
    let proved = repo
        .combine_changes_merging_content("joined", moved.id, edited_change.id, person())
        .unwrap();
    let reversed = repo
        .combine_changes_merging_content("reversed-move", edited_change.id, moved.id, person())
        .unwrap();
    let refused = repo
        .combine_changes_merging_content("refused-destinations", moved.id, alternative.id, person())
        .unwrap_err();
    assert!(refused.to_string().contains("conflicting path"));
    assert!(repo.change("refused-destinations").is_err());
    for change in [proved.change, reversed.change] {
        let rows = repo
            .diff_commit(Some(base), change.current.proposed, true)
            .unwrap();
        let inspection = repo
            .inspect_revision(&Revision::Commit(change.current.proposed))
            .unwrap();
        assert_eq!(inspection.commit.parents, [base]);
        assert_eq!(
            rows.iter().map(|r| r.path.as_str()).collect::<Vec<_>>(),
            ["destination", "original"]
        );
        assert_eq!(
            rows[0].after.as_deref(),
            Some(blob_id(edited).to_string().as_str())
        );
        assert!(rows[1].after.is_none());
        let source = repo.change_source(&change.name).unwrap().unwrap();
        assert_eq!(source.partition, "combined-content");
    }
    let reopened = Repository::open(root).unwrap();
    assert_eq!(reopened.read_branch(&main).unwrap(), Some(base));
    assert_eq!(reopened.staged_entries().unwrap(), index);
    assert_eq!(
        fs::read(root.join("original")).unwrap(),
        b"independent working bytes\n"
    );
    assert!(!root.join("destination").exists());
    reopened.verify(true).unwrap();
}

#[test]
fn detached_combine_carries_new_path_only_for_a_whole_exact_directory_move() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let repo = Repository::initialize(root).unwrap();
    let main = "main".parse().unwrap();
    for prefix in ["before", "after"] {
        fs::create_dir_all(root.join(prefix).join("inner")).unwrap();
        fs::write(root.join(prefix).join("app"), b"unique first leaf\n").unwrap();
        fs::write(
            root.join(prefix).join("inner/library"),
            b"unique second leaf\n",
        )
        .unwrap();
        fs::write(root.join(prefix).join("readme"), b"unique third leaf\n").unwrap();
    }
    let paths = |names: &[&str]| {
        names
            .iter()
            .map(|name| name.parse().unwrap())
            .collect::<Vec<_>>()
    };
    let old = ["before/app", "before/inner/library", "before/readme"];
    let new = ["after/app", "after/inner/library", "after/readme"];
    repo.stage_files(paths(&old)).unwrap();
    let base = repo
        .commit_staged(&main, person(), b"base".to_vec())
        .unwrap();
    for prefix in ["before", "after"] {
        fs::write(root.join(prefix).join("inner/new"), b"added separately\n").unwrap();
    }
    let create = |name: &str, writes: &[&str], removes: &[&str]| {
        let expected = repo
            .create_change(name, name, &Revision::Commit(base))
            .unwrap()
            .current
            .id;
        // Revision capture requires a removed tracked file to be absent.
        let previous: Vec<_> = removes
            .iter()
            .map(|remove| {
                let path = root.join(remove);
                let bytes = fs::read(&path).unwrap();
                fs::remove_file(&path).unwrap();
                (path, bytes)
            })
            .collect();
        let result = repo
            .revise_change(
                name,
                RevisionCapture {
                    include: paths(writes),
                    remove: paths(removes),
                    author: person(),
                    message: name.into(),
                    expected,
                },
            )
            .unwrap();
        for (path, bytes) in previous {
            fs::write(path, bytes).unwrap();
        }
        result.id
    };
    let whole = create("whole", &new, &old);
    let partial = create("partial", &new[..2], &old[..2]);
    let addition = create("addition", &["before/inner/new"], &[]);
    let collision = create("collision", &["before/inner/new", "after/inner/new"], &[]);
    let content = |name: &str, first, second| {
        let combined = repo
            .combine_changes_merging_content(name, first, second, person())
            .unwrap();
        repo.diff_commit(Some(base), combined.change.current.proposed, true)
            .unwrap()
    };
    for rows in [
        content("joined-dir", whole, addition),
        content("reversed-dir", addition, whole),
    ] {
        assert!(
            rows.iter()
                .any(|row| row.path.as_str() == "after/inner/new" && row.after.is_some())
        );
        assert!(
            !rows
                .iter()
                .any(|row| row.path.as_str() == "before/inner/new")
        );
    }
    let unchanged = content("incomplete-move", partial, addition);
    assert!(
        unchanged
            .iter()
            .any(|row| row.path.as_str() == "before/inner/new" && row.after.is_some())
    );
    assert!(
        !unchanged
            .iter()
            .any(|row| row.path.as_str() == "after/inner/new")
    );
    let error = repo
        .combine_changes_merging_content("blocked-dir", whole, collision, person())
        .unwrap_err();
    assert!(error.to_string().contains("exact directory move"));
    assert!(repo.change("blocked-dir").is_err());
    assert_eq!(repo.read_branch(&main).unwrap(), Some(base));
    assert!(repo.staged_entries().unwrap().is_empty());
    repo.verify(true).unwrap();
}
