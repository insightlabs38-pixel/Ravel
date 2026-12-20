use ravel::{
    format::{Identity, MetadataObject},
    object::ObjectId,
    repository::Repository,
    selector::Revision,
};
use std::{collections::BTreeSet, fs, process::Command};

fn record(repo: &Repository, entries: &[(&str, &[u8])], message: &[u8]) -> ObjectId {
    for &(name, bytes) in entries {
        fs::write(repo.info().root.join(name), bytes).unwrap();
    }
    repo.stage_files(
        entries
            .iter()
            .map(|(name, _)| name.parse().unwrap())
            .collect(),
    )
    .unwrap();
    repo.commit_staged(
        &"main".parse().unwrap(),
        Identity {
            name: b"A".to_vec(),
            email: b"a@example.test".to_vec(),
            seconds: 10,
            offset_minutes: 0,
        },
        message.to_vec(),
    )
    .unwrap()
}

#[test]
fn query_combines_exact_anchors_sets_and_first_parent_paths_without_worktree_reads() {
    let t = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(t.path()).unwrap();
    let root = record(&repo, &[("source", b"v1"), ("doc file", b"start")], b"root");
    let mid = record(&repo, &[("doc file", b"later")], b"doc update");
    let top = record(&repo, &[("source", b"v2")], b"source update");
    fs::write(t.path().join("source"), b"dirty user bytes").unwrap();
    let eval = |s: &str| {
        repo.query_history(s, 50)
            .unwrap()
            .commits
            .into_iter()
            .map(|row| row.id.parse::<ObjectId>().unwrap())
            .collect::<BTreeSet<_>>()
    };
    assert_eq!(eval("ancestors(@)"), BTreeSet::from([root, mid, top]));
    assert_eq!(
        eval(&format!("range({root},branch:main)")),
        BTreeSet::from([mid, top])
    );
    assert_eq!(
        eval("touches(source,ancestors(@))"),
        BTreeSet::from([root, top])
    );
    assert_eq!(
        eval("touches(\"doc file\",ancestors(@))"),
        BTreeSet::from([root, mid])
    );
    assert_eq!(
        eval(&format!("minus(union(@,{mid}),parents(@))")),
        BTreeSet::from([top])
    );
    assert_eq!(
        eval(&format!("intersect(ancestors(@),{root})")),
        BTreeSet::from([root])
    );
    let limited = repo.query_history("ancestors(@)", 1).unwrap();
    assert_eq!(limited.total, 3);
    assert_eq!(limited.commits.len(), 1);
    assert_eq!(
        fs::read(t.path().join("source")).unwrap(),
        b"dirty user bytes"
    );
    for bad in [
        "ancestors(@,)",
        "union(@)",
        "not_an_operation(@)",
        "touches(\"../unsafe\",@)",
        "@ trailing",
        "",
    ] {
        assert!(repo.query_history(bad, 50).is_err(), "{bad}");
    }
    let too_deep = format!("{}@{}", "ancestors(".repeat(24), ")".repeat(24));
    assert!(repo.query_history(&too_deep, 50).is_err());
    let cli = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(t.path())
        .args(["--json", "query", "ancestors(@)", "--limit", "2"])
        .output()
        .unwrap();
    assert!(
        cli.status.success(),
        "{}",
        String::from_utf8_lossy(&cli.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&cli.stdout).unwrap();
    assert_eq!(value["query"]["total"], 3);
    assert_eq!(value["query"]["commits"].as_array().unwrap().len(), 2);
}
#[test]
fn query_returns_all_maximal_common_ancestors_in_a_criss_cross_history() {
    let t = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(t.path()).unwrap();
    let root = record(&repo, &[("source", b"x")], b"root");
    let body = repo
        .inspect_revision(&Revision::Commit(root))
        .unwrap()
        .commit;
    let node = |parents: Vec<ObjectId>, message: &[u8]| {
        let mut node = body.clone();
        node.parents = parents;
        node.message = message.to_vec();
        repo.pool()
            .put_metadata(&MetadataObject::Commit(node))
            .unwrap()
    };
    let left = node(vec![root], b"left parent");
    let right = node(vec![root], b"right parent");
    let a = node(vec![left, right], b"one merge");
    let b = node(vec![right, left], b"mirror merge");
    let result = repo.query_history(&format!("bases({a},{b})"), 50).unwrap();
    let bases: BTreeSet<_> = result
        .commits
        .into_iter()
        .map(|row| row.id.parse::<ObjectId>().unwrap())
        .collect();
    assert_eq!(bases, BTreeSet::from([left, right]));
    assert!(
        repo.query_history(&format!("bases(ancestors({a}),{b})"), 50)
            .is_err()
    );
}

#[test]
fn query_projects_exact_managed_revisions_into_ordinary_commit_sets() {
    use ravel::changes::RevisionCapture;

    let t = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(t.path()).unwrap();
    let base = record(&repo, &[("source", b"base")], b"baseline");
    let ambient = record(&repo, &[("outside", b"unrelated")], b"ordinary");
    let initial = repo
        .create_change("speedup", "scoped proposal", &Revision::Commit(base))
        .unwrap();
    let ids = |pattern: &str| {
        repo.query_history(pattern, 50)
            .unwrap()
            .commits
            .into_iter()
            .map(|row| row.id.parse::<ObjectId>().unwrap())
            .collect::<BTreeSet<_>>()
    };
    assert!(ids("range(change_base(speedup),change(speedup))").is_empty());
    let revise = |from, value: &[u8]| {
        fs::write(t.path().join("source"), value).unwrap();
        repo.revise_change(
            "speedup",
            RevisionCapture {
                include: vec!["source".parse().unwrap()],
                remove: vec![],
                author: Identity {
                    name: b"A".to_vec(),
                    email: b"a@example.test".to_vec(),
                    seconds: 10,
                    offset_minutes: 0,
                },
                message: "captured scoped work".into(),
                expected: from,
            },
        )
        .unwrap()
    };
    let first = revise(initial.current.id, b"first proposal");
    let revised = revise(first.id, b"second proposal");
    repo.rename_change("speedup", "tuned").unwrap();
    fs::write(t.path().join("source"), b"uncaptured user bytes").unwrap();
    assert_eq!(ids("change_base(tuned)"), BTreeSet::from([base]));
    assert_eq!(
        ids(&format!("change({})", initial.id)),
        BTreeSet::from([revised.proposed])
    );
    assert_eq!(
        ids(&format!("change_revision({})", first.id)),
        BTreeSet::from([first.proposed])
    );
    assert_eq!(
        ids("touches(source,range(change_base(tuned),change(tuned)))"),
        BTreeSet::from([first.proposed, revised.proposed])
    );
    assert_eq!(
        ids(&format!("union(change_revision({}),branch:main)", first.id)),
        BTreeSet::from([first.proposed, ambient])
    );
    assert_eq!(ids("branch:main"), BTreeSet::from([ambient]));
    assert_eq!(
        fs::read(t.path().join("source")).unwrap(),
        b"uncaptured user bytes"
    );
    for bad in [
        "change(speedup)".into(),
        "change_revision(tuned)".into(),
        format!("change_revision({})", revised.proposed),
    ] {
        assert!(repo.query_history(&bad, 50).is_err(), "{bad}");
    }
    let run = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(t.path())
        .args([
            "--json",
            "query",
            "intersect(ancestors(branch:main),ancestors(change(tuned)))",
            "--limit",
            "1",
        ])
        .output()
        .unwrap();
    assert!(run.status.success(), "{run:?}");
    let value: serde_json::Value = serde_json::from_slice(&run.stdout).unwrap();
    assert_eq!(value["query"]["total"], 1);
    assert_eq!(value["query"]["commits"][0]["id"], base.to_string());
}

#[test]
fn first_parent_history_resumes_across_empty_pages_without_following_a_moving_branch() {
    let t = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(t.path()).unwrap();
    let oldest = record(&repo, &[("tracked", b"original")], b"birth");
    let gap_start = record(&repo, &[("doc", b"start")], b"ignored 1");
    let gap_end = record(&repo, &[("doc", b"finish")], b"ignored 2");
    let top = record(&repo, &[("tracked", b"current")], b"chosen tip");
    let cli = |args: &[&str]| {
        let result = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(t.path())
            .args(["--json", "log"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        serde_json::from_slice::<serde_json::Value>(&result.stdout).unwrap()
    };
    let page = |from: &str, scan: &str| {
        cli(&[
            "--path",
            "tracked",
            "--limit",
            "20",
            "--scan-budget",
            scan,
            "--from",
            from,
        ])
    };
    let baseline = cli(&["--path", "tracked", "--from", &top.to_string()]);
    assert!(baseline.get("page").is_none());
    let first = page("@", "1");
    assert_eq!(first["page"]["anchor"], top.to_string());
    assert_eq!(first["page"]["examined"], 1);
    assert_eq!(first["page"]["next_anchor"], gap_end.to_string());
    let moved = record(&repo, &[("tracked", b"new")], b"concurrent branch move");
    assert_ne!(moved, top);
    let second = page(first["page"]["next_anchor"].as_str().unwrap(), "2");
    assert_eq!(second["page"]["examined"], 2);
    assert!(second["commits"].as_array().unwrap().is_empty());
    assert_eq!(second["page"]["next_anchor"], oldest.to_string());
    let third = page(second["page"]["next_anchor"].as_str().unwrap(), "10");
    assert_eq!(third["page"]["examined"], 1);
    assert!(third["page"]["next_anchor"].is_null());
    assert_eq!(
        first["commits"]
            .as_array()
            .unwrap()
            .iter()
            .chain(third["commits"].as_array().unwrap())
            .cloned()
            .collect::<Vec<_>>(),
        *baseline["commits"].as_array().unwrap()
    );
    let limited = cli(&[
        "--scan-budget",
        "10",
        "--limit",
        "1",
        "--from",
        &gap_end.to_string(),
    ]);
    assert_eq!(limited["page"]["examined"], 1);
    assert_eq!(limited["page"]["next_anchor"], gap_start.to_string());
    for args in [
        vec!["--scan-budget", "0"],
        vec!["--scan-budget", "1", "--all-parents"],
    ] {
        assert!(
            !Command::new(env!("CARGO_BIN_EXE_ravel"))
                .arg("--at")
                .arg(t.path())
                .args(["log"])
                .args(args)
                .output()
                .unwrap()
                .status
                .success()
        );
    }
}
