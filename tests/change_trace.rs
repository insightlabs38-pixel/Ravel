use ravel::{
    change_trace::Presence,
    format::{Commit, Identity, MetadataObject, Mode, TreeEntry},
    object::ObjectId,
    patch_identity::Relation,
    repository::Repository,
    selector::Revision,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

fn who() -> Identity {
    Identity {
        name: b"Fixture".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 2026,
        offset_minutes: 0,
    }
}

/// Write one Commit whose Tree holds the given files, without a worktree.
fn commit(
    repo: &Repository,
    files: &[(&str, &str)],
    parents: Vec<ObjectId>,
    msg: &str,
) -> ObjectId {
    let mut entries: Vec<TreeEntry> = files
        .iter()
        .map(|(name, text)| TreeEntry {
            name: name.as_bytes().to_vec(),
            mode: Mode::File,
            child: repo
                .pool()
                .put_blob(text.as_bytes(), text.len() as u64)
                .unwrap(),
        })
        .collect();
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    let tree = repo
        .pool()
        .put_metadata(&MetadataObject::Tree(entries))
        .unwrap();
    repo.pool()
        .put_metadata(&MetadataObject::Commit(Commit {
            git_witness: None,
            root: tree,
            parents,
            author: who(),
            committer: who(),
            message: msg.as_bytes().to_vec(),
        }))
        .unwrap()
}

fn lines(header: &str, edits: &[(usize, &str)]) -> String {
    let mut out = String::from(header);
    for i in 0..60 {
        match edits.iter().find(|(at, _)| *at == i) {
            Some((_, text)) => out.push_str(text),
            None => out.push_str(&format!("let value_{i} = compute({i});\n")),
        }
    }
    out
}

const FIX: &str = "let value_40 = compute_checked(40).expect(\"bounded\");\nguard(40);\n";
const ADAPTED: &str =
    "let value_40 = compute_checked(40).expect(\"bounded\");\nguard_release(40);\n";
const FOLLOW: &str = "let value_41 = compute_checked(41).expect(\"bounded\");\n";

struct History {
    root: ObjectId,
    fix: ObjectId,
    main: ObjectId,
    follow: ObjectId,
    pick: ObjectId,
    squash: ObjectId,
    revert: ObjectId,
    adapted: ObjectId,
    picked_follow: ObjectId,
}

/// main: root -> header -> fix -> later -> follow-up fix
/// release copies made from root at a different line offset.
fn history(repo: &Repository) -> History {
    let notes = "release notes\n";
    let root = commit(
        repo,
        &[("lib.rs", &lines("", &[])), ("NOTES", notes)],
        vec![],
        "root",
    );
    let header = "// header added on main only\n";
    let h = commit(
        repo,
        &[("lib.rs", &lines(header, &[])), ("NOTES", notes)],
        vec![root],
        "header",
    );
    let fix = commit(
        repo,
        &[("lib.rs", &lines(header, &[(40, FIX)])), ("NOTES", notes)],
        vec![h],
        "fix",
    );
    let later = commit(
        repo,
        &[
            (
                "lib.rs",
                &lines(header, &[(5, "let value_5 = 5;\n"), (40, FIX)]),
            ),
            ("NOTES", notes),
        ],
        vec![fix],
        "later",
    );
    let follow = commit(
        repo,
        &[
            (
                "lib.rs",
                &lines(
                    header,
                    &[(5, "let value_5 = 5;\n"), (40, FIX), (41, FOLLOW)],
                ),
            ),
            ("NOTES", notes),
        ],
        vec![later],
        "follow-up fix",
    );
    let pick = commit(
        repo,
        &[("lib.rs", &lines("", &[(40, FIX)])), ("NOTES", notes)],
        vec![root],
        "pick",
    );
    let squash = commit(
        repo,
        &[
            ("lib.rs", &lines("", &[(40, FIX)])),
            ("NOTES", "release notes\nbackported fix\n"),
        ],
        vec![root],
        "squash",
    );
    let revert = commit(
        repo,
        &[("lib.rs", &lines("", &[])), ("NOTES", notes)],
        vec![pick],
        "revert",
    );
    let adapted = commit(
        repo,
        &[("lib.rs", &lines("", &[(40, ADAPTED)])), ("NOTES", notes)],
        vec![root],
        "adapted",
    );
    let picked_follow = commit(
        repo,
        &[
            ("lib.rs", &lines("", &[(40, FIX), (41, FOLLOW)])),
            ("NOTES", notes),
        ],
        vec![pick],
        "picked follow-up",
    );
    History {
        root,
        fix,
        main: follow,
        follow,
        pick,
        squash,
        revert,
        adapted,
        picked_follow,
    }
}

#[test]
fn repository_trace_names_exact_copies_squashes_reverts_and_adapted_copies() {
    let t = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(t.path()).unwrap();
    let h = history(&repo);
    let heads = vec![
        ("main".to_owned(), h.main),
        ("release-pick".to_owned(), h.pick),
        ("release-squash".to_owned(), h.squash),
        ("release-revert".to_owned(), h.revert),
        ("release-adapted".to_owned(), h.adapted),
        ("release-fixed".to_owned(), h.picked_follow),
        ("base".to_owned(), h.root),
    ];
    let trace = repo.trace_change(h.fix, &heads, false, 10_000).unwrap();
    let presence: BTreeMap<_, _> = trace
        .heads
        .iter()
        .map(|row| (row.label.as_str(), (row.state.presence, row.by_ancestry)))
        .collect();
    assert_eq!(presence["main"], (Presence::Carried, true));
    assert_eq!(presence["release-pick"], (Presence::Carried, false));
    assert_eq!(presence["release-squash"], (Presence::Carried, false));
    assert_eq!(presence["release-revert"], (Presence::Reverted, false));
    assert_eq!(presence["release-adapted"], (Presence::Partial, false));
    assert_eq!(presence["release-fixed"], (Presence::Carried, false));
    assert_eq!(presence["base"], (Presence::Absent, false));
    let relations: BTreeMap<_, _> = trace
        .carriers
        .iter()
        .map(|row| (row.commit.clone(), row.relation))
        .collect();
    assert_eq!(relations[&h.fix.to_string()], Relation::Same);
    assert_eq!(relations[&h.pick.to_string()], Relation::Equivalent);
    assert_eq!(relations[&h.squash.to_string()], Relation::Contains);
    assert_eq!(relations[&h.revert.to_string()], Relation::Reverts);
    assert_eq!(relations[&h.adapted.to_string()], Relation::Similar);
    // The follow-up touches the same path but carries none of the fix.
    assert!(!relations.contains_key(&h.follow.to_string()));
    // The pick and the fix differ in Commit and Tree but share one identity.
    let a = repo.patch_signature(h.fix).unwrap();
    let b = repo.patch_signature(h.pick).unwrap();
    assert_eq!(a.identity, b.identity);
    assert_ne!(repo.patch_signature(h.revert).unwrap().identity, a.identity);
    assert_eq!(
        repo.patch_signature(h.revert).unwrap().identity,
        a.inverse_identity
    );
    // Each Commit is resolved once even though seven heads share history.
    assert!(trace.stats.commits <= 11, "{:?}", trace.stats);
    assert!(
        trace.stats.signatures < trace.stats.commits,
        "{:?}",
        trace.stats
    );
}

#[test]
fn history_queries_select_carriers_equivalents_and_reverts() {
    let t = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(t.path()).unwrap();
    let h = history(&repo);
    let all = format!(
        "union(union(ancestors({}),ancestors({})),union(union(ancestors({}),ancestors({})),ancestors({})))",
        h.main, h.revert, h.squash, h.adapted, h.picked_follow
    );
    let eval = |q: String| -> BTreeSet<String> {
        repo.query_history(&q, 100)
            .unwrap()
            .commits
            .into_iter()
            .map(|row| row.id)
            .collect()
    };
    let ids = |list: &[ObjectId]| {
        list.iter()
            .map(ToString::to_string)
            .collect::<BTreeSet<_>>()
    };
    assert_eq!(
        eval(format!("carries({},{all})", h.fix)),
        ids(&[h.fix, h.pick, h.squash])
    );
    assert_eq!(eval(format!("equivalent({},{all})", h.fix)), ids(&[h.pick]));
    assert_eq!(eval(format!("reverts({},{all})", h.fix)), ids(&[h.revert]));
    // Composes with the existing set algebra: copies outside main's ancestry.
    assert_eq!(
        eval(format!(
            "minus(carries({},{all}),ancestors({}))",
            h.fix, h.main
        )),
        ids(&[h.pick, h.squash])
    );
    assert!(
        repo.query_history(&format!("carries(union({},{}),{all})", h.fix, h.pick), 10)
            .is_err()
    );
}

/// Export every reachable Commit's patch identity for an independent
/// comparison with `git patch-id` (see `scripts/patch-identity-git-baseline.py`).
#[test]
#[ignore = "real-history export; set RAVEL_IDENTITY_REPO and RAVEL_IDENTITY_OUT"]
fn export_patch_identities_for_git_baseline() {
    use std::io::Write;
    let root = std::env::var_os("RAVEL_IDENTITY_REPO").expect("native repository");
    let out = std::env::var_os("RAVEL_IDENTITY_OUT").expect("output TSV");
    let repo = Repository::open(Path::new(&root)).unwrap();
    let mut pending: Vec<ObjectId> = repo
        .trace_default_heads()
        .unwrap()
        .into_iter()
        .map(|(_, id)| id)
        .collect();
    let mut seen = BTreeSet::new();
    let mut file = std::io::BufWriter::new(fs::File::create(out).unwrap());
    let started = std::time::Instant::now();
    while let Some(id) = pending.pop() {
        if !seen.insert(id) {
            continue;
        }
        let info = repo.inspect_revision(&Revision::Commit(id)).unwrap();
        pending.extend(info.commit.parents.iter().copied());
        let git = ravel::git_exchange::recorded_git_ids(&repo, id)
            .unwrap()
            .into_iter()
            .map(|row| row.git)
            .next()
            .unwrap_or_default();
        let signature = repo.patch_signature(id).unwrap();
        writeln!(
            file,
            "{id}\t{git}\t{}\t{}\t{}\t{}",
            signature.identity,
            signature.inverse_identity,
            signature.fragments.len(),
            u8::from(signature.merge)
        )
        .unwrap();
    }
    eprintln!("{} commits in {:?}", seen.len(), started.elapsed());
}
