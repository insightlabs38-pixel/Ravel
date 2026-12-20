use ravel::{
    format::{Commit, Identity, MetadataObject, Mode, TreeEntry},
    graph::HistoryQuery,
    object::ObjectId,
    repository::Repository,
    selector::Revision,
};
use std::{path::Path, process::Command};

fn store_commit(
    repo: &Repository,
    parents: &[ObjectId],
    tracked: &[u8],
    secondary: &[u8],
    name: &str,
    seconds: i64,
) -> ObjectId {
    let entries = [(b"file".to_vec(), tracked), (b"other".to_vec(), secondary)]
        .into_iter()
        .map(|(name, bytes)| TreeEntry {
            name,
            mode: Mode::File,
            child: repo.pool().put_blob(bytes, bytes.len() as u64).unwrap(),
        })
        .collect();
    let root = repo
        .pool()
        .put_metadata(&MetadataObject::Tree(entries))
        .unwrap();
    let who = Identity {
        name: b"A".to_vec(),
        email: b"a@example.test".to_vec(),
        seconds,
        offset_minutes: 0,
    };
    repo.pool()
        .put_metadata(&MetadataObject::Commit(Commit {
            git_witness: None,
            root,
            parents: parents.to_vec(),
            message: name.as_bytes().to_vec(),
            author: who.clone(),
            committer: who,
        }))
        .unwrap()
}

fn cli(root: &Path, args: &[&str]) -> serde_json::Value {
    let out = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--json")
        .arg("--at")
        .arg(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn all_maximal_merge_bases_survive_criss_cross_and_clock_reversal() {
    let dir = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(dir.path()).unwrap();
    let base = store_commit(&repo, &[], b"base", b"base", "root", 300);
    let left = store_commit(&repo, &[base], b"left", b"base", "left", 200);
    let right = store_commit(&repo, &[base], b"base", b"right", "right", 100);
    let merge_l = store_commit(&repo, &[left, right], b"left", b"right", "merge l", 40);
    let merge_r = store_commit(&repo, &[right, left], b"left", b"right", "merge r", 30);
    let rootless = store_commit(&repo, &[], b"diff", b"base", "unrelated", 20);
    let rev = Revision::Commit;
    assert_eq!(
        repo.merge_bases(&rev(left), &rev(right)).unwrap(),
        vec![base]
    );
    assert_eq!(
        repo.merge_bases(&rev(merge_l), &rev(left)).unwrap(),
        vec![left]
    );
    assert_eq!(
        repo.merge_bases(&rev(merge_l), &rev(merge_l)).unwrap(),
        vec![merge_l]
    );
    let mut two = vec![left, right];
    two.sort_unstable();
    assert_eq!(repo.merge_bases(&rev(merge_l), &rev(merge_r)).unwrap(), two);
    assert!(
        repo.merge_bases(&rev(left), &rev(rootless))
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        cli(
            dir.path(),
            &["merge-base", &merge_l.to_string(), &merge_r.to_string()]
        )["bases"],
        serde_json::json!(two.iter().map(ToString::to_string).collect::<Vec<_>>())
    );

    let start = rev(merge_l);
    let list = |path, all| {
        repo.history(HistoryQuery {
            start: Some(&start),
            path,
            all_parents: all,
            limit: 10,
        })
        .unwrap()
        .into_iter()
        .map(|(id, _)| id)
        .collect::<Vec<_>>()
    };
    assert_eq!(list(None, false), vec![merge_l, left, base]);
    let walk = list(None, true);
    assert_eq!(walk[0], merge_l);
    assert_eq!(walk.len(), 4);
    for id in [left, right, base] {
        assert!(walk.contains(&id));
    }
    let file = "file".parse().unwrap();
    assert_eq!(list(Some(&file), false), vec![left, base]);
    assert_eq!(list(Some(&file), true), vec![merge_l, left, base]);
    let log = cli(
        dir.path(),
        &[
            "log",
            "--from",
            &merge_l.to_string(),
            "--path",
            "file",
            "--all-parents",
            "--limit",
            "1",
        ],
    );
    assert!(log.to_string().contains(&merge_l.to_string()));
    assert!(!log.to_string().contains("\"message\":\"left\""));
}

#[test]
fn relative_selectors_keep_exact_parent_order_and_bound_work() {
    let dir = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(dir.path()).unwrap();
    let base = store_commit(&repo, &[], b"root", b"", "root", 300);
    let left = store_commit(&repo, &[base], b"left", b"", "left", 1);
    let right = store_commit(&repo, &[base], b"right", b"", "right", 2);
    let tip = store_commit(&repo, &[left, right], b"merge", b"", "merge", 0);
    repo.compare_and_set_branch(&"main".parse().unwrap(), None, tip)
        .unwrap();
    for (selector, expected) in [
        ("@^2", right),
        ("branch:main~", left),
        ("@~0^1", left),
        ("main^2~1", base),
        ("main~2", base),
    ] {
        assert_eq!(
            cli(dir.path(), &["show", selector])["id"],
            expected.to_string()
        );
    }
    assert_eq!(
        cli(dir.path(), &["show", &format!("commit:{tip}^2")])["id"],
        right.to_string()
    );
    for selector in [
        "^",
        "main^0",
        "main~文",
        "main~50001~50000",
        "main~99999999999999999999999999999",
    ] {
        assert!(selector.parse::<Revision>().is_err(), "{selector}");
    }
    for selector in ["main~3", "main^3"] {
        let err = repo
            .inspect_revision(&selector.parse().unwrap())
            .unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
    }
}
