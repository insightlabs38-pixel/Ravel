#![cfg(unix)]

use ravel::{
    format::Identity,
    object::ObjectId,
    project::{ComponentSpec, Project},
    repository::Repository,
    run_store::RunStore,
};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
};
use uuid::Uuid;

const DEFINITION: &str = r#"
schema=1
name='portable-action-fixture'
isolated_jobs=2
[[tasks]]
name='alpha'
argv=['/bin/sh','-c','cat app/input > first']
inputs=['app/input']
outputs=['first']
deterministic_host_cache=true
[[tasks]]
name='beta'
argv=['/bin/sh','-c','cat lib/input > second']
inputs=['lib/input']
outputs=['second']
deterministic_host_cache=true
[[tasks]]
name='joined'
argv=['/bin/sh','-c','cat app/prefix first second > output']
needs=['alpha','beta']
inputs=['app/prefix']
outputs=['output']
deterministic_host_cache=true
"#;

struct Product {
    project: Project,
    snapshot: ObjectId,
}
impl Product {
    fn new(base: &Path, name: &str, a: &str) -> Self {
        Self::with_definition(base, name, a, DEFINITION)
    }
    fn with_definition(base: &Path, name: &str, a: &str, definition: &str) -> Self {
        let root = base.join(name);
        fs::create_dir(&root).unwrap();
        let project = Project::initialize(&root, name).unwrap();
        for (component, content) in [("app", a), ("lib", "B")] {
            let local = root.join(component);
            fs::create_dir(&local).unwrap();
            let repo = Repository::initialize(&local).unwrap();
            fs::write(local.join("input"), content).unwrap();
            let mut paths = vec!["input".parse().unwrap()];
            if component == "app" {
                for (path, bytes) in [
                    ("prefix", "p:"),
                    ("pipeline.toml", definition),
                    ("unrelated", name),
                ] {
                    fs::write(local.join(path), bytes).unwrap();
                    paths.push(path.parse().unwrap());
                }
            }
            repo.stage_files(paths).unwrap();
            repo.commit_staged(
                &"main".parse().unwrap(),
                Identity {
                    name: b"Fixture".to_vec(),
                    email: b"fixture@example.test".to_vec(),
                    seconds: 1,
                    offset_minutes: 0,
                },
                name.as_bytes().to_vec(),
            )
            .unwrap();
            project
                .add_component(
                    &repo,
                    ComponentSpec {
                        name: component.into(),
                        mount: component.into(),
                        role: "source".into(),
                        requires: vec![],
                    },
                )
                .unwrap();
        }
        let prepared = project
            .prepare_snapshot(&"main".parse().unwrap(), None, &BTreeMap::new())
            .unwrap();
        let snapshot = project.resume_snapshot(prepared.operation).unwrap().id;
        Self { project, snapshot }
    }
    fn command(&self) -> Command {
        let mut cli = Command::new(env!("CARGO_BIN_EXE_ravel"));
        cli.args(["--json", "--at"]).arg(&self.project.info().root);
        cli
    }
    fn runtime(&self) -> PathBuf {
        self.project
            .info()
            .root
            .join(".ravel-project")
            .join("runtime")
    }
    fn run(&self, donor: Option<&Product>, scope: &str) -> serde_json::Value {
        let mut cli = self.command();
        cli.args([
            "pipeline",
            "run",
            "pipeline.toml",
            "--snapshot",
            &self.snapshot.to_string(),
            "--component",
            "app",
            "--trusted-host",
            "--host-cache-scope",
            scope,
            "--host-cache-observe",
        ]);
        if let Some(donor) = donor {
            cli.arg("--host-cache-from-project")
                .arg(&donor.project.info().root);
        }
        let out = cli.output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()["run"].clone()
    }
    fn store(&self) -> RunStore {
        RunStore::open(&self.project.info().root.join(".ravel-project"), false).unwrap()
    }
}
fn run_id(run: &serde_json::Value) -> Uuid {
    run["id"].as_str().unwrap().parse().unwrap()
}

