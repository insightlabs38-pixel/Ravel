#![cfg(any(target_os = "linux", target_os = "macos"))]
use ravel::{
    format::Identity,
    object::ObjectId,
    project::{ComponentSpec, Project},
    project_release::ReleaseSpec,
    release_archive::{
        verify_static_generation_archive, verify_static_generation_archive_with_artifact_budget,
    },
    repository::Repository,
    run_store::RunStore,
    selector::Revision,
    snapshots::SnapshotSelector,
};
use std::{collections::BTreeMap, fs, process::Command};

#[test]
fn historical_release_recovers_without_sender_and_refuses_modified_material() {
    archive_fixture(false, false, false);
}
#[cfg(feature = "s3")]
#[test]
#[ignore = "requires an actual isolated S3 provider"]
fn real_s3_release_receives_the_exact_archive_without_original_repositories() {
    archive_fixture(true, false, false);
}

#[test]
fn large_release_requires_caller_admission_but_preserves_its_exact_archive() {
    archive_fixture(false, true, false);
}

#[cfg(feature = "s3")]
#[test]
#[ignore = "requires an actual isolated S3 provider"]
fn real_s3_large_release_preserves_exact_archive_under_explicit_budgets() {
    archive_fixture(true, true, false);
}

#[test]
fn content_bank_deduplicates_release_bodies_and_recovers_exact_selected_outputs() {
    archive_fixture(false, true, true);
}

#[cfg(feature = "s3")]
#[test]
#[ignore = "requires an actual isolated S3 provider"]
fn real_s3_content_bank_archive_recovers_without_the_sender() {
    archive_fixture(true, true, true);
}

