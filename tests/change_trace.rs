use ravel::{
    change_sets::ChangeSelection,
    change_trace::Presence,
    changes::RevisionCapture,
    format::{Commit, Identity, MetadataObject, Mode, TreeEntry},
    object::ObjectId,
    patch_identity::Relation,
    project::{ComponentSpec, Project},
    project_history::{ChangeSetExposureQuery, SnapshotChangeQuery},
    repository::Repository,
    selector::Revision,
    snapshots::SnapshotSelector,
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    process::Command,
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
    let trace = repo
        .trace_change(h.fix, &heads, false, 10_000, false)
        .unwrap();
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

fn cli(at: &Path, args: &[&str]) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(at)
        .arg("--json")
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn project_snapshots_report_exposure_through_cherry_picked_copies_and_reverts() {
    let family = tempfile::tempdir().unwrap();
    let engine_dir = family.path().join("engine");
    let project_dir = family.path().join("project");
    fs::create_dir(&engine_dir).unwrap();
    fs::create_dir(&project_dir).unwrap();
    let engine = Repository::initialize(&engine_dir).unwrap();
    let h = history(&engine);
    let main = "main".parse().unwrap();
    engine.compare_and_set_branch(&main, None, h.root).unwrap();
    let project = Project::initialize(&project_dir, "release-trace").unwrap();
    project
        .add_component(
            &engine,
            ComponentSpec {
                name: "engine".into(),
                mount: "engine".into(),
                role: "code".into(),
                requires: vec![],
            },
        )
        .unwrap();
    // Published release train, oldest first.
    let mut before = None;
    let mut snapshots = Vec::new();
    for selected in [h.root, h.pick, h.revert, h.main, h.picked_follow] {
        let pending = project
            .prepare_snapshot(
                &main,
                before,
                &BTreeMap::from([("engine".into(), Revision::Commit(selected))]),
            )
            .unwrap();
        let published = project.resume_snapshot(pending.operation).unwrap();
        before = Some(published.id);
        snapshots.push(published.id);
    }
    let trace = project
        .trace_change_in_snapshots(SnapshotChangeQuery {
            from: &SnapshotSelector::Ref(main.clone()),
            component: "engine",
            target: h.fix,
            fix: Some(h.follow),
            scan: 16,
            budget: 10_000,
            plan: false,
        })
        .unwrap();
    assert_eq!(trace.examined, 5);
    let rows: BTreeMap<_, _> = trace
        .rows
        .iter()
        .map(|row| {
            (
                row.snapshot.clone(),
                (
                    row.change.unwrap().presence,
                    row.by_ancestry,
                    row.fix.unwrap().presence,
                    row.exposed,
                ),
            )
        })
        .collect();
    let at = |i: usize| rows[&snapshots[i].to_string()];
    assert_eq!(at(0), (Presence::Absent, false, Presence::Absent, false));
    assert_eq!(at(1), (Presence::Carried, false, Presence::Absent, true));
    assert_eq!(at(2), (Presence::Reverted, false, Presence::Absent, false));
    assert_eq!(at(3), (Presence::Carried, true, Presence::Carried, false));
    assert_eq!(at(4), (Presence::Carried, false, Presence::Carried, false));
    // Ancestry alone sees only the main Snapshot; the trace sees the copies.
    let by_ancestry = project
        .query_snapshot_set(
            &format!("contains_commit(engine,{},ancestors(main))", h.fix),
            20,
        )
        .unwrap();
    assert_eq!(by_ancestry.total, 1);
    let exposed = project
        .query_snapshot_set(
            &format!(
                "minus(carries_change(engine,{},ancestors(main)),carries_change(engine,{},ancestors(main)))",
                h.fix, h.follow
            ),
            20,
        )
        .unwrap();
    assert_eq!(
        exposed
            .snapshots
            .iter()
            .map(|s| s.id.clone())
            .collect::<Vec<_>>(),
        vec![snapshots[1].to_string()]
    );
    // The CLI renders the same read-only report and moves nothing.
    let json = cli(
        &project_dir,
        &[
            "project",
            "trace-change",
            "--component",
            "engine",
            "--commit",
            &h.fix.to_string(),
            "--fix",
            &h.follow.to_string(),
        ],
    );
    let report = &json["snapshot_change_trace"];
    assert_eq!(report["examined"], 5);
    let exposed: Vec<_> = report["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["exposed"] == true)
        .map(|r| r["snapshot"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(exposed, vec![snapshots[1].to_string()]);
    assert_eq!(project.snapshot_ref(&main).unwrap(), Some(snapshots[4]));
    assert_eq!(engine.read_branch(&main).unwrap(), Some(h.root));
}

#[test]
fn change_set_exposure_counts_equivalent_backports_only_on_request() {
    let tmp = tempfile::tempdir().unwrap();
    let main = "main".parse().unwrap();
    let app_dir = tmp.path().join("app");
    fs::create_dir(&app_dir).unwrap();
    let app = Repository::initialize(&app_dir).unwrap();
    let original = lines("", &[]);
    fs::write(app_dir.join("lib.rs"), &original).unwrap();
    app.stage_files(vec!["lib.rs".parse().unwrap()]).unwrap();
    let initial = app
        .commit_staged(&main, who(), b"initial".to_vec())
        .unwrap();
    let project_dir = tmp.path().join("project");
    fs::create_dir(&project_dir).unwrap();
    let project = Project::initialize(&project_dir, "exposure").unwrap();
    project
        .add_component(
            &app,
            ComponentSpec {
                name: "app".into(),
                mount: "app".into(),
                role: "source".into(),
                requires: vec![],
            },
        )
        .unwrap();
    let pending = project
        .prepare_snapshot(&main, None, &BTreeMap::new())
        .unwrap();
    let safe = project.resume_snapshot(pending.operation).unwrap().id;
    // The fault lands on main after an unrelated header edit.
    fs::write(app_dir.join("lib.rs"), lines("// header\n", &[])).unwrap();
    app.stage_files(vec!["lib.rs".parse().unwrap()]).unwrap();
    app.commit_staged(&main, who(), b"header".to_vec()).unwrap();
    fs::write(app_dir.join("lib.rs"), lines("// header\n", &[(40, FIX)])).unwrap();
    app.stage_files(vec!["lib.rs".parse().unwrap()]).unwrap();
    let fault = app.commit_staged(&main, who(), b"fault".to_vec()).unwrap();
    // A managed backport Change copies the same edit onto the safe base.
    let change = app
        .create_change("backport", "copy of the fault", &Revision::Commit(initial))
        .unwrap();
    fs::write(app_dir.join("lib.rs"), lines("", &[(40, FIX)])).unwrap();
    let backport = app
        .revise_change(
            "backport",
            RevisionCapture {
                expected: change.current.id,
                include: vec!["lib.rs".parse().unwrap()],
                remove: vec![],
                author: who(),
                message: "backport".into(),
            },
        )
        .unwrap();
    let set = project
        .create_change_set(
            "release-backport",
            "backport proposal",
            &SnapshotSelector::Id(safe),
            &BTreeMap::from([(
                "app".to_owned(),
                ChangeSelection {
                    change: "backport".into(),
                    revision: Some(backport.id),
                },
            )]),
        )
        .unwrap();
    let query = |equivalent| ChangeSetExposureQuery {
        repository: app.info().id,
        target: fault,
        fix: None,
        before: None,
        scan: 16,
        limit: 16,
        equivalent,
    };
    // Ancestry: the backport does not descend from the fault Commit.
    assert!(
        project
            .change_set_exposure(query(false))
            .unwrap()
            .matches
            .is_empty()
    );
    let page = project.change_set_exposure(query(true)).unwrap();
    assert_eq!(page.matches.len(), 1);
    assert_eq!(page.matches[0].id, set.id);
    let pin = &page.matches[0].pins[0];
    assert_eq!(pin.commit, backport.proposed.to_string());
    let state = pin.presence.unwrap();
    assert_eq!(state.presence, Presence::Carried);
    assert_eq!(state.carrier, Some(backport.proposed));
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

#[test]
fn backport_status_classifies_every_upstream_commit_against_release_histories() {
    use ravel::backport_status::BackportStatus;
    let t = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(t.path()).unwrap();
    let h = history(&repo);
    let status = |release: ObjectId| -> BTreeMap<String, (BackportStatus, Option<String>)> {
        let report = repo
            .backport_status(h.main, release, 10_000, false)
            .unwrap();
        report
            .rows
            .into_iter()
            .map(|row| (row.subject, (row.status, row.via)))
            .collect()
    };
    let fixed = status(h.picked_follow);
    assert_eq!(
        fixed["fix"],
        (BackportStatus::Copied, Some(h.pick.to_string()))
    );
    assert_eq!(
        fixed["follow-up fix"],
        (BackportStatus::Copied, Some(h.picked_follow.to_string()))
    );
    assert_eq!(fixed["header"].0, BackportStatus::Missing);
    assert_eq!(fixed["later"].0, BackportStatus::Missing);
    assert_eq!(fixed.len(), 4);
    assert_eq!(status(h.squash)["fix"].0, BackportStatus::Contained);
    assert_eq!(status(h.revert)["fix"].0, BackportStatus::Reverted);
    assert_eq!(status(h.adapted)["fix"].0, BackportStatus::Partial);
    assert_eq!(status(h.root)["fix"].0, BackportStatus::Missing);
    // A release that already descends from upstream has nothing to classify.
    assert!(
        repo.backport_status(h.root, h.main, 10_000, false)
            .unwrap()
            .rows
            .is_empty()
    );
}

#[test]
fn project_backport_status_compares_each_changed_component_in_its_own_repository() {
    let family = tempfile::tempdir().unwrap();
    let make = |name: &str| {
        let path = family.path().join(name);
        fs::create_dir(&path).unwrap();
        path
    };
    let engine_dir = make("engine");
    let driver_dir = make("driver");
    let project_dir = make("project");
    let engine = Repository::initialize(&engine_dir).unwrap();
    let driver = Repository::initialize(&driver_dir).unwrap();
    let h = history(&engine);
    let fixed_driver = commit(&driver, &[("driver.c", "int x;\n")], vec![], "driver root");
    let main = "main".parse().unwrap();
    engine.compare_and_set_branch(&main, None, h.root).unwrap();
    driver
        .compare_and_set_branch(&main, None, fixed_driver)
        .unwrap();
    let project = Project::initialize(&project_dir, "release-audit").unwrap();
    for (name, repo) in [("engine", &engine), ("driver", &driver)] {
        project
            .add_component(
                repo,
                ComponentSpec {
                    name: name.into(),
                    mount: name.into(),
                    role: "code".into(),
                    requires: vec![],
                },
            )
            .unwrap();
    }
    let publish = |branch: &str, before, engine_pin: ObjectId| {
        let pending = project
            .prepare_snapshot(
                &branch.parse().unwrap(),
                before,
                &BTreeMap::from([("engine".into(), Revision::Commit(engine_pin))]),
            )
            .unwrap();
        project.resume_snapshot(pending.operation).unwrap().id
    };
    let upstream = publish("main", None, h.main);
    let release = publish("release", None, h.revert);
    let json = cli(
        &project_dir,
        &[
            "project",
            "backport-status",
            "--release",
            &release.to_string(),
            "--upstream",
            "main",
        ],
    );
    let status = &json["project_backport_status"];
    assert_eq!(status["unchanged"], serde_json::json!(["driver"]));
    let rows = status["components"][0]["report"]["rows"]
        .as_array()
        .unwrap();
    let fix = rows.iter().find(|r| r["subject"] == "fix").unwrap();
    assert_eq!(fix["status"], "reverted");
    assert_eq!(fix["via"], h.pick.to_string());
    assert_eq!(fix["reverted_by"], h.revert.to_string());
    let missing = cli(
        &project_dir,
        &[
            "project",
            "backport-status",
            "--release",
            &release.to_string(),
            "--upstream",
            &upstream.to_string(),
            "--only",
            "missing",
        ],
    );
    let rows = missing["project_backport_status"]["components"][0]["report"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["subject"].as_str().unwrap().to_owned())
        .collect::<BTreeSet<_>>();
    assert_eq!(
        rows,
        BTreeSet::from([
            "header".to_owned(),
            "later".to_owned(),
            "follow-up fix".to_owned()
        ])
    );
}

#[test]
fn replay_previews_say_where_a_missing_change_would_apply_without_writing() {
    use ravel::change_trace::ReplayOutcome;
    let t = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(t.path()).unwrap();
    let h = history(&repo);
    fn stored(dir: &Path) -> usize {
        fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .map(|p| {
                if p.is_dir() {
                    stored(&p)
                } else {
                    usize::from(
                        !p.to_string_lossy().ends_with("-wal")
                            && !p.to_string_lossy().ends_with("-shm"),
                    )
                }
            })
            .sum()
    }
    let pool_before = stored(&t.path().join(".ravel"));
    let heads = vec![
        ("base".to_owned(), h.root),
        ("release-revert".to_owned(), h.revert),
        ("release-adapted".to_owned(), h.adapted),
        ("release-pick".to_owned(), h.pick),
    ];
    let trace = repo
        .trace_change(h.fix, &heads, false, 10_000, true)
        .unwrap();
    let replay: BTreeMap<_, _> = trace
        .heads
        .iter()
        .map(|row| {
            (
                row.label.as_str(),
                row.replay.as_ref().map(|r| (r.outcome, r.exact)),
            )
        })
        .collect();
    // The fix replays onto the old base as an exact copy despite the shift.
    assert_eq!(replay["base"], Some((ReplayOutcome::Clean, Some(true))));
    assert_eq!(
        replay["release-revert"],
        Some((ReplayOutcome::Clean, Some(true)))
    );
    // The adapted copy rewrote the same lines: a conflict, not a guess.
    assert_eq!(
        replay["release-adapted"].unwrap().0,
        ReplayOutcome::Conflicted
    );
    // A history that already carries the change gets no preview.
    assert_eq!(replay["release-pick"], None);
    let report = repo
        .backport_status(h.main, h.adapted, 10_000, true)
        .unwrap();
    let rows: BTreeMap<_, _> = report
        .rows
        .iter()
        .map(|row| (row.subject.as_str(), row.replay.as_ref().map(|r| r.outcome)))
        .collect();
    assert_eq!(rows["fix"], Some(ReplayOutcome::Conflicted));
    assert_eq!(rows["later"], Some(ReplayOutcome::Clean));
    assert_eq!(rows["header"], Some(ReplayOutcome::Clean));
    // Previews never publish objects or refs.
    assert_eq!(stored(&t.path().join(".ravel")), pool_before);
    assert!(repo.branches().unwrap().is_empty());
}

#[test]
fn revision_patch_comparison_separates_rebases_from_content_changes() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let repo = Repository::initialize(root).unwrap();
    let main = "main".parse().unwrap();
    fs::write(root.join("lib.rs"), lines("", &[])).unwrap();
    repo.stage_files(vec!["lib.rs".parse().unwrap()]).unwrap();
    let base_one = repo.commit_staged(&main, who(), b"base".to_vec()).unwrap();
    let revise = |name: &str, base: ObjectId, text: String| {
        let change = repo
            .create_change(name, "overflow fix", &Revision::Commit(base))
            .unwrap();
        fs::write(root.join("lib.rs"), text).unwrap();
        repo.revise_change(
            name,
            RevisionCapture {
                expected: change.current.id,
                include: vec!["lib.rs".parse().unwrap()],
                remove: vec![],
                author: who(),
                message: name.into(),
            },
        )
        .unwrap()
    };
    let original = revise("original", base_one, lines("", &[(40, FIX)]));
    // The base moves on (an unrelated header), and the proposal is redone there.
    fs::write(root.join("lib.rs"), lines("// header\n", &[])).unwrap();
    repo.stage_files(vec!["lib.rs".parse().unwrap()]).unwrap();
    let base_two = repo
        .commit_staged(&main, who(), b"header".to_vec())
        .unwrap();
    let rebased = revise("rebased", base_two, lines("// header\n", &[(40, FIX)]));
    let same = repo
        .compare_revision_patches(original.id, rebased.id)
        .unwrap();
    assert!(same.same_patch && same.base_changed, "{same:?}");
    assert_eq!((same.kept, same.added.len(), same.removed.len()), (1, 0, 0));
    // A content change on top is visible as exact added fragments.
    let grown = revise(
        "grown",
        base_two,
        lines("// header\n", &[(40, FIX), (41, FOLLOW)]),
    );
    let diff = repo.compare_revision_patches(rebased.id, grown.id).unwrap();
    assert!(!diff.same_patch && !diff.base_changed);
    // Lines 40 and 41 are adjacent, so the grown edit is one new hunk.
    assert_eq!((diff.kept, diff.added.len(), diff.removed.len()), (0, 1, 1));
    // Tree comparison would report every proposal as different; the CLI
    // keeps that default and offers the patch view explicitly.
    let out = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(root)
        .args(["--json", "change", "compare", "--patch"])
        .arg(original.id.to_string())
        .arg(rebased.id.to_string())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["patch_comparison"]["same_patch"], true);
}

#[test]
fn change_set_overlap_flags_already_landed_copies_and_duplicate_proposals() {
    use ravel::backport_status::BackportStatus;
    let tmp = tempfile::tempdir().unwrap();
    let main = "main".parse().unwrap();
    let app_dir = tmp.path().join("app");
    fs::create_dir(&app_dir).unwrap();
    let app = Repository::initialize(&app_dir).unwrap();
    fs::write(app_dir.join("lib.rs"), lines("", &[])).unwrap();
    app.stage_files(vec!["lib.rs".parse().unwrap()]).unwrap();
    let initial = app
        .commit_staged(&main, who(), b"initial".to_vec())
        .unwrap();
    let project_dir = tmp.path().join("project");
    fs::create_dir(&project_dir).unwrap();
    let project = Project::initialize(&project_dir, "queue-hygiene").unwrap();
    project
        .add_component(
            &app,
            ComponentSpec {
                name: "app".into(),
                mount: "app".into(),
                role: "source".into(),
                requires: vec![],
            },
        )
        .unwrap();
    let pending = project
        .prepare_snapshot(&main, None, &BTreeMap::new())
        .unwrap();
    let safe = project.resume_snapshot(pending.operation).unwrap().id;
    // main moves on and receives the fix directly.
    fs::write(app_dir.join("lib.rs"), lines("// header\n", &[])).unwrap();
    app.stage_files(vec!["lib.rs".parse().unwrap()]).unwrap();
    app.commit_staged(&main, who(), b"header".to_vec()).unwrap();
    fs::write(app_dir.join("lib.rs"), lines("// header\n", &[(40, FIX)])).unwrap();
    app.stage_files(vec!["lib.rs".parse().unwrap()]).unwrap();
    let fixed = app.commit_staged(&main, who(), b"fix".to_vec()).unwrap();
    let pending = project
        .prepare_snapshot(
            &main,
            Some(safe),
            &BTreeMap::from([("app".to_owned(), Revision::Commit(fixed))]),
        )
        .unwrap();
    project.resume_snapshot(pending.operation).unwrap();
    // Three queued proposals on the old Snapshot: two copies of the fix
    // made independently, and one genuinely new edit.
    let propose = |change: &str, set: &str, text: String| {
        let created = app
            .create_change(change, "proposal", &Revision::Commit(initial))
            .unwrap();
        fs::write(app_dir.join("lib.rs"), text).unwrap();
        let revision = app
            .revise_change(
                change,
                RevisionCapture {
                    expected: created.current.id,
                    include: vec!["lib.rs".parse().unwrap()],
                    remove: vec![],
                    author: who(),
                    message: change.into(),
                },
            )
            .unwrap();
        project
            .create_change_set(
                set,
                "queued",
                &SnapshotSelector::Id(safe),
                &BTreeMap::from([(
                    "app".to_owned(),
                    ChangeSelection {
                        change: change.into(),
                        revision: Some(revision.id),
                    },
                )]),
            )
            .unwrap()
    };
    propose("fix-a", "backport-a", lines("", &[(40, FIX)]));
    propose("fix-b", "backport-b", lines("", &[(40, FIX)]));
    propose(
        "feature",
        "feature",
        lines("", &[(10, "let value_10 = 11;\n")]),
    );
    let report = project
        .change_set_overlap(&SnapshotSelector::Ref(main.clone()), 16, 10_000)
        .unwrap();
    let sets: BTreeMap<_, _> = report
        .sets
        .iter()
        .map(|s| {
            (
                s.name.as_str(),
                (s.fully_landed, s.components[0].report.rows[0].status),
            )
        })
        .collect();
    assert_eq!(sets["backport-a"], (true, BackportStatus::Copied));
    assert_eq!(sets["backport-b"], (true, BackportStatus::Copied));
    assert_eq!(sets["feature"], (false, BackportStatus::Missing));
    assert_eq!(report.duplicates.len(), 1);
    let names: BTreeSet<_> = report.duplicates[0]
        .members
        .iter()
        .map(|m| m.change_set.as_str())
        .collect();
    assert_eq!(names, BTreeSet::from(["backport-a", "backport-b"]));
    let json = cli(&project_dir, &["project", "change-set", "overlap"]);
    assert_eq!(
        json["change_set_overlap"]["duplicates"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn compound_backport_replays_successive_content_then_stops_without_publishing() {
    use ravel::{
        backport_status::BackportPreview, change_trace::ReplayOutcome, format::Kind,
        object::blob_id,
    };
    let temp = tempfile::tempdir().unwrap();
    let engine = temp.path().join("engine");
    let codec = temp.path().join("codec");
    let project_path = temp.path().join("project");
    for path in [&engine, &codec, &project_path] {
        fs::create_dir(path).unwrap();
    }
    let repo = Repository::initialize(&engine).unwrap();
    let companion = Repository::initialize(&codec).unwrap();
    let main = "main".parse().unwrap();
    let version = |parent: Option<ObjectId>, edits: &[(usize, &str)], message: &str| {
        commit(
            &repo,
            &[("lib.rs", &lines("", edits))],
            parent.into_iter().collect(),
            message,
        )
    };
    let base = version(None::<ObjectId>, &[], "base");
    let first = version(
        Some(base),
        &[(
            5,
            "first_fix();
",
        )],
        "prepare fix",
    );
    let second = version(
        Some(first),
        &[(
            5,
            "second_fix();
",
        )],
        "finish fix",
    );
    let conflict = version(
        Some(second),
        &[
            (
                5,
                "second_fix();
",
            ),
            (
                23,
                "upstream_conflict();
",
            ),
        ],
        "opposing change",
    );
    let later = version(
        Some(conflict),
        &[
            (
                5,
                "second_fix();
",
            ),
            (
                23,
                "upstream_conflict();
",
            ),
            (
                42,
                "later();
",
            ),
        ],
        "not reached",
    );
    let release = version(
        Some(base),
        &[
            (
                23,
                "release_conflict();
",
            ),
            (
                57,
                "release_only();
",
            ),
        ],
        "release changes",
    );
    repo.compare_and_set_branch(&main, None, release).unwrap();
    let qoi_pin = commit(
        &companion,
        &[(
            "qoi.c", "codec
",
        )],
        vec![],
        "independent",
    );
    companion
        .compare_and_set_branch(&main, None, qoi_pin)
        .unwrap();
    let project = Project::initialize(&project_path, "series").unwrap();
    for (name, owner) in [("engine", &repo), ("codec", &companion)] {
        project
            .add_component(
                owner,
                ComponentSpec {
                    name: name.into(),
                    mount: format!("src/{name}"),
                    role: "source".into(),
                    requires: Vec::new(),
                },
            )
            .unwrap();
    }
    let published = |old, overrides: &BTreeMap<String, Revision>| {
        let queued = project.prepare_snapshot(&main, old, overrides).unwrap();
        project.resume_snapshot(queued.operation).unwrap().id
    };
    let release_pin = published(None, &BTreeMap::new());
    let upstream_pin = published(
        Some(release_pin),
        &BTreeMap::from([("engine".into(), Revision::Commit(later))]),
    );
    fs::rename(&codec, temp.path().join("codec-offline")).unwrap();
    let individual = repo.backport_status(later, release, 100, true).unwrap();
    assert_eq!(
        individual
            .rows
            .iter()
            .find(|row| row.commit == second.to_string())
            .unwrap()
            .replay
            .as_ref()
            .unwrap()
            .outcome,
        ReplayOutcome::Conflicted,
    );
    let before = repo.branches().unwrap();
    let projected = repo
        .backport_status_with_preview(later, release, 100, BackportPreview::Series)
        .unwrap()
        .series
        .unwrap();
    assert_eq!(projected.completed, 2);
    assert_eq!(projected.considered, 4);
    assert_eq!(projected.remaining, 2);
    assert_eq!(
        projected
            .steps
            .iter()
            .map(|step| step.source.parse().unwrap())
            .collect::<Vec<ObjectId>>(),
        [first, second, conflict]
    );
    assert_eq!(
        projected.steps[1].before_tree,
        projected.steps[0].after_tree.as_deref().unwrap()
    );
    assert_eq!(projected.steps[2].outcome, ReplayOutcome::Conflicted);
    assert_eq!(projected.steps[2].conflicts[0].path, "lib.rs");
    let expected_bytes = lines(
        "",
        &[
            (
                5,
                "second_fix();
",
            ),
            (
                23,
                "release_conflict();
",
            ),
            (
                57,
                "release_only();
",
            ),
        ],
    );
    let expected_root = MetadataObject::Tree(vec![TreeEntry {
        mode: Mode::File,
        name: b"lib.rs".to_vec(),
        child: blob_id(expected_bytes.as_bytes()),
    }])
    .id()
    .unwrap();
    assert_eq!(projected.prefix_tree, expected_root.to_string());
    assert!(repo.pool().get_metadata(expected_root, Kind::Tree).is_err());
    assert_eq!(repo.branches().unwrap(), before);
    assert_eq!(project.snapshot_ref(&main).unwrap(), Some(upstream_pin));
    let across = project
        .backport_status_with_preview(
            &SnapshotSelector::Id(release_pin),
            &SnapshotSelector::Id(upstream_pin),
            100,
            BackportPreview::Series,
        )
        .unwrap();
    assert_eq!(across.unchanged, ["codec"]);
    assert_eq!(across.components.len(), 1);
    assert_eq!(
        across.components[0]
            .report
            .series
            .as_ref()
            .unwrap()
            .prefix_tree,
        projected.prefix_tree
    );

    let h = history(&repo);
    let excludes = repo
        .backport_status_with_preview(h.main, h.revert, 100, BackportPreview::Series)
        .unwrap()
        .series
        .unwrap();
    assert!(excludes.reverted_excluded > 0);
    assert!(
        excludes
            .steps
            .iter()
            .all(|step| step.source != h.fix.to_string())
    );
}
