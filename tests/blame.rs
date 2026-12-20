use ravel::{
    format::{Commit, Identity, MetadataObject},
    object::ObjectId,
    repository::Repository,
    selector::Revision,
};
use std::{fmt::Write, fs, path::Path, process::Command};

fn author() -> Identity {
    Identity {
        name: b"Blame fixture".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 100,
        offset_minutes: 0,
    }
}

fn add(repo: &Repository, bytes: &[u8]) -> ObjectId {
    let path = repo.info().root.join("lines");
    fs::write(path, bytes).unwrap();
    repo.stage_files(vec!["lines".parse().unwrap()]).unwrap();
    repo.commit_staged(
        &"main".parse().unwrap(),
        author(),
        b"line history fixture".to_vec(),
    )
    .unwrap()
}

fn invoke(root: &Path, args: &[&str], json: bool) -> std::process::Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ravel"));
    command.arg("--at").arg(root);
    if json {
        command.arg("--json");
    }
    command
        .args(["blame", "lines"])
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn blame_uses_pinned_text_first_parent_and_visible_history_limits() {
    let t = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(t.path()).unwrap();
    let first = add(&repo, b"alpha\nshared\nomega");
    let second = add(&repo, b"alpha\nnew\nshared\nomega");
    let third = add(&repo, b"new\nshared\nlast\n");
    fs::write(t.path().join("lines"), b"dirty worktree, never read\n").unwrap();
    let output = invoke(t.path(), &["--from", &third.to_string()], true);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let b = &report["blame"];
    assert_eq!(b["revision"], third.to_string());
    assert_eq!(b["complete"], true);
    assert_eq!(b["inspected_commits"], 3);
    assert_eq!(
        b["lines"][0]["origin"],
        serde_json::json!({"commit":second.to_string(),"line":2})
    );
    assert_eq!(
        b["lines"][1]["origin"],
        serde_json::json!({"commit":first.to_string(),"line":2})
    );
    assert_eq!(
        b["lines"][2]["origin"],
        serde_json::json!({"commit":third.to_string(),"line":3})
    );
    assert_eq!(b["lines"][2]["text"], "last\n");
    let limited = invoke(t.path(), &["--limit", "2"], true);
    assert!(limited.status.success());
    let limited: serde_json::Value = serde_json::from_slice(&limited.stdout).unwrap();
    assert_eq!(limited["blame"]["complete"], false);
    assert_eq!(limited["blame"]["boundary"], "history limit reached");
    assert!(limited["blame"]["lines"][0]["origin"].is_null());
    assert_eq!(
        limited["blame"]["lines"][2]["origin"],
        b["lines"][2]["origin"]
    );

    let tip = repo.inspect_revision(&Revision::Commit(second)).unwrap();
    let synthetic_merge = repo
        .pool()
        .put_metadata(&MetadataObject::Commit(Commit {
            git_witness: None,
            root: tip.commit.root,
            parents: vec![first, second],
            author: author(),
            committer: author(),
            message: b"test merge provenance".to_vec(),
        }))
        .unwrap();
    let merge = repo
        .blame(
            &Revision::Commit(synthetic_merge),
            &"lines".parse().unwrap(),
            20,
        )
        .unwrap();
    assert_eq!(
        merge.lines[1].origin.as_ref().unwrap().commit,
        synthetic_merge.to_string()
    );
    assert_eq!(
        merge.lines[2].origin.as_ref().unwrap().commit,
        first.to_string()
    );

    let main = "main".parse().unwrap();
    repo.stage_removals(&main, vec!["lines".parse().unwrap()])
        .unwrap();
    repo.commit_staged(&main, author(), b"delete".to_vec())
        .unwrap();
    let recreated = add(&repo, b"shared\n");
    let fresh = repo
        .blame(&Revision::Current, &"lines".parse().unwrap(), 20)
        .unwrap();
    assert!(fresh.complete);
    assert_eq!(
        fresh.lines[0].origin.as_ref().unwrap().commit,
        recreated.to_string()
    );

    add(&repo, b"looks textual unless checked\0");
    assert!(!invoke(t.path(), &[], true).status.success());
    add(&repo, b"terminal \x1b[2J control\r\n");
    let visible = invoke(t.path(), &[], false);
    assert!(visible.status.success());
    assert!(!visible.stdout.contains(&27));
    assert!(
        String::from_utf8(visible.stdout)
            .unwrap()
            .contains("\\u{1b}")
    );
}

