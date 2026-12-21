use ravel::{format::Identity, repository::Repository, selector::Revision};
use std::{fs, process::Command};

#[test]
fn exact_json_diff_ignores_spelling_order_but_preserves_value_and_pointer_semantics() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let repo = Repository::initialize(root).unwrap();
    let branch = "main".parse().unwrap();
    let who = Identity {
        name: b"A".to_vec(),
        email: b"a@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let save = |data: &str| {
        fs::write(root.join("data.json"), data).unwrap();
        repo.stage_files(vec!["data.json".parse().unwrap()])
            .unwrap();
        repo.commit_staged(&branch, who.clone(), data.as_bytes().to_vec())
            .unwrap()
    };
    let before = save(r#"{"a/b": {"~": 1},"list":[1,2],"gone":true}"#);
    let reordered = save(r#"{"gone": true,"list":[1,2], "a/b":{"~":1}}"#);
    let after = save(r#"{"a/b":{"~":2},"list":[2,1],"added":null}"#);
    let bad = save(r#"{"a":1,"a":2}"#);
    let fraction = save(r#"{"n":9007199254740992.01}"#);
    let path = "data.json".parse().unwrap();
    fs::write(root.join("data.json"), b"dirty").unwrap();
    assert!(
        repo.diff_json(
            &Revision::Commit(before),
            &Revision::Commit(reordered),
            &path
        )
        .unwrap()
        .changes
        .is_empty()
    );
    assert!(
        !repo
            .diff(
                ravel::diff::Comparison::Revisions(
                    &Revision::Commit(before),
                    &Revision::Commit(reordered)
                ),
                true,
            )
            .unwrap()
            .is_empty(),
        "ordinary text diff still reports the byte change"
    );
    assert!(
        repo.diff_json(
            &Revision::Commit(before),
            &Revision::Commit(after),
            &"missing.json".parse().unwrap()
        )
        .is_err()
    );
    let out = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--json")
        .arg("--at")
        .arg(root)
        .args([
            "diff-json",
            "data.json",
            "--from",
            &before.to_string(),
            "--to",
            &after.to_string(),
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let decoded: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let rows = decoded["diff"]["changes"].as_array().unwrap();
    let edits: Vec<_> = rows
        .iter()
        .map(|row| {
            (
                row["pointer"].as_str().unwrap(),
                row["operation"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        edits,
        [
            ("/a~1b/~0", "replace"),
            ("/added", "add"),
            ("/gone", "remove"),
            ("/list", "replace")
        ]
    );
    assert!(rows[1]["after"].is_null());
    assert_eq!(rows[3]["before"], serde_json::json!([1, 2]));
    assert_eq!(rows[3]["after"], serde_json::json!([2, 1]));
    for (id, expected) in [(bad, "duplicate JSON"), (fraction, "use text diff")] {
        assert!(
            repo.diff_json(&Revision::Commit(before), &Revision::Commit(id), &path)
                .unwrap_err()
                .to_string()
                .contains(expected)
        );
    }
    assert_eq!(fs::read(root.join("data.json")).unwrap(), b"dirty");
    assert_eq!(repo.read_branch(&branch).unwrap(), Some(fraction));
}

#[test]
fn three_way_json_plan_resolves_disjoint_fields_without_hiding_overlap_or_writing() {
    use ravel::format::{Commit, MetadataObject, Mode, TreeEntry};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let repo = Repository::initialize(root).unwrap();
    let who = Identity {
        name: b"A".to_vec(),
        email: b"a@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let make = |data: &[u8], parent| {
        let blob = repo.pool().put_blob(data, data.len() as u64).unwrap();
        let tree = repo
            .pool()
            .put_metadata(&MetadataObject::Tree(vec![TreeEntry {
                name: b"data.json".to_vec(),
                mode: Mode::File,
                child: blob,
            }]))
            .unwrap();
        repo.pool()
            .put_metadata(&MetadataObject::Commit(Commit {
                git_witness: None,
                root: tree,
                parents: Option::into_iter(parent).collect(),
                author: who.clone(),
                committer: who.clone(),
                message: data.to_vec(),
            }))
            .unwrap()
    };
    let base = make(br#"{"left":0,"right":0,"keep":null,"list":[0]}"#, None);
    let ours = make(br#"{"left":1,"right":0,"list":[1]}"#, Some(base));
    let independent = make(
        br#"{"left":0,"right":2,"keep":null,"list":[0]}"#,
        Some(base),
    );
    let overlap = make(br#"{"left":2,"right":0,"keep":1,"list":[2]}"#, Some(base));
    let main = "main".parse().unwrap();
    repo.compare_and_set_branch(&main, None, ours).unwrap();
    fs::write(root.join("data.json"), b"working only").unwrap();
    let count = repo.operations(100).unwrap().len();
    let ordinary = repo.plan_merge(&Revision::Commit(independent)).unwrap();
    assert_eq!(ordinary.conflicts.len(), 1);
    let plan = |id| {
        let result = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--json")
            .arg("--at")
            .arg(root)
            .args([
                "merge-json-plan",
                "data.json",
                "--base",
                &base.to_string(),
                "--ours",
                &ours.to_string(),
                "--theirs",
                &ravel::object::ObjectId::to_string(&id),
            ])
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        serde_json::from_slice::<serde_json::Value>(&result.stdout).unwrap()
    };
    let clean = plan(independent);
    assert_eq!(clean["applied"], false);
    assert_eq!(
        clean["plan"]["merged"],
        serde_json::json!({"left":1,"right":2,"list":[1]})
    );
    assert_eq!(clean["plan"]["conflicts"], serde_json::json!([]));
    let protected = plan(overlap);
    assert!(protected["plan"]["merged"].is_null());
    let conflicts = protected["plan"]["conflicts"].as_array().unwrap();
    assert_eq!(conflicts.len(), 3);
    assert_eq!(conflicts[0]["pointer"], "/keep");
    assert_eq!(conflicts[0]["reason"], "delete_modify");
    assert_eq!(conflicts[0]["base"]["present"], true);
    assert!(conflicts[0]["base"]["value"].is_null());
    assert_eq!(conflicts[0]["ours"]["present"], false);
    assert_eq!(conflicts[1]["reason"], "overlapping_value");
    assert_eq!(conflicts[2]["reason"], "array_changed");
    assert_eq!(repo.operations(100).unwrap().len(), count);
    assert_eq!(repo.read_branch(&main).unwrap(), Some(ours));
    assert_eq!(fs::read(root.join("data.json")).unwrap(), b"working only");
    #[cfg(unix)]
    {
        let cli = |args: &[&str]| {
            Command::new(env!("CARGO_BIN_EXE_ravel"))
                .arg("--json")
                .arg("--at")
                .arg(root)
                .arg("merge")
                .args(args)
                .output()
                .unwrap()
        };
        let start = cli(&[&overlap.to_string()]);
        assert!(!start.status.success());
        assert!(repo.pending_merge().unwrap().is_some());
        let refused = cli(&["--resolve-json", "data.json"]);
        assert!(!refused.status.success());
        assert!(String::from_utf8_lossy(&refused.stderr).contains("no resolution was recorded"));
        assert!(
            repo.pending_merge().unwrap().unwrap().conflicts[0]
                .custom
                .is_none()
        );
        assert!(cli(&["--abort"]).status.success());

        assert!(!cli(&[&independent.to_string()]).status.success());
        let resolved = cli(&["--resolve-json", "data.json"]);
        assert!(resolved.status.success(), "{resolved:?}");
        assert!(
            repo.pending_merge().unwrap().unwrap().conflicts[0]
                .custom
                .is_some()
        );
        assert_eq!(fs::read(root.join("data.json")).unwrap(), b"working only");
        let finish = [
            "--continue",
            "--message",
            "Finalize explicitly selected JSON",
            "--author-name",
            "A",
            "--author-email",
            "a@example.test",
        ];
        assert!(!cli(&finish).status.success());
        fs::write(
            root.join("data.json"),
            br#"{"left":1,"right":0,"list":[1]}"#,
        )
        .unwrap();
        let finished = cli(&finish);
        assert!(finished.status.success(), "{finished:?}");
        let merged: serde_json::Value =
            serde_json::from_slice(&fs::read(root.join("data.json")).unwrap()).unwrap();
        assert_eq!(merged, serde_json::json!({"left":1,"right":2,"list":[1]}));
        assert!(repo.pending_merge().unwrap().is_none());
    }
}

#[cfg(any(unix, windows))]
#[test]
fn selected_json_conflicts_are_resolved_together_or_not_at_all() {
    use ravel::{
        format::{Commit, MetadataObject, Mode, TreeEntry},
        object::blob_id,
        selector::Revision,
    };
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let repo = Repository::initialize(root).unwrap();
    let who = Identity {
        name: b"JSON batch".to_vec(),
        email: b"batch@example.test".to_vec(),
        seconds: 19,
        offset_minutes: 0,
    };
    let make = |texts: [&[u8]; 3], parent| {
        let mut entries = Vec::new();
        for (name, bytes) in ["a.json", "b.json", "blocked.json"].into_iter().zip(texts) {
            let child = repo.pool().put_blob(bytes, bytes.len() as u64).unwrap();
            entries.push(TreeEntry {
                name: name.as_bytes().to_vec(),
                mode: Mode::File,
                child,
            });
        }
        let tree = repo
            .pool()
            .put_metadata(&MetadataObject::Tree(entries))
            .unwrap();
        repo.pool()
            .put_metadata(&MetadataObject::Commit(Commit {
                git_witness: None,
                root: tree,
                parents: Option::into_iter(parent).collect(),
                author: who.clone(),
                committer: who.clone(),
                message: b"exact JSON fixture".to_vec(),
            }))
            .unwrap()
    };
    let old = br#"{"left":0,"right":0}"#;
    let edited = br#"{"left":1,"right":0}"#;
    let base = make([old; 3], None);
    let new = make([edited; 3], Some(base));
    let side = make(
        [
            br#"{"left":0,"right":2}"#,
            br#"{"left":0,"right":3}"#,
            br#"{"left":9,"right":0}"#,
        ],
        Some(base),
    );
    let main = "main".parse().unwrap();
    repo.compare_and_set_branch(&main, None, new).unwrap();
    for file in ["a.json", "b.json", "blocked.json"] {
        fs::write(root.join(file), edited).unwrap();
    }
    let cli = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(root)
            .args(["--json", "merge"])
            .args(args)
            .output()
            .unwrap()
    };
    let target = side.to_string();
    assert!(!cli(&[&target]).status.success());
    let pending = repo.pending_merge().unwrap().unwrap();
    assert_eq!(pending.conflicts.len(), 3);
    let expected = b"{\n  \"left\": 1,\n  \"right\": 2\n}\n";
    assert!(repo.pool().verify_blob(blob_id(expected)).is_err());
    for group in [
        ["--resolve-json", "a.json", "--resolve-json", "blocked.json"],
        ["--resolve-json", "a.json", "--resolve-json", "a.json"],
        ["--resolve-json", "a.json", "--resolve-json", "missing.json"],
    ] {
        let outcome = cli(&group);
        assert!(!outcome.status.success(), "{group:?}: {outcome:?}");
        let current = repo.pending_merge().unwrap().unwrap();
        assert_eq!(current.operation, pending.operation);
        assert!(
            current
                .conflicts
                .iter()
                .all(|row| row.choice.is_none() && row.custom.is_none())
        );
        assert!(repo.pool().verify_blob(blob_id(expected)).is_err());
    }
    let result = cli(&["--resolve-json", "b.json", "--resolve-json", "a.json"]);
    assert!(result.status.success(), "{result:?}");
    let reopened = Repository::open(root).unwrap();
    let current = reopened.pending_merge().unwrap().unwrap();
    assert_eq!(current.operation, pending.operation);
    assert_eq!(current.conflicts[0].custom.unwrap().1, blob_id(expected));
    assert!(current.conflicts[1].custom.is_some());
    assert!(current.conflicts[2].custom.is_none());
    assert_eq!(fs::read(root.join("a.json")).unwrap(), edited);
    assert_eq!(fs::read(root.join("b.json")).unwrap(), edited);
    assert_eq!(reopened.read_branch(&main).unwrap(), Some(new));
    assert!(cli(&["--ours", "blocked.json"]).status.success());
    let done = cli(&[
        "--continue",
        "-m",
        "Batch resolve",
        "--author-name",
        "Fixture",
        "--author-email",
        "fixture@example.test",
    ]);
    assert!(done.status.success(), "{done:?}");
    let tip = reopened.read_branch(&main).unwrap().unwrap();
    assert_eq!(
        reopened
            .inspect_revision(&Revision::Commit(tip))
            .unwrap()
            .commit
            .parents,
        [new, side]
    );
    assert_eq!(fs::read(root.join("a.json")).unwrap(), expected);
    assert_eq!(
        fs::read(root.join("b.json")).unwrap(),
        b"{\n  \"left\": 1,\n  \"right\": 3\n}\n"
    );
    assert_eq!(fs::read(root.join("blocked.json")).unwrap(), edited);
    reopened.verify(true).unwrap();
}

#[cfg(any(unix, windows))]
#[test]
fn ordered_keyed_json_rows_resolve_disjoint_fields_without_hiding_conflicts() {
    use ravel::{
        format::{Commit, MetadataObject, Mode, TreeEntry},
        json_merge::JsonArrayRule,
    };
    use serde_json::{Value, json};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let repo = Repository::initialize(root).unwrap();
    let who = Identity {
        name: b"Configuration fixture".to_vec(),
        email: b"config@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let make = |value: &Value, parents| {
        let bytes = serde_json::to_vec(value).unwrap();
        let child = repo
            .pool()
            .put_blob(bytes.as_slice(), bytes.len() as u64)
            .unwrap();
        let tree = repo
            .pool()
            .put_metadata(&MetadataObject::Tree(vec![TreeEntry {
                name: b"service.json".to_vec(),
                mode: Mode::File,
                child,
            }]))
            .unwrap();
        repo.pool()
            .put_metadata(&MetadataObject::Commit(Commit {
                git_witness: None,
                root: tree,
                parents,
                author: who.clone(),
                committer: who.clone(),
                message: b"ordered service config".to_vec(),
            }))
            .unwrap()
    };
    let base_value = json!({
        "route/sets": { "~prod": [
            {"name":"frontend","cache":false,"timeout":10,"checks":["one","two"]},
            {"name":"api","cache":false,"timeout":20,"checks":["red"]},
        ]},
        "unselected": ["ordered", "list"]
    });
    let rows = "/route~1sets/~0prod";
    let mut ours_value = base_value.clone();
    ours_value.pointer_mut(rows).unwrap()[0]["cache"] = json!(true);
    let mut theirs_value = base_value.clone();
    theirs_value.pointer_mut(rows).unwrap()[0]["timeout"] = json!(25);
    theirs_value.pointer_mut(rows).unwrap()[1]["timeout"] = json!(42);
    let mut expected = theirs_value.clone();
    expected.pointer_mut(rows).unwrap()[0]["cache"] = json!(true);
    let base = make(&base_value, vec![]);
    let ours = make(&ours_value, vec![base]);
    let theirs = make(&theirs_value, vec![base]);
    let (a, b, c) = (
        Revision::Commit(base),
        Revision::Commit(ours),
        Revision::Commit(theirs),
    );
    let path = "service.json".parse().unwrap();
    let rule = JsonArrayRule::new(rows, "name").unwrap();
    let stock = repo.plan_json_merge(&a, &b, &c, &path).unwrap();
    assert_eq!(stock.conflicts[0].reason, "array_changed");
    let plan = repo
        .plan_json_merge_keyed(&a, &b, &c, &path, Some(&rule))
        .unwrap();
    assert_eq!(plan.merged, Some(expected.clone()));
    assert!(plan.conflicts.is_empty());
    let inserted = json!({"name":"jobs","timeout":30,"checks":["queue"]});
    let add_row = |value: &mut Value, position| {
        value
            .pointer_mut(rows)
            .unwrap()
            .as_array_mut()
            .unwrap()
            .insert(position, inserted.clone());
    };
    let mut theirs_insert = theirs_value.clone();
    add_row(&mut theirs_insert, 1);
    let mut expected_insert = expected.clone();
    add_row(&mut expected_insert, 1);
    let added = Revision::Commit(make(&theirs_insert, vec![base]));
    for (left, right) in [(&b, &added), (&added, &b)] {
        let plan = repo
            .plan_json_merge_keyed(&a, left, right, &path, Some(&rule))
            .unwrap();
        assert_eq!(plan.merged.as_ref(), Some(&expected_insert));
        assert!(plan.conflicts.is_empty());
    }

    // Both sides may independently agree on the exact key order, but a
    // competing value in the new row is still an add/add conflict.
    let mut ours_insert = ours_value.clone();
    add_row(&mut ours_insert, 1);
    let both_added = Revision::Commit(make(&ours_insert, vec![base]));
    let agreed = repo
        .plan_json_merge_keyed(&a, &both_added, &added, &path, Some(&rule))
        .unwrap();
    assert_eq!(agreed.merged.as_ref(), Some(&expected_insert));
    ours_insert.pointer_mut(rows).unwrap()[1]["timeout"] = json!(90);
    let different = Revision::Commit(make(&ours_insert, vec![base]));
    let conflict = repo
        .plan_json_merge_keyed(&a, &different, &added, &path, Some(&rule))
        .unwrap();
    assert!(conflict.merged.is_none());
    assert_eq!(conflict.conflicts[0].pointer, "/route~1sets/~0prod/1");
    assert_eq!(conflict.conflicts[0].reason, "both_added");

    // Both orders are determined by unchanged anchors for independent gaps.
    let telemetry = json!({"name":"telemetry", "timeout":8});
    let mut prefix = ours_value.clone();
    prefix
        .pointer_mut(rows)
        .unwrap()
        .as_array_mut()
        .unwrap()
        .insert(0, telemetry.clone());
    let prefix = Revision::Commit(make(&prefix, vec![base]));
    let mut anchored = expected_insert.clone();
    anchored
        .pointer_mut(rows)
        .unwrap()
        .as_array_mut()
        .unwrap()
        .insert(0, telemetry.clone());
    for (left, right) in [(&prefix, &added), (&added, &prefix)] {
        let plan = repo
            .plan_json_merge_keyed(&a, left, right, &path, Some(&rule))
            .unwrap();
        assert_eq!(plan.merged.as_ref(), Some(&anchored));
        assert!(plan.conflicts.is_empty());
    }

    // No arbitrary interleave inside one gap, and no moving the same new
    // identity between gaps, even when both insertions are otherwise valid.
    let mut same_gap = ours_value.clone();
    same_gap
        .pointer_mut(rows)
        .unwrap()
        .as_array_mut()
        .unwrap()
        .insert(1, telemetry);
    let mut duplicated_gap = ours_value.clone();
    add_row(&mut duplicated_gap, 0);
    for ambiguous in [same_gap, duplicated_gap] {
        let choice = Revision::Commit(make(&ambiguous, vec![base]));
        for (left, right) in [(&choice, &added), (&added, &choice)] {
            assert!(
                repo.plan_json_merge_keyed(&a, left, right, &path, Some(&rule))
                    .is_err()
            );
        }
    }

    let drop_row = |value: &mut Value, number| {
        value
            .pointer_mut(rows)
            .unwrap()
            .as_array_mut()
            .unwrap()
            .remove(number);
    };
    let mut drop_api = base_value.clone();
    drop_row(&mut drop_api, 1);
    let omit = Revision::Commit(make(&drop_api, vec![base]));
    let mut expected_after_removal = ours_value.clone();
    drop_row(&mut expected_after_removal, 1);
    for (left, right) in [(&omit, &b), (&b, &omit)] {
        let plan = repo
            .plan_json_merge_keyed(&a, left, right, &path, Some(&rule))
            .unwrap();
        assert_eq!(plan.merged.as_ref(), Some(&expected_after_removal));
        assert!(plan.conflicts.is_empty());
    }
    let conflict = repo
        .plan_json_merge_keyed(&a, &omit, &c, &path, Some(&rule))
        .unwrap();
    assert!(conflict.merged.is_none());
    assert_eq!(conflict.conflicts[0].pointer, "/route~1sets/~0prod/1");
    assert_eq!(conflict.conflicts[0].reason, "delete_modify");
    let mut drop_front = base_value.clone();
    drop_row(&mut drop_front, 0);
    let other_omission = Revision::Commit(make(&drop_front, vec![base]));
    let both = repo
        .plan_json_merge_keyed(&a, &omit, &other_omission, &path, Some(&rule))
        .unwrap();
    assert_eq!(both.merged.unwrap().pointer(rows), Some(&json!([])));
    // An exact insertion remains ordered if the other side removes an
    // anchor. A concurrent edit to the removed row is still a conflict.
    let conflict = repo
        .plan_json_merge_keyed(&a, &omit, &added, &path, Some(&rule))
        .unwrap();
    assert!(conflict.merged.is_none());
    assert_eq!(conflict.conflicts[0].pointer, "/route~1sets/~0prod/2");
    assert_eq!(conflict.conflicts[0].reason, "delete_modify");

    let mut safe = ours_value.clone();
    add_row(&mut safe, 1);
    let insertion = Revision::Commit(make(&safe, vec![base]));
    drop_row(&mut safe, 2);
    for (left, right) in [(&omit, &insertion), (&insertion, &omit)] {
        let plan = repo
            .plan_json_merge_keyed(&a, left, right, &path, Some(&rule))
            .unwrap();
        assert_eq!(plan.merged.as_ref(), Some(&safe));
    }

    // A one-sided exact array reorder remains one-sided even when the
    // other owner changes a different property in the committed file.
    let mut reorder = base_value.clone();
    reorder
        .pointer_mut(rows)
        .unwrap()
        .as_array_mut()
        .unwrap()
        .reverse();
    let exact_reorder = Revision::Commit(make(&reorder, vec![base]));
    let mut unrelated = base_value.clone();
    unrelated["outside"] = json!("other independent change");
    let other_field = Revision::Commit(make(&unrelated, vec![base]));
    reorder["outside"] = unrelated["outside"].clone();
    let preserved = repo
        .plan_json_merge_keyed(&a, &exact_reorder, &other_field, &path, Some(&rule))
        .unwrap();
    assert_eq!(preserved.merged, Some(reorder));

    for invalid in ["route/sets", "/route~4sets", "/route~", "/route\n"] {
        assert!(JsonArrayRule::new(invalid, "name").is_err());
    }
    for kind in ["reordered", "duplicate", "renamed", "non-object"] {
        let mut incorrect = theirs_value.clone();
        let list = incorrect.pointer_mut(rows).unwrap().as_array_mut().unwrap();
        match kind {
            "reordered" => list.reverse(),
            "duplicate" => list[1]["name"] = json!("frontend"),
            "renamed" => list[1]["name"] = json!("backend"),
            "non-object" => list[1] = json!(3),
            _ => unreachable!(),
        }
        let wrong = Revision::Commit(make(&incorrect, vec![base]));
        assert!(
            repo.plan_json_merge_keyed(&a, &b, &wrong, &path, Some(&rule))
                .is_err(),
            "{kind}"
        );
    }
    let mut conflict = theirs_value.clone();
    conflict.pointer_mut(rows).unwrap()[0]["cache"] = json!("operator override");
    let wrong = Revision::Commit(make(&conflict, vec![base]));
    let overlap = repo
        .plan_json_merge_keyed(&a, &b, &wrong, &path, Some(&rule))
        .unwrap();
    assert!(overlap.merged.is_none());
    assert_eq!(overlap.conflicts[0].pointer, "/route~1sets/~0prod/0/cache");
    let mut left = ours_value.clone();
    left.pointer_mut(rows).unwrap()[0]["checks"] = json!(["left"]);
    let mut right = theirs_value.clone();
    right.pointer_mut(rows).unwrap()[0]["checks"] = json!(["right"]);
    let nested = repo
        .plan_json_merge_keyed(
            &a,
            &Revision::Commit(make(&left, vec![base])),
            &Revision::Commit(make(&right, vec![base])),
            &path,
            Some(&rule),
        )
        .unwrap();
    assert_eq!(nested.conflicts[0].reason, "array_changed");
    assert_eq!(nested.conflicts[0].pointer, "/route~1sets/~0prod/0/checks");

    let main = "main".parse().unwrap();
    repo.compare_and_set_branch(&main, None, ours).unwrap();
    let old = serde_json::to_vec(&ours_value).unwrap();
    fs::write(root.join("service.json"), &old).unwrap();
    let cli = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(root)
            .args(["--json"])
            .args(args)
            .output()
            .unwrap()
    };
    let preview = cli(&[
        "merge-json-plan",
        "service.json",
        "--base",
        &base.to_string(),
        "--ours",
        &ours.to_string(),
        "--theirs",
        &theirs.to_string(),
        "--array-pointer",
        rows,
        "--array-key",
        "name",
    ]);
    assert!(preview.status.success(), "{preview:?}");
    let receipt: Value = serde_json::from_slice(&preview.stdout).unwrap();
    assert_eq!(receipt["plan"]["merged"], expected);
    assert_eq!(receipt["plan"]["keyed_array"]["pointer"], rows);
    assert_eq!(receipt["applied"], false);

    assert!(!cli(&["merge", &theirs.to_string()]).status.success());
    let refused = cli(&[
        "merge",
        "--resolve-json",
        "service.json",
        "--array-pointer",
        rows,
        "--array-key",
        "missing",
    ]);
    assert!(!refused.status.success(), "{refused:?}");
    assert!(
        repo.pending_merge().unwrap().unwrap().conflicts[0]
            .custom
            .is_none()
    );
    assert_eq!(fs::read(root.join("service.json")).unwrap(), old);
    let resolved = cli(&[
        "merge",
        "--resolve-json",
        "service.json",
        "--array-pointer",
        rows,
        "--array-key",
        "name",
    ]);
    assert!(resolved.status.success(), "{resolved:?}");
    assert_eq!(repo.read_branch(&main).unwrap(), Some(ours));
    assert_eq!(fs::read(root.join("service.json")).unwrap(), old);
    let done = cli(&[
        "merge",
        "--continue",
        "-m",
        "Merge exact row fields",
        "--author-name",
        "Fixture",
        "--author-email",
        "fixture@example.test",
    ]);
    assert!(done.status.success(), "{done:?}");
    let result: Value =
        serde_json::from_slice(&fs::read(root.join("service.json")).unwrap()).unwrap();
    assert_eq!(result, expected);
    let tip = repo.read_branch(&main).unwrap().unwrap();
    assert_eq!(
        repo.inspect_revision(&Revision::Commit(tip))
            .unwrap()
            .commit
            .parents,
        [ours, theirs]
    );
}
