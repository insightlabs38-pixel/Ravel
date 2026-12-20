//! Criss-cross histories through the ordinary CLI: a virtual merge base
//! replaces the former whole-merge refusal, and paths on which the merge
//! bases disagree remain explicit conflicts with no invented base.
#![cfg(any(unix, windows))]

use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn ravel(at: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(at)
        .args(args)
        .output()
        .unwrap()
}

fn ok(at: &Path, args: &[&str]) -> String {
    let out = ravel(at, args);
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn commit(at: &Path, files: &[(&str, &str)], message: &str) {
    for (path, text) in files {
        fs::write(at.join(path), text).unwrap();
        ok(at, &["add", path]);
    }
    ok(
        at,
        &[
            "commit",
            "-m",
            message,
            "--author-name",
            "F",
            "--author-email",
            "f@x.test",
        ],
    );
}

const WHO: [&str; 4] = ["--author-name", "F", "--author-email", "f@x.test"];

fn merge(at: &Path, target: &str, message: &str) -> Output {
    let mut args = vec!["merge", target, "-m", message];
    args.extend(WHO);
    ravel(at, &args)
}

fn numbered(edits: &[(usize, &str)]) -> String {
    (1..=9)
        .map(|n| match edits.iter().find(|(at, _)| *at == n) {
            Some((_, text)) => format!("{text}\n"),
            None => format!("{n}\n"),
        })
        .collect()
}

/// main and side each merged the other's first commit, then diverged.
fn criss_cross(at: &Path, a: &str, b: (&str, &str), choice: &str) {
    ok(at, &["init"]);
    commit(at, &[("f", "x\n"), ("g", &numbered(&[]))], "base");
    ok(at, &["branch", "side"]);
    commit(at, &[("f", a)], "a1");
    ok(at, &["branch", "a1"]);
    ok(at, &["switch", "side"]);
    commit(at, &[b], "b1");
    ok(at, &["branch", "b1"]);
    for (target, branch) in [("a1", None), ("b1", Some("main"))] {
        if let Some(branch) = branch {
            ok(at, &["switch", branch]);
        }
        let out = merge(at, target, "cross");
        if !out.status.success() {
            ok(at, &["merge", choice, "f"]);
            let mut args = vec!["merge", "--continue", "-m", "cross"];
            args.extend(WHO);
            ok(at, &args);
        }
    }
    commit(at, &[("g", &numbered(&[(2, "M2")]))], "main edit");
    ok(at, &["switch", "side"]);
    commit(at, &[("g", &numbered(&[(8, "S8")]))], "side edit");
    ok(at, &["switch", "main"]);
}

#[test]
fn criss_cross_merge_succeeds_and_keeps_both_parents() {
    let tmp = tempfile::tempdir().unwrap();
    let at = tmp.path();
    criss_cross(at, "a\n", ("h", "h\n"), "--theirs");
    let bases = ok(at, &["merge-base", "main", "side"]);
    assert_eq!(bases.lines().count(), 2, "{bases}");
    let preview = ok(at, &["merge", "--preview", "side"]);
    assert!(
        preview.contains("virtual base from 2 merge bases"),
        "{preview}"
    );
    let out = merge(at, "side", "final");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(fs::read_to_string(at.join("f")).unwrap(), "a\n");
    assert_eq!(fs::read_to_string(at.join("h")).unwrap(), "h\n");
    assert_eq!(
        fs::read_to_string(at.join("g")).unwrap(),
        numbered(&[(2, "M2"), (8, "S8")])
    );
    let log: serde_json::Value =
        serde_json::from_str(&ok(at, &["--json", "log", "--limit", "1"])).unwrap();
    assert_eq!(log["commits"][0]["parents"].as_array().unwrap().len(), 2);
    ok(at, &["verify"]);
}

#[test]
fn disagreeing_merge_bases_leave_an_explicit_resolvable_conflict() {
    let tmp = tempfile::tempdir().unwrap();
    let at = tmp.path();
    // Each side resolved the original a/b conflict differently.
    criss_cross(at, "a\n", ("f", "b\n"), "--ours");
    let out = merge(at, "side", "final");
    assert_eq!(out.status.code(), Some(3));
    let pending = ok(at, &["--json", "merge", "--pending"]);
    assert!(pending.contains("\"kind\":\"ambiguous_base\""), "{pending}");
    assert!(pending.contains("\"base\":null"), "{pending}");
    // The worktree was not touched and no base version can be chosen.
    assert_eq!(fs::read_to_string(at.join("f")).unwrap(), "a\n");
    assert!(!ravel(at, &["merge", "--base", "f"]).status.success());
    let status = ok(at, &["status"]);
    assert!(
        status.contains("in progress: 1 of 1 conflict(s) unresolved"),
        "{status}"
    );
    let status = ok(at, &["--json", "status"]);
    assert!(status.contains("\"unresolved\":1"), "{status}");
    // The draft retains its virtual base as an ordinary verifiable root.
    ok(at, &["verify"]);
    let resolution = at.join("resolution");
    fs::write(&resolution, "ab\n").unwrap();
    ok(
        at,
        &[
            "merge",
            "--resolve-file",
            "f",
            "--using",
            resolution.to_str().unwrap(),
        ],
    );
    fs::remove_file(&resolution).unwrap();
    let mut args = vec!["merge", "--continue", "-m", "final"];
    args.extend(WHO);
    ok(at, &args);
    assert_eq!(fs::read_to_string(at.join("f")).unwrap(), "ab\n");
    assert_eq!(
        fs::read_to_string(at.join("g")).unwrap(),
        numbered(&[(2, "M2"), (8, "S8")])
    );
    ok(at, &["verify"]);
    assert_eq!(ok(at, &["status"]).trim(), "working tree clean");
}

#[test]
fn rendered_conflict_is_edited_outside_the_worktree_and_markers_are_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let at = tmp.path();
    ok(at, &["init"]);
    commit(at, &[("f", &numbered(&[]))], "base");
    ok(at, &["branch", "side"]);
    commit(at, &[("f", &numbered(&[(5, "X"), (6, "Z")]))], "ours");
    ok(at, &["switch", "side"]);
    commit(at, &[("f", &numbered(&[(5, "X")]))], "theirs");
    ok(at, &["switch", "main"]);
    assert_eq!(merge(at, "side", "m").status.code(), Some(3));
    let before = fs::read(at.join("f")).unwrap();
    let rendered = ok(at, &["merge", "--render", "f"]);
    assert!(
        rendered.contains("X\n<<<<<<< ours (main ")
            && rendered.contains("=======\n6\n>>>>>>> theirs ("),
        "{rendered}"
    );
    assert_eq!(
        fs::read(at.join("f")).unwrap(),
        before,
        "render must not write the worktree"
    );
    let edit = at.join("edit");
    fs::write(&edit, &rendered).unwrap();
    let edit_arg = edit.to_str().unwrap();
    let refused = ravel(at, &["merge", "--resolve-file", "f", "--using", edit_arg]);
    assert_eq!(refused.status.code(), Some(2));
    let pending = ok(at, &["--json", "merge", "--pending"]);
    assert!(
        pending.contains("\"choice\":null") && !pending.contains("custom"),
        "{pending}"
    );
    fs::write(&edit, numbered(&[(5, "X"), (6, "Z6")])).unwrap();
    ok(at, &["merge", "--resolve-file", "f", "--using", edit_arg]);
    fs::remove_file(&edit).unwrap();
    let mut args = vec!["merge", "--continue", "-m", "m"];
    args.extend(WHO);
    ok(at, &args);
    assert_eq!(
        fs::read_to_string(at.join("f")).unwrap(),
        numbered(&[(5, "X"), (6, "Z6")])
    );
}