fn archive_fixture(use_s3: bool, wide: bool, body_bank: bool) {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("project");
    fs::create_dir(&root).unwrap();
    let project = Project::initialize(&root, "history").unwrap();
    let branch = "main".parse().unwrap();
    let mut sources = Vec::new();
    // Cross the remote part boundary in the native source capsule,
    // while both static services keep their original memory bounds.
    // Duplicate the small output at distinct modes to test deduplication.
    const LARGE_BYTES: usize = (8 << 20) + 137;
    let payload = (use_s3 || wide).then(|| {
        if body_bank {
            if let Some(path) = std::env::var_os("RAVEL_RELEASE_BANK_HOLDOUT") {
                return fs::read(path).unwrap();
            }
        }
        let mut bytes = Vec::with_capacity(LARGE_BYTES + 7);
        let mut state = 0x29b1_d342_6bc5_c721u64;
        while bytes.len() < LARGE_BYTES {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            bytes.extend_from_slice(&state.to_le_bytes());
        }
        bytes.truncate(LARGE_BYTES);
        bytes
    });
    let payload_size = payload.as_ref().map_or(0, Vec::len);
    let output_bytes = if wide { payload_size } else { 137 };
    let logical = 2 * (2 * output_bytes + b"old app\nold lib\n".len()) as u64;
    let budget = wide.then_some(logical);
    for name in ["app", "lib"] {
        let dir = d.path().join(name);
        fs::create_dir(&dir).unwrap();
        let repo = Repository::initialize(&dir).unwrap();
        fs::write(dir.join("text"), format!("old {name}\n")).unwrap();
        let mut paths = vec!["text".parse().unwrap()];
        if name == "app" {
            let body = if let Some(bytes) = &payload {
                fs::write(dir.join("large-source"), bytes).unwrap();
                paths.push("large-source".parse().unwrap());
                format!(
                    "cat app/text lib/text > index.html && tail -c {output_bytes} app/large-source > first.bin && cp first.bin same.bin && chmod 755 same.bin && touch empty"
                )
            } else {
                "cat app/text lib/text > index.html".to_owned()
            };
            let outputs = if use_s3 || wide {
                "'index.html','first.bin','same.bin','empty'"
            } else {
                "'index.html'"
            };
            fs::write(
                dir.join("pipeline.toml"),
                format!("schema=1\nname='history'\n[[tasks]]\nname='compile'\nargv=['/bin/sh','-c','{body}']\noutputs=[{outputs}]\n"),
            ).unwrap();
            paths.push("pipeline.toml".parse().unwrap());
        }
        repo.stage_files(paths).unwrap();
        repo.commit_staged(&branch, identity(), b"first".to_vec())
            .unwrap();
        project
            .add_component(
                &repo,
                ComponentSpec {
                    name: name.into(),
                    mount: name.into(),
                    role: "source".into(),
                    requires: vec![],
                },
            )
            .unwrap();
        sources.push((name, dir, repo));
    }
    let capture = |before, pins| {
        let intent = project.prepare_snapshot(&branch, before, &pins).unwrap();
        project.resume_snapshot(intent.operation).unwrap().id
    };
    let initial = capture(None, BTreeMap::new());
    let unrun = project
        .snapshot_evidence(&SnapshotSelector::Id(initial), 20, true)
        .unwrap();
    assert!(!unrun.runtime_present && unrun.runs.is_empty() && unrun.generations.is_empty());
    assert!(!root.join(".ravel-project/runtime").exists());
    let first_pin = project
        .resolve_snapshot(&SnapshotSelector::Id(initial))
        .unwrap()
        .pins
        .into_iter()
        .find(|pin| pin.repository == sources[0].2.info().id)
        .unwrap();
    let mut pin_query = ravel::project_history::RolloutPinQuery {
        repository: first_pin.repository,
        commit: first_pin.commit,
        after: None,
        scan: 1,
        limit: 1,
        retained: false,
    };
    let before = project.rollout_pin_evidence(&pin_query).unwrap();
    assert!(!before.runtime_present && before.matches.is_empty());
    let no_runtime = project
        .rollout_artifact_evidence(&ravel::project_history::RolloutArtifactQuery {
            artifact: "01".repeat(32).parse().unwrap(),
            after: None,
            scan: 1,
            limit: 1,
            retained: false,
        })
        .unwrap();
    assert!(!no_runtime.runtime_present && no_runtime.matches.is_empty());
    assert!(!root.join(".ravel-project/runtime").exists());
    let store = RunStore::open(&root.join(".ravel-project"), true).unwrap();
    let fresh = |id| {
        let source = SnapshotSelector::Id(id);
        let plan = project
            .pipeline_plan(&source, "app", &"pipeline.toml".parse().unwrap())
            .unwrap();
        store
            .run_trusted_host(&plan, |into| {
                project.materialize_snapshot(&source, into).map(|_| ())
            })
            .unwrap()
            .id
    };
    let spec = ReleaseSpec::parse("schema=1\nmigration='none'\n[[services]]\nname='main'\ntask='compile'\n[[services]]\nname='mirror'\ntask='compile'\n").unwrap();
    if let Some(bytes) = budget {
        project.rollout_init_spooled("site", 27199, bytes).unwrap();
    } else {
        project.rollout_init("site", 27199).unwrap();
    }
    // Registration does not open a listener.
    let first_run = fresh(initial);
    let historical = project
        .rollout_promote(
            "site",
            None,
            &SnapshotSelector::Id(initial),
            first_run,
            &spec,
        )
        .unwrap();
    let mut pins = BTreeMap::new();
    for (name, path, repo) in &sources {
        fs::write(path.join("text"), format!("new {name}\n")).unwrap();
        repo.stage_files(vec!["text".parse().unwrap()]).unwrap();
        let id = repo
            .commit_staged(&branch, identity(), b"second".to_vec())
            .unwrap();
        pins.insert((*name).to_owned(), Revision::Commit(id));
    }
    let tip = capture(Some(initial), pins);
    let latest = project
        .rollout_promote(
            "site",
            Some(historical.id),
            &SnapshotSelector::Id(tip),
            fresh(tip),
            &spec,
        )
        .unwrap();
    fs::write(sources[0].1.join("text"), "uncommitted bytes").unwrap();

    let archive = d.path().join("archive");
    let call = |root: &std::path::Path| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_ravel"));
        c.arg("--at").arg(root).arg("--json");
        c
    };
    if wide {
        assert!(
            project
                .export_static_generation("site", historical.id, &archive)
                .is_err()
        );
        assert!(!archive.exists());
        assert!(
            project
                .export_static_generation_with_artifact_budget(
                    "site",
                    historical.id,
                    &archive,
                    Some(logical - 1),
                )
                .is_err()
        );
        assert!(!archive.exists());
    }
    let active = project
        .snapshot_evidence(&SnapshotSelector::Id(initial), 20, false)
        .unwrap();
    assert_eq!(active.runs.len(), 1);
    assert_eq!(active.runs[0].id, first_run);
    assert_eq!(active.runs[0].outputs.len(), 1);
    assert!(active.runs[0].full_coverage);
    assert!(active.generations.is_empty());
    let retained = call(&root)
        .args([
            "project",
            "snapshot",
            "evidence",
            &initial.to_string(),
            "--retained",
        ])
        .output()
        .unwrap();
    assert!(
        retained.status.success(),
        "{}",
        String::from_utf8_lossy(&retained.stderr)
    );
    let retained: serde_json::Value = serde_json::from_slice(&retained.stdout).unwrap();
    let retained = &retained["snapshot_evidence"];
    assert_eq!(retained["snapshot"], initial.to_string());
    assert_eq!(retained["runs"][0]["id"], first_run.to_string());
    assert_eq!(retained["generations"][0]["id"], historical.id.to_string());
    assert_eq!(retained["generations"][0]["desired"], false);
    assert_eq!(
        retained["generations"][0]["services"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        retained["generations"][0]["services"][0]["artifact"],
        retained["runs"][0]["outputs"][0]["artifact"]
    );
    assert_eq!(retained["more_generations"], false);
    let recent = project
        .snapshot_evidence(&"main".parse().unwrap(), 20, false)
        .unwrap();
    assert_eq!(recent.snapshot, tip.to_string());
    assert_eq!(recent.generations.len(), 1);
    assert_eq!(recent.generations[0].id, latest.id);
    assert!(recent.generations[0].desired);
    assert!(!recent.generations[0].recorded_serving);
    assert_ne!(recent.runs[0].id, first_run);
    if !use_s3 && !wide {
        let delivered = call(&root)
            .args([
                "project",
                "delivery",
                "app",
                "--commit",
                &first_pin.commit.to_string(),
                "--anchor",
                &initial.to_string(),
                "--ref",
                "main",
                "--ref",
                "main",
                "--retained",
            ])
            .output()
            .unwrap();
        assert!(delivered.status.success(), "{delivered:?}");
        let value: serde_json::Value = serde_json::from_slice(&delivered.stdout).unwrap();
        let delivery = &value["delivery"];
        assert_eq!(delivery["anchor"], initial.to_string());
        assert_eq!(delivery["component"], first_pin.component.to_string());
        assert_eq!(delivery["published_refs"][0]["relation"], "contains_commit");
        assert_eq!(delivery["published_refs"][0]["snapshot"], tip.to_string());
        assert_eq!(delivery["published_refs"].as_array().unwrap().len(), 1);
        assert_eq!(
            delivery["exact_snapshot_evidence"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            delivery["exact_snapshot_evidence"][0]["runs"][0]["full_coverage"],
            true
        );
        assert_eq!(delivery["rollouts"]["matches"].as_array().unwrap().len(), 2);
        assert_eq!(
            delivery["observed_rollouts"][0]["desired"],
            latest.id.to_string()
        );
        assert_ne!(delivery["observed_rollouts"][0]["presence"], "observed");
        assert_eq!(
            delivery["observed_rollouts"][0]["matching_recorded_serving"],
            false
        );
        assert_eq!(delivery["http_health_checked"], false);
        assert_eq!(project.snapshot_ref(&branch).unwrap(), Some(tip));
    }
    let contains = call(&root)
        .args([
            "project",
            "rollout",
            "trace-pin",
            "--repository",
            &pin_query.repository.to_string(),
            "--commit",
            &pin_query.commit.to_string(),
            "--contains",
        ])
        .output()
        .unwrap();
    assert!(contains.status.success(), "{contains:?}");
    let evidence: serde_json::Value = serde_json::from_slice(&contains.stdout).unwrap();
    assert_eq!(evidence["rollout_pin_evidence"]["ancestry"], true);
    assert_eq!(
        evidence["rollout_pin_evidence"]["matches"][0]["id"],
        latest.id.to_string()
    );
    assert_eq!(
        evidence["rollout_pin_evidence"]["matches"][0]["snapshot"],
        tip.to_string()
    );
    assert_eq!(
        evidence["rollout_pin_evidence"]["matches"][0]["components"][0],
        first_pin.component.to_string()
    );
    let retained_ancestry = project
        .rollout_contains_commit_evidence(&ravel::project_history::RolloutPinQuery {
            repository: pin_query.repository,
            commit: pin_query.commit,
            retained: true,
            after: None,
            scan: 16,
            limit: 4,
        })
        .unwrap();
    let generations = retained_ancestry
        .matches
        .into_iter()
        .map(|row| row.generation.id)
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        generations,
        std::collections::BTreeSet::from([historical.id, latest.id])
    );
    // Exact patch identity agrees with ancestry when no copies exist.
    let carried = project
        .rollout_carries_change_evidence(&ravel::project_history::RolloutPinQuery {
            repository: pin_query.repository,
            commit: pin_query.commit,
            retained: true,
            after: None,
            scan: 16,
            limit: 4,
        })
        .unwrap();
    assert!(carried.carries);
    assert_eq!(
        carried
            .matches
            .into_iter()
            .map(|row| row.generation.id)
            .collect::<std::collections::BTreeSet<_>>(),
        generations
    );
    let hidden = d.path().join("first-repo-offline-for-reverse-trace");
    fs::rename(&sources[0].1, &hidden).unwrap();
    let artifact = &active.runs[0].outputs[0].artifact;
    let artifact_trace = |extra: &[&str]| {
        let output = call(&root)
            .args(["project", "rollout", "trace-artifact", artifact])
            .args(extra)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        result["rollout_artifact_evidence"].clone()
    };
    assert_eq!(artifact_trace(&[])["matches"], serde_json::json!([]));
    let prior_artifact = artifact_trace(&["--retained", "--limit", "1"]);
    assert_eq!(
        prior_artifact["matches"][0]["id"],
        historical.id.to_string()
    );
    assert_eq!(
        prior_artifact["matches"][0]["snapshot"],
        initial.to_string()
    );
    assert_eq!(prior_artifact["matches"][0]["desired"], false);
    assert_eq!(
        prior_artifact["matches"][0]["services"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(
        project
            .rollout_contains_commit_evidence(&pin_query)
            .is_err()
    );
    let ordinary = call(&root)
        .args([
            "project",
            "rollout",
            "trace-pin",
            "--repository",
            &pin_query.repository.to_string(),
            "--commit",
            &pin_query.commit.to_string(),
        ])
        .output()
        .unwrap();
    assert!(
        ordinary.status.success(),
        "{}",
        String::from_utf8_lossy(&ordinary.stderr)
    );
    let ordinary: serde_json::Value = serde_json::from_slice(&ordinary.stdout).unwrap();
    assert_eq!(ordinary["rollout_pin_evidence"]["scanned"], 1);
    assert_eq!(
        ordinary["rollout_pin_evidence"]["matches"],
        serde_json::json!([])
    );
    pin_query.retained = true;
    let page = project.rollout_pin_evidence(&pin_query).unwrap();
    assert_eq!(page.scanned, 1);
    pin_query.after = Some(page.next.expect("a second generation remains"));
    let continued = project.rollout_pin_evidence(&pin_query).unwrap();
    assert_eq!(continued.scanned, 1);
    assert!(continued.next.is_none());
    let found: Vec<_> = page.matches.into_iter().chain(continued.matches).collect();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].snapshot, initial.to_string());
    assert_eq!(found[0].components, [first_pin.component]);
    assert_eq!(found[0].generation.id, historical.id);
    assert_eq!(found[0].generation.run, first_run);
    assert!(!found[0].generation.desired);
    fs::rename(&hidden, &sources[0].1).unwrap();

    if !use_s3 && !wide && !body_bank {
        let mut db = rusqlite::Connection::open(store.root().join("state.sqlite")).unwrap();
        let tx = db.transaction().unwrap();
        for n in 1..=4200 {
            let id = uuid::Uuid::from_u128(n).to_string();
            tx.execute(
                "INSERT INTO project_generations(id,rollout,release,evidence)
                 SELECT ?1,rollout,release,evidence FROM project_generations WHERE id=?2",
                rusqlite::params![id, historical.id.to_string()],
            )
            .unwrap();
        }
        tx.commit().unwrap();
        let target = project
            .resolve_snapshot(&SnapshotSelector::Id(tip))
            .unwrap()
            .pins
            .into_iter()
            .find(|pin| pin.repository == first_pin.repository)
            .unwrap();
        pin_query.commit = target.commit;
        pin_query.scan = 4096;
        pin_query.after = None;
        let prefix = project.rollout_pin_evidence(&pin_query).unwrap();
        assert_eq!(prefix.scanned, 4096);
        assert!(prefix.matches.is_empty());
        pin_query.after = Some(
            prefix
                .next
                .expect("4100+ retained generations must be pageable"),
        );
        let mut scanned = prefix.scanned;
        let mut matching = Vec::new();
        while let Some(after) = pin_query.after {
            let suffix = project.rollout_pin_evidence(&pin_query).unwrap();
            assert!(suffix.scanned > 0);
            assert!(suffix.next.is_none_or(|next| next > after));
            scanned += suffix.scanned;
            assert!(scanned <= 4202);
            matching.extend(suffix.matches);
            pin_query.after = suffix.next;
        }
        assert_eq!(scanned, 4202);
        assert_eq!(matching.len(), 1);
        let mut artifact_query = ravel::project_history::RolloutArtifactQuery {
            artifact: recent.runs[0].outputs[0].artifact.parse().unwrap(),
            after: None,
            scan: 4096,
            limit: 256,
            retained: true,
        };
        let empty = project.rollout_artifact_evidence(&artifact_query).unwrap();
        assert_eq!(empty.scanned, 4096);
        assert!(empty.matches.is_empty());
        artifact_query.after = empty.next;
        assert!(artifact_query.after.is_some());
        let later = project.rollout_artifact_evidence(&artifact_query).unwrap();
        assert_eq!(later.scanned, 106);
        assert!(later.next.is_none());
        assert_eq!(later.matches.len(), 1);
        assert_eq!(later.matches[0].generation.id, latest.id);
        assert_eq!(later.matches[0].generation.services.len(), 2);
        assert_eq!(matching[0].generation.id, latest.id);
        assert!(matching[0].generation.desired);
    }

    let mut export = call(&root);
    export
        .args([
            "project",
            "rollout",
            "export-generation",
            "site",
            "--generation",
            &historical.id.to_string(),
            "--into",
        ])
        .arg(&archive);
    if let Some(bytes) = budget {
        export.args(["--artifact-budget", &bytes.to_string()]);
    }
    if body_bank {
        export.arg("--body-bank");
    }
    let exported = export.output().unwrap();
    assert!(
        exported.status.success(),
        "{}",
        String::from_utf8_lossy(&exported.stderr)
    );
    let archive_receipt: serde_json::Value = serde_json::from_slice(&exported.stdout).unwrap();
    let receipt = &archive_receipt["release_archive"];
    let inspection = d.path().join("only-release-manifest");
    fs::create_dir(&inspection).unwrap();
    fs::copy(
        archive.join("REPRODUCTION.json"),
        inspection.join("REPRODUCTION.json"),
    )
    .unwrap();
    let expected_id = receipt["id"].as_str().unwrap();
    let inspect = |expect: &str| {
        call(d.path())
            .args(["project", "inspect-release-archive"])
            .arg(&inspection)
            .args(["--expect", expect])
            .output()
            .unwrap()
    };
    let preview = inspect(expected_id);
    assert!(preview.status.success(), "{preview:?}");
    let preview: serde_json::Value = serde_json::from_slice(&preview.stdout).unwrap();
    let preflight = &preview["release_admission"];
    assert_eq!(preflight["archive"], expected_id);
    assert_eq!(preflight["snapshot"], initial.to_string());
    assert_eq!(preflight["source_wire_bytes"], receipt["source_bytes"]);
    let expected_logical = if use_s3 || wide {
        logical
    } else {
        2 * b"old app\nold lib\n".len() as u64
    };
    assert_eq!(preflight["logical_artifact_bytes"], expected_logical);
    assert_eq!(preflight["explicit_artifact_budget_required"], wide);
    assert_eq!(preflight["bodies_verified"], false);
    assert_eq!(preflight["expected_archive_id_checked"], true);
    assert_eq!(preflight["publication_eligible"], false);
    assert!(!inspect(&"0".repeat(64)).status.success());
    assert!(
        verify_static_generation_archive_with_artifact_budget(
            &inspection,
            Some(expected_id.parse().unwrap()),
            None,
            budget,
        )
        .is_err()
    );
    assert_eq!(fs::read_dir(&inspection).unwrap().count(), 1);
    if !use_s3 && !wide {
        let newer_archive = d.path().join("newer-release-archive");
        let newer = project
            .export_static_generation("site", latest.id, &newer_archive)
            .unwrap();
        let newer_manifest = d.path().join("only-newer-release-manifest");
        fs::create_dir(&newer_manifest).unwrap();
        fs::copy(
            newer_archive.join("REPRODUCTION.json"),
            newer_manifest.join("REPRODUCTION.json"),
        )
        .unwrap();
        let compare = |expect: &str, service: &str| {
            call(d.path())
                .args(["project", "compare-release-archives"])
                .arg(&inspection)
                .arg(&newer_manifest)
                .args([
                    "--expect-before",
                    expected_id,
                    "--expect-after",
                    expect,
                    "--service",
                    service,
                ])
                .output()
                .unwrap()
        };
        let result = compare(&newer.id, "main");
        assert!(result.status.success(), "{result:?}");
        let result: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
        let report = &result["archive_comparison"];
        assert_eq!(report["before"]["snapshot"], initial.to_string());
        assert_eq!(report["after"]["snapshot"], tip.to_string());
        assert_eq!(report["source_content_changed"], true);
        assert_eq!(report["pipeline_changed"], false);
        assert_eq!(report["source_verified"], false);
        assert_eq!(report["artifact_bodies_verified"], false);
        let files = report["service_output"]["changes"].as_array().unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0]["path"], "index.html");
        assert_eq!(files[0]["changed"], serde_json::json!(["content"]));
        assert!(!compare(expected_id, "main").status.success());
        assert!(!compare(&newer.id, "absent").status.success());
        assert_eq!(fs::read_dir(&newer_manifest).unwrap().count(), 1);
    }
    if !wide {
        fs::hard_link(archive.join("source.rvp"), inspection.join("source.rvp")).unwrap();
        let only_source = d.path().join("only-source-restored");
        let source = |into: &std::path::Path| {
            call(d.path())
                .args(["project", "restore-release-source"])
                .arg(&inspection)
                .args(["--expect", expected_id, "--packed-source", "--into"])
                .arg(into)
                .output()
                .unwrap()
        };
        let nested = inspection.join("must-not-expose");
        assert!(!source(&nested).status.success());
        assert!(!nested.exists());
        let restored = source(&only_source);
        assert!(restored.status.success(), "{restored:?}");
        let proof: serde_json::Value = serde_json::from_slice(&restored.stdout).unwrap();
        let proof = &proof["release_source"];
        assert_eq!(proof["archive"], expected_id);
        assert_eq!(proof["source"]["snapshot"], initial.to_string());
        assert_eq!(
            proof["source"]["packed_repositories"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert_eq!(proof["publication_eligible"], false);
        assert_eq!(proof["artifact_bodies_verified"], false);
        assert!(!only_source.join(".ravel-project/runtime").exists());
        assert_eq!(
            Project::open(&only_source)
                .unwrap()
                .snapshot_ref(&branch)
                .unwrap(),
            Some(initial)
        );
        assert!(
            verify_static_generation_archive(&inspection, Some(expected_id.parse().unwrap()), None)
                .is_err()
        );
    }

    assert_eq!(receipt["snapshot"], initial.to_string());
    assert_eq!(receipt["artifacts"], 1);
    assert_eq!(receipt["files"], if use_s3 || wide { 4 } else { 1 });
    let source_object_count = if !use_s3 && !wide {
        let objects = project
            .verify_snapshot(&SnapshotSelector::Id(initial), true)
            .unwrap()
            .objects;
        let count = objects.commits + objects.trees + objects.blobs;
        let limited_export = |out: &std::path::Path, count: usize| {
            call(&root)
                .args([
                    "project",
                    "rollout",
                    "export-generation",
                    "site",
                    "--generation",
                    &historical.id.to_string(),
                    "--source-object-budget",
                    &count.to_string(),
                    "--into",
                ])
                .arg(out)
                .output()
                .unwrap()
        };
        let bounded = d.path().join("source-object-admission");
        let denied = limited_export(&bounded, count - 1);
        assert!(!denied.status.success());
        assert!(String::from_utf8_lossy(&denied.stderr).contains("budget"));
        assert!(!bounded.exists());
        let exact = limited_export(&bounded, count);
        assert!(exact.status.success(), "{exact:?}");
        assert_eq!(
            archive_receipt,
            serde_json::from_slice::<serde_json::Value>(&exact.stdout).unwrap()
        );
        for name in ["source.rvp", "REPRODUCTION.json"] {
            assert_eq!(
                fs::read(archive.join(name)).unwrap(),
                fs::read(bounded.join(name)).unwrap()
            );
        }
        Some(count)
    } else {
        None
    };
    if body_bank {
        let expected: ObjectId = receipt["id"].as_str().unwrap().parse().unwrap();
        let same = d.path().join("files-layout");
        project
            .export_static_generation_with_artifact_budget("site", historical.id, &same, budget)
            .unwrap();
        let archive_files = fs::read_dir(same.join("artifacts"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let plain_bytes: u64 = fs::read_dir(archive_files)
            .unwrap()
            .map(|entry| entry.unwrap().metadata().unwrap().len())
            .sum();
        let bank_bytes: u64 = fs::read_dir(archive.join("blobs"))
            .unwrap()
            .map(|entry| entry.unwrap().metadata().unwrap().len())
            .sum();
        assert_eq!(plain_bytes - bank_bytes, payload_size as u64);
        assert_eq!(receipt["body_bank"], true);
        let flat_id: ObjectId =
            verify_static_generation_archive_with_artifact_budget(&same, None, None, budget)
                .unwrap()
                .id
                .parse()
                .unwrap();
        fs::remove_file(same.join("source.rvp")).unwrap();
        verify_historical_preview(&same, flat_id);
        fs::remove_dir_all(same).unwrap();
        #[cfg(feature = "s3")]
        let transport = use_s3.then(|| {
            let endpoint = std::env::var("RAVEL_S3_TEST_ENDPOINT").unwrap();
            let bucket = std::env::var("RAVEL_S3_TEST_BUCKET").unwrap();
            let prefix = format!("release-body-bank/{}", uuid::Uuid::new_v4());
            let remote = ravel::s3_remote::S3Remote::initialize(&ravel::s3_remote::S3Config {
                endpoint: &endpoint,
                region: "us-east-1",
                bucket: &bucket,
                prefix: &prefix,
            })
            .unwrap();
            let uploaded = remote
                .push_static_release_with_artifact_budget(&archive, expected, budget)
                .unwrap();
            assert!(uploaded.archive.body_bank);
            assert!(uploaded.uploaded_bytes < uploaded.archive.source_bytes + plain_bytes);
            (remote, endpoint, bucket, prefix)
        });
        fs::remove_dir_all(&root).unwrap();
        for (_, path, _) in &sources {
            fs::remove_dir_all(path).unwrap();
        }
        #[cfg(feature = "s3")]
        let archive = if let Some((remote, endpoint, bucket, prefix)) = transport {
            use std::io::Read;
            let mut source_part = Vec::new();
            fs::File::open(archive.join("source.rvp"))
                .unwrap()
                .take(8 << 20)
                .read_to_end(&mut source_part)
                .unwrap();
            let expected_bytes = fs::read(archive.join("REPRODUCTION.json")).unwrap();
            fs::remove_dir_all(&archive).unwrap();
            let stage = d.path().join("retained-parts");
            let (restored, received) = remote
                .fetch_static_release_resuming(expected, &archive, budget, &stage)
                .unwrap();
            assert!(received.fetched_bytes > 0);
            assert_eq!(restored.id, expected.to_string());
            assert!(restored.body_bank);
            assert_eq!(
                fs::read(archive.join("REPRODUCTION.json")).unwrap(),
                expected_bytes
            );
            // The receiver no longer has the original Project or current Run.
            // Make the remote source part fail its ordinary content check.
            overwrite_fixture_part(&endpoint, &bucket, &prefix, &source_part);
            let retained = d.path().join("recovered-with-cache");
            let (recovered, retry) = remote
                .fetch_static_release_resuming(expected, &retained, budget, &stage)
                .unwrap();
            assert_eq!(recovered.id, expected.to_string());
            assert_eq!(retry.fetched_bytes, 0);
            assert!(retry.reused_bytes >= recovered.source_bytes);
            fs::remove_dir_all(retained).unwrap();
            let refusals = d.path().join("bad-remote");
            assert!(
                remote
                    .fetch_static_release_with_artifact_budget(expected, &refusals, budget)
                    .is_err()
            );
            assert!(!refusals.exists());
            let manifest: serde_json::Value = serde_json::from_slice(&expected_bytes).unwrap();
            let artifact: ObjectId = manifest["artifacts"][0]["id"]
                .as_str()
                .unwrap()
                .parse()
                .unwrap();
            let selection = "same.bin".parse().unwrap();
            let short = remote
                .fetch_release_outputs(
                    expected,
                    artifact,
                    std::slice::from_ref(&selection),
                    &refusals,
                    Some(payload_size as u64 - 1),
                )
                .unwrap_err();
            assert!(short.to_string().contains("byte budget"));
            assert!(!refusals.exists());
            let selected = d.path().join("remote-output-only");
            let request = call(d.path())
                .args([
                    "remote",
                    "s3",
                    "--endpoint",
                    &endpoint,
                    "--bucket",
                    &bucket,
                    "--prefix",
                    &prefix,
                    "release-fetch-outputs",
                    &expected.to_string(),
                    "--artifact",
                    &artifact.to_string(),
                    "--select",
                    "same.bin",
                    "--resume-dir",
                ])
                .arg(&stage)
                .arg("--into")
                .arg(&selected)
                .output()
                .unwrap();
            assert!(
                request.status.success(),
                "{}",
                String::from_utf8_lossy(&request.stderr)
            );
            let proof: serde_json::Value = serde_json::from_slice(&request.stdout).unwrap();
            assert_eq!(proof["release_outputs"]["source_verified"], false);
            assert_eq!(proof["release_outputs"]["logical_bytes"], payload_size);
            assert_eq!(proof["resume_parts"]["reused_bytes"], payload_size);
            assert_eq!(proof["resume_parts"]["fetched_bytes"], 0);
            assert_eq!(
                fs::read(selected.join("same.bin")).unwrap(),
                *payload.as_ref().unwrap()
            );
            assert!(!selected.join("source.rvp").exists());
            assert!(!selected.join(".ravel-project").exists());
            archive
        } else {
            archive
        };
        let restored = d.path().join("verified-project");
        assert!(
            verify_static_generation_archive_with_artifact_budget(
                &archive,
                Some(expected),
                Some(&restored),
                budget
            )
            .is_ok()
        );
        assert!(!restored.join(".ravel-project/runtime").exists());
        let manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(archive.join("REPRODUCTION.json")).unwrap()).unwrap();
        assert_eq!(manifest["schema"], 3);
        let saved_source = d.path().join("source-temporarily-unavailable");
        fs::rename(archive.join("source.rvp"), &saved_source).unwrap();
        verify_historical_preview(&archive, expected);
        fs::rename(&saved_source, archive.join("source.rvp")).unwrap();
        let selected = manifest["artifacts"][0]["id"].as_str().unwrap();
        let target = d.path().join("selected-files");
        let projection = call(d.path())
            .args(["project", "export-release-outputs"])
            .arg(&archive)
            .args([
                "--expect",
                &expected.to_string(),
                "--artifact",
                selected,
                "--select",
                "same.bin",
                "--into",
            ])
            .arg(&target)
            .output()
            .unwrap();
        assert!(
            projection.status.success(),
            "{}",
            String::from_utf8_lossy(&projection.stderr)
        );
        let proof: serde_json::Value = serde_json::from_slice(&projection.stdout).unwrap();
        assert_eq!(proof["release_outputs"]["source_verified"], false);
        assert_eq!(proof["release_outputs"]["files"], 1);
        assert_eq!(
            fs::read(target.join("same.bin")).unwrap(),
            *payload.as_ref().unwrap()
        );
        use std::os::unix::fs::PermissionsExt;
        assert_ne!(
            fs::metadata(target.join("same.bin"))
                .unwrap()
                .permissions()
                .mode()
                & 0o111,
            0
        );
        let artifact: ObjectId = selected.parse().unwrap();
        let index: ravel::path::RepoPath = "index.html".parse().unwrap();
        let bytes = b"old app\nold lib\n";
        let damaged = ravel::object::blob_id(bytes);
        fs::write(
            archive.join("blobs").join(damaged.to_string()),
            b"not the verified output",
        )
        .unwrap();
        assert!(
            verify_static_generation_archive_with_artifact_budget(
                &archive,
                Some(expected),
                None,
                budget
            )
            .is_err()
        );
        fs::remove_file(archive.join("source.rvp")).unwrap();
        assert!(
            ravel::release_archive::preview_static_generation_archive(
                &archive,
                expected,
                &["main".to_owned()],
                None,
            )
            .is_err()
        );
        let absent = d.path().join("refused-index");
        assert!(
            ravel::release_archive::export_outputs(
                &archive,
                expected,
                artifact,
                &[index],
                &absent,
                None
            )
            .is_err()
        );
        assert!(!absent.exists());
        assert!(
            ravel::release_archive::export_outputs(
                &archive,
                expected,
                artifact,
                &["same.bin".parse().unwrap()],
                &d.path().join("unrelated-valid"),
                None
            )
            .is_ok()
        );
        println!(
            "release body bank: {plain_bytes} tree bytes vs {bank_bytes} distinct body bytes; exact selected executable with sender offline"
        );
        return;
    }
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(archive.join("REPRODUCTION.json")).unwrap()).unwrap();
    if wide {
        assert_eq!(receipt["logical_artifact_bytes"], logical);
        assert_eq!(manifest["schema"], 2);
        assert_eq!(manifest["logical_artifact_bytes"], logical);
    } else {
        assert_eq!(manifest["schema"], 1);
        assert!(manifest.get("logical_artifact_bytes").is_none());
        assert!(receipt.get("logical_artifact_bytes").is_none());
        let compat = d.path().join("compat-v1");
        let ordinary = project
            .export_static_generation_with_artifact_budget(
                "site",
                historical.id,
                &compat,
                Some(64 << 20),
            )
            .unwrap();
        assert_eq!(ordinary.id, receipt["id"].as_str().unwrap());
        assert_eq!(
            fs::read(compat.join("REPRODUCTION.json")).unwrap(),
            fs::read(archive.join("REPRODUCTION.json")).unwrap(),
        );
    }
    assert_eq!(receipt["run"], first_run.to_string());
    assert_eq!(
        project.rollout_status("site").unwrap().desired,
        Some(latest.id)
    );
    assert_eq!(store.recent(10).unwrap().len(), 2);
    assert!(
        !call(&root)
            .args([
                "project",
                "rollout",
                "export-generation",
                "site",
                "--generation",
                &historical.id.to_string(),
                "--into"
            ])
            .arg(&archive)
            .output()
            .unwrap()
            .status
            .success()
    );

    #[cfg(feature = "s3")]
    let transferred = use_s3.then(|| {
        let endpoint = std::env::var("RAVEL_S3_TEST_ENDPOINT").unwrap();
        let bucket = std::env::var("RAVEL_S3_TEST_BUCKET").unwrap();
        let prefix = format!("release-archive/{}", uuid::Uuid::new_v4());
        let config = ravel::s3_remote::S3Config {
            endpoint: &endpoint,
            region: "us-east-1",
            bucket: &bucket,
            prefix: &prefix,
        };
        let remote = ravel::s3_remote::S3Remote::initialize(&config).unwrap();
        let id = receipt["id"].as_str().unwrap().parse().unwrap();
        if wide {
            assert!(remote.push_static_release(&archive, id).is_err());
            assert!(
                remote
                    .push_static_release_with_artifact_budget(&archive, id, Some(logical - 1))
                    .is_err()
            );
        }
        let first = remote
            .push_static_release_with_artifact_budget(&archive, id, budget)
            .unwrap();
        assert!(first.descriptor_new && first.archive.source_bytes > (8 << 20));
        assert!(first.uploaded_bytes >= first.archive.source_bytes);
        assert!(first.uploaded_bytes < first.archive.source_bytes + 2 * output_bytes as u64);
        assert_eq!(first.archive.snapshot, initial.to_string());
        let retry = remote
            .push_static_release_with_artifact_budget(&archive, id, budget)
            .unwrap();
        assert!(!retry.descriptor_new);
        assert_eq!(retry.uploaded_bytes, 0);
        assert!(remote.branches().unwrap().is_empty());
        (remote, id, endpoint, bucket, prefix)
    });
    #[cfg(not(feature = "s3"))]
    let _ = use_s3;

    let sender_offline = d.path().join("sender-offline");
    fs::rename(&root, &sender_offline).unwrap();
    for (name, path, _) in &sources {
        let offline = d.path().join(format!("{name}-offline"));
        fs::rename(path, &offline).unwrap();
        if wide {
            fs::remove_dir_all(offline).unwrap();
        }
    }
    if wide {
        // The wide fixture needs only the archive or wire descriptor now.
        // Discard its own sender before recovery, which rules out fallbacks
        // and keeps its duplicated independent histories off the test disk.
        fs::remove_dir_all(sender_offline).unwrap();
    }
    if let Some(count) = source_object_count {
        let bounded = d.path().join("restored-source-object-admission");
        let verify = |count: usize| {
            call(d.path())
                .args(["project", "verify-release-archive"])
                .arg(&archive)
                .args([
                    "--expect",
                    receipt["id"].as_str().unwrap(),
                    "--source-object-budget",
                    &count.to_string(),
                    "--restore-project",
                ])
                .arg(&bounded)
                .output()
                .unwrap()
        };
        let denied = verify(count - 1);
        assert!(!denied.status.success());
        assert!(String::from_utf8_lossy(&denied.stderr).contains("budget"));
        assert!(!bounded.exists());
        let exact = verify(count);
        assert!(exact.status.success(), "{exact:?}");
        let recovered = Project::open(&bounded).unwrap();
        assert_eq!(recovered.snapshot_ref(&branch).unwrap(), Some(initial));
        let plan = call(d.path())
            .args(["project", "rebuild-release-archive"])
            .arg(&archive)
            .args([
                "--expect",
                receipt["id"].as_str().unwrap(),
                "--source-object-budget",
                &count.to_string(),
                "--plan",
            ])
            .output()
            .unwrap();
        assert!(plan.status.success(), "{plan:?}");
        let plan: serde_json::Value = serde_json::from_slice(&plan.stdout).unwrap();
        assert_eq!(plan["archive_rebuild_plan"]["archive"]["id"], receipt["id"]);
        assert_eq!(plan["archive_rebuild_plan"]["publication_eligible"], false);
    }
    #[cfg(feature = "s3")]
    if let Some((remote, id, endpoint, bucket, prefix)) = transferred {
        let held = d.path().join("archive-offline");
        fs::rename(&archive, &held).unwrap();
        let downloaded = d.path().join("downloaded");
        if wide {
            assert!(remote.fetch_static_release(id, &downloaded).is_err());
            assert!(!downloaded.exists());
            assert!(
                remote
                    .fetch_static_release_with_artifact_budget(id, &downloaded, Some(logical - 1))
                    .is_err()
            );
            assert!(!downloaded.exists());
        }
        let received = remote
            .fetch_static_release_with_artifact_budget(id, &downloaded, budget)
            .unwrap();
        assert_eq!(received.id, id.to_string());
        assert_eq!(received.snapshot, initial.to_string());
        for item in ["REPRODUCTION.json", "source.rvp"] {
            assert_eq!(
                fs::read(held.join(item)).unwrap(),
                fs::read(downloaded.join(item)).unwrap()
            );
        }
        let independent = verify_static_generation_archive_with_artifact_budget(
            &downloaded,
            Some(id),
            None,
            budget,
        )
        .unwrap();
        assert_eq!(independent.content, received.content);
        assert!(remote.fetch_static_release(id, &downloaded).is_err());
        let missing = d.path().join("remote-missing");
        assert!(
            remote
                .fetch_static_release("0".repeat(64).parse().unwrap(), &missing)
                .is_err()
        );
        assert!(!missing.exists());
        let copied = fs::read_dir(downloaded.join("artifacts"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        for name in ["first.bin", "same.bin"] {
            assert_eq!(
                fs::read(copied.join(name)).unwrap(),
                payload.as_ref().unwrap()[LARGE_BYTES - output_bytes..]
            );
        }
        assert_eq!(fs::metadata(copied.join("empty")).unwrap().len(), 0);
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(copied.join("first.bin"))
                .unwrap()
                .permissions()
                .mode()
                & 0o111,
            0
        );
        assert_ne!(
            fs::metadata(copied.join("same.bin"))
                .unwrap()
                .permissions()
                .mode()
                & 0o111,
            0
        );
        // Change exactly one part in this disposable, randomly named prefix.
        // Keep its length unchanged so only the independently pinned body ID detects it.
        let source = fs::read(held.join("source.rvp")).unwrap();
        overwrite_fixture_part(&endpoint, &bucket, &prefix, &source[..(8 << 20)]);
        let damaged = d.path().join("damaged-remote");
        assert!(
            remote
                .fetch_static_release_with_artifact_budget(id, &damaged, budget)
                .is_err()
        );
        assert!(!damaged.exists());
        assert!(remote.fetch_static_release(id, &downloaded).is_err());
        let selected = d.path().join("remote-selected-flat");
        let artifact = copied
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .parse()
            .unwrap();
        let proof = remote
            .fetch_release_outputs(
                id,
                artifact,
                &["first.bin".parse().unwrap(), "same.bin".parse().unwrap()],
                &selected,
                Some(2 * output_bytes as u64),
            )
            .unwrap();
        assert_eq!(proof.files, 2);
        assert!(!proof.source_verified);
        for name in ["first.bin", "same.bin"] {
            assert_eq!(
                fs::read(selected.join(name)).unwrap(),
                payload.as_ref().unwrap()[LARGE_BYTES - output_bytes..]
            );
        }
        assert_eq!(
            fs::metadata(selected.join("first.bin"))
                .unwrap()
                .permissions()
                .mode()
                & 0o111,
            0
        );
        assert_ne!(
            fs::metadata(selected.join("same.bin"))
                .unwrap()
                .permissions()
                .mode()
                & 0o111,
            0
        );
        assert!(!selected.join("source.rvp").exists());

        fs::rename(&held, &archive).unwrap();
    }
    let revived = d.path().join("revived");
    // Verification is deliberately run without a repository or Project context.
    let mut verify = call(d.path());
    verify
        .args(["project", "verify-release-archive"])
        .arg(&archive)
        .args([
            "--expect",
            receipt["id"].as_str().unwrap(),
            "--restore-project",
        ])
        .arg(&revived);
    if let Some(bytes) = budget {
        verify.args(["--artifact-budget", &bytes.to_string()]);
    }
    let out = verify.output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let verified: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(&verified["release_archive"], receipt);
    let restored = Project::open(&revived).unwrap();
    assert_eq!(restored.snapshot_ref(&branch).unwrap(), Some(initial));
    assert!(!revived.join(".ravel-project/runtime").exists());
    let text = d.path().join("source");
    restored
        .materialize_snapshot(&SnapshotSelector::Id(initial), &text)
        .unwrap();
    assert_eq!(fs::read(text.join("app/text")).unwrap(), b"old app\n");
    assert_eq!(fs::read(text.join("lib/text")).unwrap(), b"old lib\n");

    let expected: ObjectId = receipt["id"].as_str().unwrap().parse().unwrap();
    if !wide {
        let packed = d.path().join("packed-release-project");
        let scratch = d.path().join("packed-release-temporary");
        fs::create_dir(&scratch).unwrap();
        let packed_verify = |destination: Option<&std::path::Path>| {
            let mut command = call(d.path());
            command
                .env("TMPDIR", &scratch)
                .args(["project", "verify-release-archive"])
                .arg(&archive)
                .args([
                    "--expect",
                    receipt["id"].as_str().unwrap(),
                    "--packed-source",
                ]);
            if let Some(destination) = destination {
                command.arg("--restore-project").arg(destination);
            }
            command.output().unwrap()
        };
        for destination in [Some(packed.as_path()), None] {
            let out = packed_verify(destination);
            assert!(out.status.success(), "{out:?}");
            let mut proof: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            let placements = proof["release_archive"]
                .as_object_mut()
                .unwrap()
                .remove("packed_source_repositories")
                .unwrap();
            assert_eq!(placements.as_array().unwrap().len(), 2);
            assert_eq!(&proof["release_archive"], receipt);
            assert!(fs::read_dir(&scratch).unwrap().next().is_none());
        }
        let packed_files = d.path().join("packed-release-source");
        Project::open(&packed)
            .unwrap()
            .materialize_snapshot(&SnapshotSelector::Id(initial), &packed_files)
            .unwrap();
        for path in ["app/text", "lib/text"] {
            assert_eq!(
                fs::read(packed_files.join(path)).unwrap(),
                fs::read(text.join(path)).unwrap()
            );
        }
        assert!(!packed.join(".ravel-project/runtime").exists());

        let before_manifest = fs::read(archive.join("REPRODUCTION.json")).unwrap();
        let source_path = archive.join("source.rvp");
        let before_source = fs::read(&source_path).unwrap();
        let mut bad_source = before_source.clone();
        *bad_source.last_mut().unwrap() ^= 1;
        fs::write(&source_path, bad_source).unwrap();
        let denied = d.path().join("packed-release-refused");
        assert!(!packed_verify(Some(&denied)).status.success());
        assert!(!denied.exists());
        fs::write(&source_path, &before_source).unwrap();
        let rebuild = |expected: &str, component: &str, trust: bool, output_budget: &str| {
            let mut command = call(d.path());
            command
                .args(["project", "rebuild-release-archive"])
                .arg(&archive)
                .args([
                    "--expect",
                    expected,
                    "--component",
                    component,
                    "--pipeline",
                    "pipeline.toml",
                    "--output-budget",
                    output_budget,
                ]);
            if trust {
                command.arg("--trusted-host");
            }
            command.output().unwrap()
        };
        let exact = expected.to_string();
        let discover = |options: &[&str]| {
            call(d.path())
                .args(["project", "rebuild-release-archive"])
                .arg(&archive)
                .args(["--expect", &exact])
                .args(options)
                .output()
                .unwrap()
        };
        let planned = discover(&["--plan"]);
        assert!(
            planned.status.success(),
            "{}",
            String::from_utf8_lossy(&planned.stderr)
        );
        let planned: serde_json::Value = serde_json::from_slice(&planned.stdout).unwrap();
        let plan = &planned["archive_rebuild_plan"];
        assert_eq!(plan["archive"], *receipt);
        assert_eq!(plan["location"]["component"], "app");
        assert_eq!(plan["location"]["path"], "pipeline.toml");
        assert_eq!(
            plan["location"]["selection"],
            "discovered_by_exact_config_blob"
        );
        assert_eq!(plan["provider"], "trusted_host");
        assert_eq!(plan["prerequisites"][0]["program"], "/bin/sh");
        assert_eq!(plan["publication_eligible"], false);
        assert!(plan.get("rebuilt").is_none());
        assert!(!discover(&["--plan", "--trusted-host"]).status.success());
        assert!(!discover(&["--plan", "--component", "app"]).status.success());
        assert!(!discover(&[]).status.success());
        assert!(!discover(&["--plan", "--service", "main"]).status.success());
        let automatic = discover(&["--trusted-host"]);
        assert!(
            automatic.status.success(),
            "{}",
            String::from_utf8_lossy(&automatic.stderr)
        );
        let automatic: serde_json::Value = serde_json::from_slice(&automatic.stdout).unwrap();
        assert_eq!(automatic["archive_rebuild"]["location"], plan["location"]);
        assert_eq!(automatic["archive_rebuild"]["matches"], true);
        assert_eq!(
            automatic["archive_rebuild"]["rebuilt"]["full_coverage"],
            false
        );
        assert!(!rebuild(&exact, "app", false, "1024").status.success());
        assert!(
            !rebuild(&"0".repeat(64), "app", true, "1024")
                .status
                .success()
        );
        assert!(!rebuild(&exact, "lib", true, "1024").status.success());
        let result = rebuild(&exact, "app", true, "1024");
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let result: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
        let proof = &result["archive_rebuild"];
        assert_eq!(proof["archive"], *receipt);
        assert_eq!(proof["matches"], true);
        assert_eq!(proof["publication_eligible"], false);
        assert_ne!(proof["rebuilt"]["id"], proof["archive"]["run"]);
        assert_eq!(proof["rebuilt"]["full_coverage"], false);
        assert_eq!(proof["rebuilt"]["impact"]["archive_rebuild"], exact);
        assert_eq!(proof["services"].as_array().unwrap().len(), 2);
        for service in proof["services"].as_array().unwrap() {
            assert_eq!(service["matches"], true);
            assert_eq!(service["expected_artifact"], service["rebuilt_artifact"]);
        }
        let packed_plan = discover(&["--plan", "--packed-source"]);
        assert!(packed_plan.status.success(), "{packed_plan:?}");
        let packed_plan: serde_json::Value = serde_json::from_slice(&packed_plan.stdout).unwrap();
        let packed_plan = &packed_plan["archive_rebuild_plan"];
        assert_eq!(packed_plan["archive"]["id"], exact);
        assert_eq!(
            packed_plan["archive"]["packed_source_repositories"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        let packed_run = discover(&["--trusted-host", "--packed-source"]);
        assert!(packed_run.status.success(), "{packed_run:?}");
        let packed_run: serde_json::Value = serde_json::from_slice(&packed_run.stdout).unwrap();
        let packed_run = &packed_run["archive_rebuild"];
        assert_eq!(packed_run["archive"]["id"], exact);
        assert_eq!(packed_run["matches"], true);
        assert_eq!(packed_run["publication_eligible"], false);
        assert_eq!(packed_run["services"], proof["services"]);
        let too_small = rebuild(&exact, "app", true, "1");
        assert!(too_small.status.success());
        let failed: serde_json::Value = serde_json::from_slice(&too_small.stdout).unwrap();
        let failed = &failed["archive_rebuild"];
        assert_eq!(failed["matches"], false);
        assert_eq!(failed["rebuilt"]["state"], "failed");
        assert_eq!(failed["publication_eligible"], false);
        assert!(failed.get("failure_logs").is_none());
        assert!(!discover(&["--plan", "--failure-logs"]).status.success());
        let diagnostic = discover(&["--trusted-host", "--output-budget", "1", "--failure-logs"]);
        assert!(diagnostic.status.success(), "{diagnostic:?}");
        let diagnostic: serde_json::Value = serde_json::from_slice(&diagnostic.stdout).unwrap();
        let failed_logs = diagnostic["archive_rebuild"]["failure_logs"]
            .as_array()
            .unwrap();
        assert_eq!(failed_logs.len(), 1);
        assert_eq!(failed_logs[0]["task"], "compile");
        assert_eq!(failed_logs[0]["stderr"]["truncated"], false);
        assert_eq!(
            fs::read(archive.join("REPRODUCTION.json")).unwrap(),
            before_manifest
        );
        assert_eq!(fs::read(archive.join("source.rvp")).unwrap(), before_source);
        assert!(!revived.join(".ravel-project/runtime").exists());
    }
    let artifact = fs::read_dir(archive.join("artifacts"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let body = artifact.join("index.html");
    assert_eq!(fs::read(&body).unwrap(), b"old app\nold lib\n");
    if wide {
        let offline = artifact.join("index.offline");
        fs::rename(&body, &offline).unwrap();
        let denied = verify_static_generation_archive(&archive, Some(expected), None).unwrap_err();
        assert!(denied.to_string().contains("explicit artifact byte budget"));
        let denied = verify_static_generation_archive_with_artifact_budget(
            &archive,
            Some(expected),
            None,
            Some(logical - 1),
        )
        .unwrap_err();
        assert!(denied.to_string().contains("supplied artifact byte budget"));
        fs::rename(offline, &body).unwrap();
    }
    fs::write(artifact.join("unlisted"), "surprise").unwrap();
    assert!(
        verify_static_generation_archive_with_artifact_budget(
            &archive,
            Some(expected),
            None,
            budget
        )
        .is_err()
    );
    fs::remove_file(artifact.join("unlisted")).unwrap();
    fs::write(&body, b"bad app\nold lib\n").unwrap();
    let absent = d.path().join("must-not-exist");
    assert!(
        verify_static_generation_archive_with_artifact_budget(
            &archive,
            Some(expected),
            Some(&absent),
            budget
        )
        .is_err()
    );
    assert!(!absent.exists());
    fs::write(&body, b"old app\nold lib\n").unwrap();
    assert!(
        verify_static_generation_archive_with_artifact_budget(
            &archive,
            Some("0".repeat(64).parse().unwrap()),
            None,
            budget
        )
        .is_err()
    );
    let native = archive.join("source.rvp");
    let mut damaged = fs::read(&native).unwrap();
    let end = damaged.len() - 1;
    damaged[end] ^= 1;
    fs::write(native, damaged).unwrap();
    assert!(
        verify_static_generation_archive_with_artifact_budget(
            &archive,
            Some(expected),
            Some(&absent),
            budget
        )
        .is_err()
    );
    assert!(!absent.exists());
}
fn verify_historical_preview(archive: &std::path::Path, exact: ObjectId) {
    use std::{
        io::{Read, Write},
        net::TcpStream,
        time::Duration,
    };
    let wanted = ["main".to_owned()];
    let refused =
        ravel::release_archive::preview_static_generation_archive(archive, exact, &wanted, Some(1));
    assert!(refused.err().unwrap().to_string().contains("byte budget"));
    let mut preview =
        ravel::release_archive::preview_static_generation_archive(archive, exact, &wanted, None)
            .unwrap();
    assert!(!preview.proof.source_verified);
    assert_eq!(preview.proof.services, wanted);
    assert!(preview.proof.distinct_spool_bytes < preview.proof.logical_bytes);
    let listener = ravel::preview::StaticSite::listen(([127, 0, 0, 1], 0).into()).unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || preview.serve(listener, Some(3)));
    let request = |path: &str, headers: &str| {
        let mut socket = TcpStream::connect(address).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        write!(
            socket,
            "GET {path} HTTP/1.1\r\nHost: {address}\r\n{headers}Connection: close\r\n\r\n"
        )
        .unwrap();
        let mut reply = String::new();
        socket.read_to_string(&mut reply).unwrap();
        reply
    };
    let selected = request("/main/index.html", "");
    let etag = selected
        .lines()
        .find_map(|line| line.strip_prefix("ETag: "))
        .unwrap();
    let ranged = request(
        "/main/index.html",
        &format!("Range: bytes=4-10\r\nIf-Range: {etag}\r\n"),
    );
    let excluded = request("/mirror/index.html", "Range: bytes=4-10\r\n");
    server.join().unwrap().unwrap();
    assert!(
        selected.starts_with("HTTP/1.1 200") && selected.ends_with("old app\nold lib\n"),
        "{selected}"
    );
    assert!(ranged.starts_with("HTTP/1.1 206"), "{ranged}");
    assert!(
        ranged.contains("Content-Range: bytes 4-10/16\r\n"),
        "{ranged}"
    );
    assert!(ranged.ends_with("app\nold"), "{ranged}");
    assert!(excluded.starts_with("HTTP/1.1 404"), "{excluded}");
}

fn identity() -> Identity {
    Identity {
        name: b"Fixture".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    }
}

#[cfg(feature = "s3")]
fn overwrite_fixture_part(endpoint: &str, bucket: &str, prefix: &str, content: &[u8]) {
    use object_store::{ObjectStore, aws::AmazonS3Builder, path::Path};
    let client = AmazonS3Builder::from_env()
        .with_endpoint(endpoint)
        .with_bucket_name(bucket)
        .with_region("us-east-1")
        .with_allow_http(endpoint.starts_with("http://"))
        .build()
        .unwrap();
    let id = ravel::object::blob_id(content);
    let path = Path::parse(format!("{prefix}/project-object-parts/v1/{id}")).unwrap();
    let mut wrong = content.to_vec();
    wrong[0] ^= 1;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(client.put(&path, wrong.into()))
        .unwrap();
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "hashes more than 512 MiB of logical output in a disposable Project"]
fn spooled_project_policy_can_promote_and_recover_an_artifact_above_512_mib() {
    use ravel::release_archive::ReleaseArchiveOptions;
    let temp = tempfile::tempdir().unwrap();
    let app_path = temp.path().join("app");
    let root = temp.path().join("project");
    fs::create_dir(&app_path).unwrap();
    fs::create_dir(&root).unwrap();
    let app = Repository::initialize(&app_path).unwrap();
    let project = Project::initialize(&root, "wide-artifact").unwrap();
    let branch = "main".parse().unwrap();
    let part = (8u64 << 20) + (256 << 10);
    let files: Vec<_> = (0..64).map(|i| format!("part{i:02}.bin")).collect();
    let index = "wide output";
    let total = part * files.len() as u64 + index.len() as u64;
    let command = format!(
        "printf '{index}' > index.html; truncate -s {part} part00.bin; {}",
        files[1..]
            .iter()
            .map(|name| format!("ln part00.bin {name}"))
            .collect::<Vec<_>>()
            .join("; "),
    );
    let outputs: Vec<_> = files
        .iter()
        .map(String::as_str)
        .chain(std::iter::once("index.html"))
        .collect();
    fs::write(
        app_path.join("pipeline.toml"),
        format!(
            "schema=1\nname='wide'\n[[tasks]]\nname='build'\nargv={}\noutputs={}\n",
            serde_json::json!(["/bin/sh", "-ec", command]),
            serde_json::json!(outputs),
        ),
    )
    .unwrap();
    app.stage_files(vec!["pipeline.toml".parse().unwrap()])
        .unwrap();
    app.commit_staged(&branch, identity(), b"wide output".to_vec())
        .unwrap();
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
    let proposed = project
        .prepare_snapshot(&branch, None, &BTreeMap::new())
        .unwrap();
    let published = project.resume_snapshot(proposed.operation).unwrap();
    let selector = SnapshotSelector::Id(published.id);
    let config = "pipeline.toml".parse().unwrap();
    let plan = project.pipeline_plan(&selector, "app", &config).unwrap();
    let store = RunStore::open(&root.join(".ravel-project"), true)
        .unwrap()
        .with_artifact_byte_budget(Some(total));
    let run = store
        .run_trusted_host(&plan, |path| {
            project.materialize_snapshot(&selector, path).map(|_| ())
        })
        .unwrap();
    assert_eq!(run.state, "succeeded");
    let spec =
        ReleaseSpec::parse("schema=1\nmigration='none'\n[[services]]\nname='wide'\ntask='build'\n")
            .unwrap();
    assert!(
        project
            .release_plan(&selector, run.id, &spec)
            .unwrap_err()
            .to_string()
            .contains("byte budget")
    );
    let explicit = project
        .release_plan_with_payload_budget(&selector, run.id, &spec, Some(total))
        .unwrap();
    project
        .rollout_init_spooled("short", 26091, total - 1)
        .unwrap();
    assert!(
        project
            .rollout_promote("short", None, &selector, run.id, &spec)
            .unwrap_err()
            .to_string()
            .contains("disk budget")
    );
    assert_eq!(project.rollout_status("short").unwrap().desired, None);
    let candidate = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = candidate.local_addr().unwrap().port();
    drop(candidate);
    project.rollout_init_spooled("wide", port, total).unwrap();
    let generation = project
        .rollout_promote("wide", None, &selector, run.id, &spec)
        .unwrap();
    assert_eq!(generation.release, explicit.id);
    use std::{
        io::{Read, Write},
        net::TcpStream,
        process::Command,
        time::Duration,
    };
    let mut serving = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(&root)
        .args(["project", "rollout", "serve", "wide", "--requests", "1"])
        .spawn()
        .unwrap();
    let requested = (|| {
        let mut socket = None;
        for _ in 0..150 {
            match TcpStream::connect(("127.0.0.1", port)) {
                Ok(stream) => {
                    socket = Some(stream);
                    break;
                }
                Err(_) if serving.try_wait()?.is_none() => {
                    std::thread::sleep(Duration::from_millis(20))
                }
                Err(error) => return Err(error),
            }
        }
        let mut socket =
            socket.ok_or_else(|| std::io::Error::other("wide rollout never started"))?;
        socket.set_read_timeout(Some(Duration::from_secs(3)))?;
        write!(
            socket,
            "GET /wide/index.html HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        )?;
        let mut reply = String::new();
        socket.read_to_string(&mut reply)?;
        Ok::<_, std::io::Error>(reply)
    })();
    if requested.is_err() {
        let _ = serving.kill();
    }
    assert!(serving.wait().unwrap().success());
    let reply = requested.unwrap();
    assert!(
        reply.starts_with("HTTP/1.1 200") && reply.ends_with(index),
        "{reply}"
    );
    #[cfg(feature = "signing")]
    project.rollout_statement("wide", generation.id).unwrap();
    let flat = temp.path().join("wide-flat");
    assert!(
        project
            .export_static_generation_with_artifact_budget(
                "wide",
                generation.id,
                &flat,
                Some(total - 1),
            )
            .is_err()
    );
    assert!(!flat.exists());
    let flat_receipt = project
        .export_static_generation_with_artifact_budget("wide", generation.id, &flat, Some(total))
        .unwrap();
    assert_eq!(flat_receipt.logical_artifact_bytes, Some(total));
    assert!(!flat_receipt.body_bank);
    let restored_flat = temp.path().join("restored-wide-flat");
    let exact = flat_receipt.id.parse().unwrap();
    assert!(
        verify_static_generation_archive_with_artifact_budget(
            &flat,
            Some(exact),
            Some(&restored_flat),
            Some(total - 1),
        )
        .is_err()
    );
    assert!(!restored_flat.exists());
    assert_eq!(
        verify_static_generation_archive_with_artifact_budget(
            &flat,
            Some(exact),
            Some(&restored_flat),
            Some(total),
        )
        .unwrap()
        .id,
        flat_receipt.id
    );
    let verified_project = Project::open_read_only(&restored_flat).unwrap();
    assert_eq!(
        verified_project.resolve_snapshot(&selector).unwrap().id,
        published.id
    );
    fs::remove_dir_all(&flat).unwrap();
    let archive = temp.path().join("release");
    let receipt = project
        .export_static_generation_profile(
            "wide",
            generation.id,
            &archive,
            ReleaseArchiveOptions {
                body_bank: true,
                compact_source: false,
                artifact_budget: Some(total),
                source: Default::default(),
            },
        )
        .unwrap();
    assert_eq!(receipt.logical_artifact_bytes, Some(total));
    let physical_bodies: u64 = fs::read_dir(archive.join("blobs"))
        .unwrap()
        .map(|row| row.unwrap().metadata().unwrap().len())
        .sum();
    assert_eq!(physical_bodies, part + index.len() as u64);
    let release = receipt.id.parse().unwrap();
    drop(project);
    drop(app);
    fs::rename(&root, temp.path().join("project-offline")).unwrap();
    fs::rename(&app_path, temp.path().join("app-offline")).unwrap();
    let restored = temp.path().join("restored");
    verify_static_generation_archive_with_artifact_budget(
        &archive,
        Some(release),
        Some(&restored),
        Some(total),
    )
    .unwrap();
    assert!(!restored.join(".ravel-project/runtime").exists());
}

#[test]
fn project_delivery_pages_by_stable_component_before_counting_matches() {
    use ravel::{
        change_sets::ChangeSelection,
        changes::RevisionCapture,
        project_history::{DeliveryQuery, RolloutPinQuery},
    };
    let temp = tempfile::tempdir().unwrap();
    let owner = temp.path().join("source");
    fs::create_dir(&owner).unwrap();
    let repo = Repository::initialize(&owner).unwrap();
    let main = "main".parse().unwrap();
    fs::write(owner.join("file"), b"original\n").unwrap();
    fs::write(
        owner.join("pipeline.toml"),
        b"schema=1\nname='delivery'\n[[tasks]]\nname='build'\nargv=['/bin/sh','-c','cat app/file > index.html']\noutputs=['index.html']\n",
    )
    .unwrap();
    repo.stage_files(vec![
        "file".parse().unwrap(),
        "pipeline.toml".parse().unwrap(),
    ])
    .unwrap();
    let commit = repo
        .commit_staged(&main, identity(), b"original".to_vec())
        .unwrap();
    let change = repo
        .create_change("proposal", "update file", &Revision::Current)
        .unwrap();
    fs::write(owner.join("file"), b"changed\n").unwrap();
    let revision = repo
        .revise_change(
            "proposal",
            RevisionCapture {
                expected: change.current.id,
                include: vec!["file".parse().unwrap()],
                remove: vec![],
                author: identity(),
                message: "candidate".into(),
            },
        )
        .unwrap();

    let root = temp.path().join("project");
    fs::create_dir(&root).unwrap();
    let project = Project::initialize(&root, "delivery").unwrap();
    let mount = || {
        project
            .add_component(
                &repo,
                ComponentSpec {
                    name: "app".into(),
                    mount: "app".into(),
                    role: "source".into(),
                    requires: vec![],
                },
            )
            .unwrap()
    };
    let capture = |base| {
        let pending = project
            .prepare_snapshot(&main, base, &BTreeMap::new())
            .unwrap();
        SnapshotSelector::Id(project.resume_snapshot(pending.operation).unwrap().id)
    };
    let older = mount();
    let old_snapshot = capture(None);
    project.remove_component("app").unwrap();
    let newer = mount();
    assert_ne!(older.id, newer.id);
    assert_eq!(older.repository, newer.repository);
    let SnapshotSelector::Id(old_id) = old_snapshot else {
        unreachable!()
    };
    let new_snapshot = capture(Some(old_id));
    let selection = BTreeMap::from([(
        "app".into(),
        ChangeSelection {
            change: "proposal".into(),
            revision: Some(revision.id),
        },
    )]);
    let old_set = project
        .create_change_set("older", "previous component", &old_snapshot, &selection)
        .unwrap();
    let new_set = project
        .create_change_set("newer", "replacement component", &new_snapshot, &selection)
        .unwrap();
    let store = RunStore::open(&root.join(".ravel-project"), true).unwrap();
    let spec =
        ReleaseSpec::parse("schema=1\nmigration='none'\n[[services]]\nname='app'\ntask='build'\n")
            .unwrap();
    project.rollout_init("preview", 27621).unwrap();
    let promote = |snapshot: &SnapshotSelector, expected| {
        let plan = project
            .pipeline_plan(snapshot, "app", &"pipeline.toml".parse().unwrap())
            .unwrap();
        let run = store
            .run_trusted_host(&plan, |into| {
                project.materialize_snapshot(snapshot, into).map(|_| ())
            })
            .unwrap();
        project
            .rollout_promote("preview", expected, snapshot, run.id, &spec)
            .unwrap()
    };
    let old_generation = promote(&old_snapshot, None);
    let new_generation = promote(&new_snapshot, Some(old_generation.id));

    // Newest Change Set wins repository-wide; it is not the old component.
    // The scan budget counts examined rows, but the matching limit must not.
    let request = |anchor: &SnapshotSelector, carries, scan| {
        project
            .delivery_evidence(&DeliveryQuery {
                component: "app",
                commit,
                anchor,
                references: std::slice::from_ref(&main),
                carries,
                retained: true,
                pending_before: None,
                rollout_after: None,
                scan,
                limit: 1,
            })
            .unwrap()
    };
    for carries in [false, true] {
        let old = request(&old_snapshot, carries, 2);
        assert_eq!(old.component, older.id);
        assert_eq!(old.pending.scanned, 2);
        assert_eq!(old.pending.matches[0].id, old_set.id);
        assert_eq!(old.pending.matches[0].pins[0].component, older.id);
        assert!(old.pending.next_before.is_none());
        assert_eq!(old.published_refs[0].relation, "component_not_pinned");

        let bounded = request(&old_snapshot, carries, 1);
        assert_eq!(bounded.pending.scanned, 1);
        assert!(bounded.pending.matches.is_empty());
        assert_eq!(bounded.pending.next_before, Some(new_set.id));

        // Rollout cursors traverse generation UUID order, not creation order.
        // Ask for whichever component lies behind the competing first match.
        let (later, generation, component) = if old_generation.id > new_generation.id {
            (&old_snapshot, old_generation.id, older.id)
        } else {
            (&new_snapshot, new_generation.id, newer.id)
        };
        let delivered = request(later, carries, 2);
        assert_eq!(delivered.rollouts.scanned, 2);
        assert_eq!(delivered.rollouts.matches[0].generation.id, generation);
        assert_eq!(delivered.rollouts.matches[0].components, [component]);
        assert!(delivered.rollouts.next.is_none());
    }
    let repository = project
        .rollout_pin_evidence(&RolloutPinQuery {
            repository: repo.info().id,
            commit,
            after: None,
            scan: 2,
            limit: 2,
            retained: true,
        })
        .unwrap();
    assert_eq!(repository.matches.len(), 2);
}

#[test]
fn selected_offline_release_rebuild_captures_only_declared_inputs_after_full_verification() {
    use ravel::release_archive::{
        ArchiveRebuild, ReleaseSourceBudget, rebuild_static_generation_archive,
    };
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    fs::create_dir(&root).unwrap();
    let project = Project::initialize(&root, "source-projection").unwrap();
    let branch = "main".parse().unwrap();
    let config = r#"schema=1
name="projection"
isolated_jobs=2
[[tasks]]
name="prepare"
argv=["/bin/sh","-c","test ! -e deps/lib/large.bin && cat apps/site/input > prepared"]
inputs=["apps/site/input"]
outputs=["prepared"]
deterministic_host_cache=true
[[tasks]]
name="join"
needs=["prepare"]
argv=["/bin/sh","-c","cat prepared deps/lib/input > index.html"]
inputs=["deps/lib/input"]
outputs=["index.html"]
deterministic_host_cache=true
[[tasks]]
name="full"
argv=["/bin/sh","-c","test -s deps/lib/large.bin && printf wide > index.html"]
outputs=["index.html"]
"#;
    let mut owners = Vec::new();
    for (name, mount, bytes) in [
        ("site", "apps/site", b"app\n".as_slice()),
        ("lib", "deps/lib", b"library\n".as_slice()),
    ] {
        let path = temp.path().join(name);
        fs::create_dir(&path).unwrap();
        let repo = Repository::initialize(&path).unwrap();
        fs::write(path.join("input"), bytes).unwrap();
        let mut add = vec!["input".parse().unwrap()];
        if name == "site" {
            fs::write(path.join("pipeline.toml"), config).unwrap();
            add.push("pipeline.toml".parse().unwrap());
        } else {
            fs::write(path.join("large.bin"), vec![19; 1 << 20]).unwrap();
            add.push("large.bin".parse().unwrap());
        }
        repo.stage_files(add).unwrap();
        repo.commit_staged(&branch, identity(), b"inputs".to_vec())
            .unwrap();
        project
            .add_component(
                &repo,
                ComponentSpec {
                    name: name.into(),
                    mount: mount.into(),
                    role: "source".into(),
                    requires: vec![],
                },
            )
            .unwrap();
        owners.push(path);
    }
    let pending = project
        .prepare_snapshot(&branch, None, &BTreeMap::new())
        .unwrap();
    let snapshot = project.resume_snapshot(pending.operation).unwrap().id;
    let anchor = SnapshotSelector::Id(snapshot);
    let config_path = "pipeline.toml".parse().unwrap();
    let plan = project
        .pipeline_plan(&anchor, "site", &config_path)
        .unwrap();
    let store = RunStore::open(&root.join(".ravel-project"), true).unwrap();
    let base = store
        .run_trusted_host(&plan, |into| {
            project.materialize_snapshot(&anchor, into).map(|_| ())
        })
        .unwrap();
    assert_eq!(base.state, "succeeded");
    let spec = ReleaseSpec::parse(
        "schema=1\nmigration='none'\n[[services]]\nname='site'\ntask='join'\n[[services]]\nname='wide'\ntask='full'\n",
    ).unwrap();
    project.rollout_init("test", 27639).unwrap();
    let deployment = project
        .rollout_promote("test", None, &anchor, base.id, &spec)
        .unwrap();
    let archive = temp.path().join("release");
    let receipt = project
        .export_static_generation("test", deployment.id, &archive)
        .unwrap();
    drop(store);
    drop(project);
    for source in owners.iter().chain(std::iter::once(&root)) {
        fs::rename(source, source.with_extension("offline")).unwrap();
    }

    let expected = receipt.id.parse().unwrap();
    let rebuild = |services: &[String]| {
        rebuild_static_generation_archive(
            &archive,
            expected,
            ArchiveRebuild {
                archived_outputs: Default::default(),
                failure_logs: false,
                location: Some(("site", &config_path)),
                services,
                docker: false,
                artifact_budget: None,
                output_budget: None,
                source_budget: ReleaseSourceBudget::default(),
                packed_source: false,
                max_output_differences: 10,
            },
        )
        .unwrap()
    };
    let selected = rebuild(&["site".into()]);
    assert!(selected.matches);
    assert!(!selected.publication_eligible);
    assert!(!selected.rebuilt.full_coverage);
    assert_ne!(selected.rebuilt.id, base.id);
    let projection = selected.source_projection.unwrap();
    assert_eq!(
        projection.declared_paths,
        ["apps/site/input", "deps/lib/input"]
    );
    assert_eq!(projection.source_bytes, 12);
    assert_eq!(selected.services[0].service, "site");
    let overall = rebuild(&[]);
    assert!(overall.matches);
    assert!(overall.source_projection.is_none());
    assert_eq!(overall.services.len(), 2);
}