fn cache_report(product: &Product, id: Uuid) -> serde_json::Value {
    let output = product
        .command()
        .args(["pipeline", "cache-report", &id.to_string(), "--project"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()["isolated_cache"].clone()
}

#[test]
fn cross_project_cache_keeps_producer_and_exact_outputs_after_donor_disappears() {
    let t = tempfile::tempdir().unwrap();
    let donor = Product::new(t.path(), "donor", "A");
    let dest = Product::new(t.path(), "recipient", "A");
    let edit = Product::new(t.path(), "edited", "changed");
    let different_scope = Product::new(t.path(), "different-scope", "A");
    assert_ne!(donor.project.info().id, dest.project.info().id);
    assert_ne!(donor.snapshot, dest.snapshot);
    let fresh = donor.run(None, "local-tools-1");
    assert_eq!(fresh["full_coverage"], true);
    let cold = cache_report(&donor, run_id(&fresh));
    assert_eq!(cold["misses"].as_array().unwrap().len(), 3);
    assert!(
        cold["misses"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["reason"] == "no_matching_evidence")
    );
    assert_eq!(cold["replays"], serde_json::json!([]));
    let artifacts = donor.store().run_artifacts(run_id(&fresh)).unwrap();
    let donor_db = donor.runtime().join("state.sqlite");
    let before_donor = fs::read(&donor_db).unwrap();
    let recipient = dest.run(Some(&donor), "local-tools-1");
    let after = dest.store().receipt(run_id(&recipient)).unwrap();
    assert!(!after.full_coverage);
    assert_eq!(after.task_replays.len(), 3);
    assert!(after.task_replays.iter().all(
        |e| e.producer == run_id(&fresh) && e.producer_project == Some(donor.project.info().id)
    ));
    assert_eq!(dest.store().run_artifacts(after.id).unwrap(), artifacts);
    let edited = edit.run(Some(&donor), "local-tools-1");
    let after_edit = edit.store().receipt(run_id(&edited)).unwrap();
    assert!(!after_edit.full_coverage);
    assert_eq!(after_edit.task_replays.len(), 1);
    assert_eq!(after_edit.task_replays[0].task, "beta");
    let edited_explanation = cache_report(&edit, after_edit.id);
    assert_eq!(edited_explanation["replays"][0]["task"], "beta");
    assert_eq!(
        edited_explanation["misses"],
        serde_json::json!([
            {"task":"alpha","reason":"no_matching_evidence"},
            {"task":"joined","reason":"no_matching_evidence"}
        ])
    );
    let incompatible = different_scope.run(Some(&donor), "local-tools-2");
    assert_eq!(incompatible["full_coverage"], true);
    assert!(
        different_scope
            .store()
            .receipt(run_id(&incompatible))
            .unwrap()
            .task_replays
            .is_empty()
    );
    assert_eq!(donor.store().recent(20).unwrap().len(), 1);
    assert_eq!(fs::read(donor_db).unwrap(), before_donor);
    assert_eq!(
        fs::read(donor.project.info().root.join("app/input")).unwrap(),
        b"A"
    );
    fs::rename(&donor.project.info().root, t.path().join("offline")).unwrap();
    let persisted = cache_report(&dest, after.id);
    assert_eq!(persisted["replays"].as_array().unwrap().len(), 3);
    assert_eq!(persisted["misses"], serde_json::json!([]));

    let joined = artifacts
        .iter()
        .find(|(task, _)| task == "joined")
        .unwrap()
        .1
        .id
        .parse()
        .unwrap();
    let output = t.path().join("output");
    dest.store().materialize_artifact(joined, &output).unwrap();
    assert_eq!(fs::read(output.join("output")).unwrap(), b"p:AB");
    assert_eq!(
        dest.store().receipt(after.id).unwrap().task_replays.len(),
        3
    );
    let chained = Product::new(t.path(), "do-not-chain", "A");
    let rerun = chained.run(Some(&dest), "local-tools-1");
    assert_eq!(rerun["full_coverage"], true);
    assert!(
        chained
            .store()
            .receipt(run_id(&rerun))
            .unwrap()
            .task_replays
            .is_empty()
    );
}

#[test]
fn damaged_or_uninitialized_donor_is_not_a_replay_source() {
    let t = tempfile::tempdir().unwrap();
    let donor = Product::new(t.path(), "donor", "A");
    let dest = Product::new(t.path(), "recipient", "A");
    let initial = dest.run(Some(&donor), "empty");
    assert_eq!(initial["full_coverage"], true);
    assert!(!donor.runtime().exists());
    let from = donor.run(None, "toolchain");
    let artifacts = donor.store().run_artifacts(run_id(&from)).unwrap();
    let alpha = &artifacts
        .iter()
        .find(|(task, _)| task == "alpha")
        .unwrap()
        .1
        .entries[0]
        .blob;
    fs::write(
        donor
            .runtime()
            .join("artifact-pool/objects")
            .join(&alpha[..2])
            .join(&alpha[2..]),
        b"not the declared file",
    )
    .unwrap();
    let observed = dest.run(Some(&donor), "toolchain");
    let observed = dest.store().receipt(run_id(&observed)).unwrap();
    assert_eq!(observed.state, "succeeded");
    assert_eq!(
        observed
            .attempts
            .iter()
            .find(|a| a.task == "alpha")
            .unwrap()
            .exit_code,
        Some(0)
    );
    assert_eq!(observed.task_replays.len(), 2);
    assert!(observed.task_replays.iter().all(|e| e.task != "alpha"));
    assert_eq!(dest.store().run_artifacts(observed.id).unwrap(), artifacts);
    assert_eq!(
        cache_report(&dest, observed.id)["misses"],
        serde_json::json!([
            {"task":"alpha","reason":"unverified_artifact"}
        ])
    );
}

#[test]
fn cross_project_conflicting_fresh_evidence_runs_instead_of_picking_a_winner() {
    let t = tempfile::tempdir().unwrap();
    let outside = t.path().join("unmanaged-fixture");
    let definition = DEFINITION.replace(
        "'cat app/input > first'",
        &format!(
            r#"'cat "$1" > first','fixture',{}"#,
            serde_json::to_string(&outside).unwrap()
        ),
    );
    let donor = Product::with_definition(t.path(), "donor", "same", &definition);
    let dest = Product::with_definition(t.path(), "recipient", "same", &definition);
    // Same declared action key on purpose: this invalid determinism label cannot
    // describe changes to this disposable outside input.
    fs::write(&outside, "A").unwrap();
    let left = donor.run(None, "misdeclared-toolchain");
    fs::write(&outside, "B").unwrap();
    let right = dest.run(None, "misdeclared-toolchain");
    let alpha = |product: &Product, run: Uuid| {
        product
            .store()
            .run_artifacts(run)
            .unwrap()
            .into_iter()
            .find(|(task, _)| task == "alpha")
            .unwrap()
            .1
            .id
    };
    assert_ne!(alpha(&donor, run_id(&left)), alpha(&dest, run_id(&right)));
    fs::write(&outside, "C").unwrap();
    let decide = dest.run(Some(&donor), "misdeclared-toolchain");
    let decide = dest.store().receipt(run_id(&decide)).unwrap();
    assert_eq!(
        decide
            .attempts
            .iter()
            .find(|a| a.task == "alpha")
            .unwrap()
            .exit_code,
        Some(0)
    );
    assert!(
        decide
            .task_replays
            .iter()
            .all(|replay| replay.task != "alpha")
    );
    let explanation = cache_report(&dest, decide.id);
    assert!(
        explanation["misses"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["task"] == "alpha" && row["reason"] == "conflicting_evidence")
    );
    let output = t.path().join("fresh-alpha");
    dest.store()
        .materialize_artifact(alpha(&dest, decide.id).parse().unwrap(), &output)
        .unwrap();
    assert_eq!(fs::read(output.join("first")).unwrap(), b"C");
}

#[cfg(feature = "signing")]
#[test]
fn portable_action_uses_exact_key_and_keeps_its_receipt_without_the_producer() {
    use ravel::signing;
    let t = tempfile::tempdir().unwrap();
    let donor = Product::new(t.path(), "capsule-donor", "A");
    let recipient = Product::new(t.path(), "capsule-recipient", "A");
    let changed = Product::new(t.path(), "capsule-changed-content", "B");
    let wrong_scope = Product::new(t.path(), "capsule-changed-scope", "A");
    let damaged = Product::new(t.path(), "capsule-late-damage", "A");
    let source = donor.project.info().id;
    let full = donor.run(None, "cache-scope-v1");
    assert_eq!(full["full_coverage"], true);
    let run = run_id(&full);
    let source_artifacts = donor.store().run_artifacts(run).unwrap();
    let seed = t.path().join("fixture.seed");
    let key = t.path().join("fixture.public");
    signing::generate(&seed, &key).unwrap();
    let other_seed = t.path().join("other.seed");
    let other_key = t.path().join("other.public");
    signing::generate(&other_seed, &other_key).unwrap();
    let capsule = t.path().join("verified.action");
    let ordinary = t.path().join("ordinary.output");
    let pack = |dest: &Path, cache: bool| {
        let mut c = donor.command();
        c.args([
            "signature",
            "pack-output",
            "--project",
            "--run",
            &run.to_string(),
            "--task",
            "alpha",
            "--private",
        ])
        .arg(&seed)
        .arg("--into")
        .arg(dest);
        if cache {
            c.arg("--cache-action");
        }
        let result = c.output().unwrap();
        assert!(result.status.success(), "{result:?}");
        serde_json::from_slice::<serde_json::Value>(&result.stdout).unwrap()
    };
    let signed = pack(&capsule, true);
    let action = signed["capsule"]["cache_action"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(action, source_artifacts[0].1.id);
    assert!(pack(&ordinary, false)["capsule"]["cache_action"].is_null());

    let bogus_header = t.path().join("altered-action");
    let bytes = fs::read(&capsule).unwrap();
    let at = bytes
        .windows(action.len())
        .position(|s| s == action.as_bytes())
        .unwrap();
    let mut altered = bytes.clone();
    altered[at] = if altered[at] == b'a' { b'b' } else { b'a' };
    fs::write(&bogus_header, altered).unwrap();
    let bogus_payload = t.path().join("altered-payload");
    let mut corrupted = bytes;
    *corrupted.last_mut().unwrap() ^= 1;
    fs::write(&bogus_payload, corrupted).unwrap();

    let gone = donor.project.info().root.clone();
    drop(donor);
    fs::remove_dir_all(gone).unwrap();
    let invoke = |target: &Product, selected: &Path, signer: &Path, scope: &str, producer: Uuid| {
        target
            .command()
            .args([
                "pipeline",
                "run",
                "pipeline.toml",
                "--snapshot",
                &target.snapshot.to_string(),
                "--component",
                "app",
                "--trusted-host",
                "--host-cache-scope",
                scope,
                "--host-cache-capsule",
            ])
            .arg(selected)
            .arg("--host-cache-capsule-key")
            .arg(signer)
            .args(["--host-cache-capsule-project", &producer.to_string()])
            .output()
            .unwrap()
    };
    for (input, trusted, scope) in [
        (&capsule, &other_key, source),
        (&bogus_header, &key, source),
        (&ordinary, &key, source),
        (&capsule, &key, Uuid::new_v4()),
    ] {
        let out = invoke(&recipient, input, trusted, "cache-scope-v1", scope);
        assert!(!out.status.success(), "{out:?}");
    }
    let accepted = invoke(&recipient, &capsule, &key, "cache-scope-v1", source);
    assert!(accepted.status.success(), "{accepted:?}");
    let accepted = serde_json::from_slice::<serde_json::Value>(&accepted.stdout).unwrap();
    let after = recipient.store().receipt(run_id(&accepted["run"])).unwrap();
    assert!(!after.full_coverage);
    assert_eq!(after.task_replays.len(), 1);
    let hit = &after.task_replays[0];
    assert_eq!(hit.task, "alpha");
    assert_eq!(hit.action, action);
    assert_eq!(hit.producer_project, Some(source));
    assert_eq!(hit.producer, run);
    assert_eq!(
        hit.capsule.as_ref().unwrap().signer,
        signing::fingerprint(&signing::read_public(&key).unwrap())
    );
    assert_eq!(
        recipient.store().run_artifacts(after.id).unwrap(),
        source_artifacts
    );
    for (dest, path, scope) in [
        (&changed, &capsule, "cache-scope-v1"),
        (&wrong_scope, &capsule, "other-toolchain"),
        (&damaged, &bogus_payload, "cache-scope-v1"),
    ] {
        let out = invoke(dest, path, &key, scope, source);
        assert!(out.status.success(), "{out:?}");
        let after = serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap();
        assert_eq!(after["run"]["full_coverage"], true);
        assert!(after["run"]["task_replays"].is_null());
    }
    let no_recursive = recipient
        .command()
        .args([
            "signature",
            "pack-output",
            "--project",
            "--cache-action",
            "--run",
            &after.id.to_string(),
            "--task",
            "alpha",
            "--private",
        ])
        .arg(&seed)
        .arg("--into")
        .arg(t.path().join("no-reexport"))
        .output()
        .unwrap();
    assert!(!no_recursive.status.success());
    assert!(!t.path().join("no-reexport").exists());
}

#[cfg(feature = "signing")]
#[test]
fn signed_portable_evidence_cannot_override_a_conflicting_fresh_local_artifact() {
    use ravel::signing;
    let temp = tempfile::tempdir().unwrap();
    let external = temp.path().join("undeclared-controlled-fixture");
    let definition = DEFINITION.replace(
        "'cat app/input > first'",
        &format!(
            r#"'cat "$1" > first','local-fixture',{}"#,
            serde_json::to_string(&external).unwrap()
        ),
    );
    let donor = Product::with_definition(temp.path(), "conflict-donor", "same", &definition);
    let recipient = Product::with_definition(temp.path(), "conflict-reader", "same", &definition);
    fs::write(&external, b"donor output").unwrap();
    let original = donor.run(None, "known-conflicting-action");
    let key = temp.path().join("public");
    let seed = temp.path().join("private");
    signing::generate(&seed, &key).unwrap();
    let capsule = temp.path().join("candidate");
    donor
        .store()
        .pack_signed_cache_action(
            signing::OutputSelection {
                scope: donor.project.info().id,
                run: run_id(&original),
                task: "alpha",
            },
            &signing::read_private(&seed).unwrap(),
            &capsule,
        )
        .unwrap();
    fs::write(&external, b"previous local output").unwrap();
    let _ = recipient.run(None, "known-conflicting-action");
    fs::write(&external, b"newly executed output").unwrap();
    let result = recipient
        .command()
        .args([
            "pipeline",
            "run",
            "pipeline.toml",
            "--snapshot",
            &recipient.snapshot.to_string(),
            "--component",
            "app",
            "--trusted-host",
            "--host-cache-scope",
            "known-conflicting-action",
            "--host-cache-capsule",
        ])
        .arg(&capsule)
        .arg("--host-cache-capsule-key")
        .arg(&key)
        .args([
            "--host-cache-capsule-project",
            &donor.project.info().id.to_string(),
        ])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let result = serde_json::from_slice::<serde_json::Value>(&result.stdout).unwrap();
    let actual = recipient.store();
    let id = run_id(&result["run"]);
    let receipt = actual.receipt(id).unwrap();
    assert!(receipt.task_replays.iter().all(|row| row.task != "alpha"));
    let artifact = actual
        .run_artifacts(id)
        .unwrap()
        .into_iter()
        .find(|(task, _)| task == "alpha")
        .unwrap()
        .1;
    let dest = temp.path().join("executed");
    actual
        .materialize_artifact(artifact.id.parse().unwrap(), &dest)
        .unwrap();
    assert_eq!(
        fs::read(dest.join("first")).unwrap(),
        b"newly executed output"
    );
}

#[cfg(feature = "signing")]
fn capsule_command(
    recipient: &Product,
    capsules: &[&Path],
    key: &Path,
    producer: Uuid,
    scope: &str,
) -> Command {
    let mut cli = recipient.command();
    cli.args([
        "pipeline",
        "run",
        "pipeline.toml",
        "--snapshot",
        &recipient.snapshot.to_string(),
        "--component",
        "app",
        "--trusted-host",
        "--host-cache-scope",
        scope,
        "--host-cache-capsule-project",
        &producer.to_string(),
        "--host-cache-capsule-key",
    ])
    .arg(key);
    for file in capsules {
        cli.arg("--host-cache-capsule").arg(file);
    }
    cli
}

#[cfg(feature = "signing")]
fn capsule_run(
    recipient: &Product,
    capsules: &[&Path],
    key: &Path,
    producer: Uuid,
    scope: &str,
) -> serde_json::Value {
    let output = capsule_command(recipient, capsules, key, producer, scope)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()["run"].clone()
}

#[cfg(feature = "signing")]
#[test]
fn a_signed_capsule_set_reuses_each_exact_action_and_join_without_the_donor() {
    use ravel::signing;
    let t = tempfile::tempdir().unwrap();
    let donor = Product::new(t.path(), "set-donor", "A");
    let dest = Product::new(t.path(), "set-recipient", "A");
    let changed = Product::new(t.path(), "set-edited-lane", "new alpha");
    let run = donor.run(None, "capsule-set");
    let original = run_id(&run);
    let project = donor.project.info().id;
    let expected = donor.store().run_artifacts(original).unwrap();
    let key = t.path().join("key");
    let seed = t.path().join("seed");
    signing::generate(&seed, &key).unwrap();
    let signing = signing::read_private(&seed).unwrap();
    let paths: Vec<_> = ["alpha", "beta", "joined"]
        .into_iter()
        .map(|task| {
            let file = t.path().join(task);
            donor
                .store()
                .pack_signed_cache_action(
                    signing::OutputSelection {
                        scope: project,
                        run: original,
                        task,
                    },
                    &signing,
                    &file,
                )
                .unwrap();
            file
        })
        .collect();
    let removed = donor.project.info().root.clone();
    drop(donor);
    fs::remove_dir_all(removed).unwrap();
    let mut list: Vec<_> = paths.iter().map(PathBuf::as_path).rev().collect();
    list.resize(17, paths[0].as_path());
    let excess = capsule_command(&dest, &list, &key, project, "capsule-set")
        .output()
        .unwrap();
    assert!(!excess.status.success(), "{excess:?}");
    assert!(
        String::from_utf8_lossy(&excess.stderr).contains("between 1 and 16 capsules"),
        "{excess:?}"
    );
    list.pop(); // The exact limit, with identical evidence for alpha, is accepted.
    let result = capsule_run(&dest, &list, &key, project, "capsule-set");
    let receipt = dest.store().receipt(run_id(&result)).unwrap();
    assert_eq!(receipt.task_replays.len(), 3);
    assert!(
        receipt
            .task_replays
            .iter()
            .all(|row| row.capsule.is_some() && row.producer == original)
    );
    assert_eq!(dest.store().run_artifacts(receipt.id).unwrap(), expected);
    let edit = capsule_run(&changed, &list, &key, project, "capsule-set");
    let edit = changed.store().receipt(run_id(&edit)).unwrap();
    assert_eq!(edit.task_replays.len(), 1);
    assert_eq!(edit.task_replays[0].task, "beta");
    let archive = changed
        .store()
        .run_artifacts(edit.id)
        .unwrap()
        .into_iter()
        .find(|(name, _)| name == "joined")
        .unwrap()
        .1;
    let output = t.path().join("updated-join");
    changed
        .store()
        .materialize_artifact(archive.id.parse().unwrap(), &output)
        .unwrap();
    assert_eq!(fs::read(output.join("output")).unwrap(), b"p:new alphaB");
}

#[cfg(feature = "signing")]
#[test]
fn disagreeing_valid_capsules_from_one_logical_project_cannot_select_an_artifact() {
    use ravel::{project_exchange, signing};
    let temp = tempfile::tempdir().unwrap();
    let external = temp.path().join("outside-controlled-fixture");
    let definition = DEFINITION.replace(
        "'cat app/input > first'",
        &format!(
            r#"'cat "$1" > first','fixture',{}"#,
            serde_json::to_string(&external).unwrap()
        ),
    );
    let original =
        Product::with_definition(temp.path(), "same-logical-producer", "same", &definition);
    let receipt_archive = temp.path().join("independent-source");
    original
        .project
        .write_ref_bundle(&"main".parse().unwrap(), &receipt_archive)
        .unwrap();
    let other_root = temp.path().join("same-producer-second-runtime");
    project_exchange::restore_ref_bundle(&receipt_archive, &other_root).unwrap();
    let other = Product {
        project: Project::open(&other_root).unwrap(),
        snapshot: original.snapshot,
    };
    assert_eq!(other.project.info().id, original.project.info().id);
    let recipient =
        Product::with_definition(temp.path(), "capsule-conflict-reader", "same", &definition);
    let secret = temp.path().join("secret");
    let key = temp.path().join("public");
    signing::generate(&secret, &key).unwrap();
    let signer = signing::read_private(&secret).unwrap();
    let origin = original.project.info().id;
    let mut paths = Vec::new();
    let mut actions = Vec::new();
    let mut artifacts = Vec::new();
    for (producer, value, name) in [(&original, b'A', "first"), (&other, b'B', "second")] {
        fs::write(&external, [value]).unwrap();
        let fresh = producer.run(None, "explicit-misdeclared-fixture");
        let file = temp.path().join(name);
        let checked = producer
            .store()
            .pack_signed_cache_action(
                signing::OutputSelection {
                    scope: origin,
                    run: run_id(&fresh),
                    task: "alpha",
                },
                &signer,
                &file,
            )
            .unwrap();
        actions.push(checked.cache_action.unwrap());
        artifacts.push(checked.evidence.artifact);
        paths.push(file);
    }
    assert_eq!(actions[0], actions[1]);
    assert_ne!(artifacts[0], artifacts[1]);
    fs::write(&external, b"C").unwrap();
    let result = capsule_run(
        &recipient,
        &paths.iter().map(PathBuf::as_path).collect::<Vec<_>>(),
        &key,
        origin,
        "explicit-misdeclared-fixture",
    );
    assert_eq!(result["full_coverage"], true);
    assert!(result["task_replays"].is_null());
    let store = recipient.store();
    let chosen = store
        .run_artifacts(run_id(&result))
        .unwrap()
        .into_iter()
        .find(|(task, _)| task == "alpha")
        .unwrap()
        .1;
    let work = temp.path().join("capsule-conflict-bytes");
    store
        .materialize_artifact(chosen.id.parse().unwrap(), &work)
        .unwrap();
    assert_eq!(fs::read(work.join("first")).unwrap(), b"C");
}