#[test]
fn exact_file_move_carries_the_other_sides_edits_through_merge_and_replay() {
    let tmp = tempfile::tempdir().unwrap();
    let at = tmp.path();
    ok(at, &["init"]);
    commit(
        at,
        &[(
            "old.txt",
            "original
line
",
        )],
        "base",
    );
    ok(at, &["branch", "moved"]);
    ok(at, &["switch", "moved"]);
    fs::rename(at.join("old.txt"), at.join("new.txt")).unwrap();
    ok(at, &["rm", "--cached", "old.txt"]);
    commit(
        at,
        &[(
            "new.txt",
            "original
line
",
        )],
        "exact file move",
    );
    ok(at, &["switch", "main"]);
    commit(
        at,
        &[(
            "old.txt",
            "edited
line
",
        )],
        "independent edit",
    );
    let edited: serde_json::Value =
        serde_json::from_str(&ok(at, &["--json", "show", "@"])).unwrap();
    let edited = edited["id"].as_str().unwrap();
    let preview: serde_json::Value =
        serde_json::from_str(&ok(at, &["--json", "merge", "moved", "--preview"])).unwrap();
    assert_eq!(
        preview["exact_renames"][0],
        serde_json::json!({
            "side":"theirs", "from":"old.txt", "to":"new.txt"
        })
    );
    assert!(preview["conflicts"].as_array().unwrap().is_empty());
    assert_eq!(
        fs::read_to_string(at.join("old.txt")).unwrap(),
        "edited
line
"
    );

    let result = merge(at, "moved", "combine exact move with edit");
    assert!(result.status.success(), "{result:?}");
    assert!(!at.join("old.txt").exists());
    assert_eq!(
        fs::read_to_string(at.join("new.txt")).unwrap(),
        "edited
line
"
    );
    ok(at, &["verify", "--deep"]);

    ok(at, &["switch", "moved"]);
    let replay = ravel(
        at,
        &[
            "cherry-pick",
            edited,
            "--committer-name",
            "F",
            "--committer-email",
            "f@x.test",
        ],
    );
    assert!(replay.status.success(), "{replay:?}");
    assert!(!at.join("old.txt").exists());
    assert_eq!(
        fs::read_to_string(at.join("new.txt")).unwrap(),
        "edited
line
"
    );
    ok(at, &["verify", "--deep"]);
}

#[test]
fn divergent_exact_moves_do_not_silently_keep_two_versions() {
    let tmp = tempfile::tempdir().unwrap();
    let at = tmp.path();
    ok(at, &["init"]);
    commit(
        at,
        &[(
            "original",
            "distinct body
",
        )],
        "base",
    );
    ok(at, &["branch", "right"]);
    let move_to = |name: &str| {
        fs::rename(at.join("original"), at.join(name)).unwrap();
        ok(at, &["rm", "--cached", "original"]);
        commit(
            at,
            &[(
                name,
                "distinct body
",
            )],
            name,
        );
    };
    move_to("left-name");
    ok(at, &["switch", "right"]);
    move_to("right-name");
    ok(at, &["switch", "main"]);
    let preview: serde_json::Value =
        serde_json::from_str(&ok(at, &["--json", "merge", "right", "--preview"])).unwrap();
    let conflicts = preview["conflicts"].as_array().unwrap();
    assert_eq!(conflicts.len(), 2);
    assert_eq!(conflicts[0]["path"], "left-name");
    assert_eq!(conflicts[1]["path"], "right-name");
    assert!(!at.join("right-name").exists());
    assert!(at.join("left-name").is_file());
}