#[test]
fn sparse_wide_blame_is_exact_and_dense_refusal_does_not_invent_origins() {
    let t = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(t.path()).unwrap();
    let lines = |prefix: &str| {
        (0..6000).fold(String::new(), |mut contents, n| {
            writeln!(contents, "{prefix}-{n:04}").unwrap();
            contents
        })
    };
    let old = lines("original");
    let first = add(&repo, old.as_bytes());
    let changed = old
        .replace("original-0020\n", "replacement-low\n")
        .replace("original-5020\n", "replacement-high\n");
    let tip = add(&repo, changed.as_bytes());
    let path = "lines".parse().unwrap();
    let report = repo.blame(&Revision::Commit(tip), &path, 8).unwrap();
    assert!(report.complete);
    assert_eq!(report.lines.len(), 6000);
    for n in [0, 21, 5019, 5999] {
        assert_eq!(
            report.lines[n].origin.as_ref().unwrap().commit,
            first.to_string()
        );
    }
    for n in [20, 5020] {
        assert_eq!(
            report.lines[n].origin.as_ref().unwrap().commit,
            tip.to_string()
        );
    }
    let dense = lines("dense");
    let tip = add(&repo, dense.as_bytes());
    let report = repo.blame(&Revision::Commit(tip), &path, 8).unwrap();
    assert!(!report.complete);
    assert_eq!(
        report.boundary,
        Some("exact line alignment exceeds the diff limit")
    );
    assert!(report.lines.iter().all(|line| line.origin.is_none()));
}

#[test]
fn optional_exact_renames_track_the_prior_path_without_guessing_ambiguous_moves() {
    let t = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(t.path()).unwrap();
    let main = "main".parse().unwrap();
    let first = add(&repo, b"one\nkeep\n");
    fs::rename(t.path().join("lines"), t.path().join("renamed")).unwrap();
    repo.stage_removals(&main, vec!["lines".parse().unwrap()])
        .unwrap();
    repo.stage_files(vec!["renamed".parse().unwrap()]).unwrap();
    let moved = repo
        .commit_staged(&main, author(), b"move exactly".to_vec())
        .unwrap();
    fs::write(t.path().join("renamed"), b"one\nkeep\nnew\n").unwrap();
    repo.stage_files(vec!["renamed".parse().unwrap()]).unwrap();
    let tip = repo
        .commit_staged(&main, author(), b"edit after move".to_vec())
        .unwrap();

    let path = "renamed".parse().unwrap();
    let literal = repo.blame(&Revision::Current, &path, 16).unwrap();
    assert_eq!(
        literal.lines[0].origin.as_ref().unwrap().commit,
        moved.to_string()
    );

    let cli = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(t.path())
        .args(["--json", "blame", "renamed", "--follow-renames"])
        .output()
        .unwrap();
    assert!(
        cli.status.success(),
        "{}",
        String::from_utf8_lossy(&cli.stderr)
    );
    let view: serde_json::Value = serde_json::from_slice(&cli.stdout).unwrap();
    let b = &view["blame"];
    assert_eq!(b["complete"], true);
    assert_eq!(b["followed_renames"], 1);
    assert_eq!(b["origin_paths"], serde_json::json!(["renamed", "lines"]));
    assert_eq!(
        b["lines"][0]["origin"],
        serde_json::json!({"commit":first.to_string(),"line":1,"path_index":1})
    );
    assert_eq!(
        b["lines"][2]["origin"],
        serde_json::json!({"commit":tip.to_string(),"line":3,"path_index":0})
    );

    let other = t.path().join("ambiguity");
    fs::create_dir(&other).unwrap();
    let donor = Repository::initialize(&other).unwrap();
    for name in ["left", "right"] {
        fs::write(other.join(name), b"same payload\n").unwrap();
    }
    donor
        .stage_files(vec!["left".parse().unwrap(), "right".parse().unwrap()])
        .unwrap();
    donor
        .commit_staged(&main, author(), b"separate equal copies".to_vec())
        .unwrap();
    donor
        .stage_removals(
            &main,
            vec!["left".parse().unwrap(), "right".parse().unwrap()],
        )
        .unwrap();
    fs::write(other.join("combined"), b"same payload\n").unwrap();
    donor
        .stage_files(vec!["combined".parse().unwrap()])
        .unwrap();
    donor
        .commit_staged(&main, author(), b"ambiguous remove and add".to_vec())
        .unwrap();
    let ambiguous = donor
        .blame_with_renames(&Revision::Current, &"combined".parse().unwrap(), 16, true)
        .unwrap();
    assert!(!ambiguous.complete);
    assert_eq!(ambiguous.boundary, Some("multiple exact rename candidates"));
    assert!(ambiguous.lines.iter().all(|row| row.origin.is_none()));
}
