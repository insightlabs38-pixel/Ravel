#![cfg(feature = "signing")]
use ed25519_dalek::SigningKey;
use ravel::{
    object::blob_id,
    signing::{self, Statement, SubjectKind},
};
use uuid::Uuid;

#[test]
fn detached_signature_verifies_only_with_the_expected_type_scope_object_and_trusted_key() {
    let key = SigningKey::from_bytes(&[17; 32]);
    let other = SigningKey::from_bytes(&[18; 32]);
    let scope = Uuid::new_v4();
    let object = blob_id(b"functional test identity");
    let expected = Statement::new(SubjectKind::Commit, scope, object);
    let signed = signing::sign(&key, expected.clone()).unwrap();
    signed.verify(&expected, &key.verifying_key()).unwrap();
    assert!(signed.verify(&expected, &other.verifying_key()).is_err());
    for changed in [
        Statement::new(SubjectKind::Commit, Uuid::new_v4(), object),
        Statement::new(SubjectKind::ProjectSnapshot, scope, object),
        Statement::new(SubjectKind::Commit, scope, blob_id(b"wrong object")),
    ] {
        assert!(signed.verify(&changed, &key.verifying_key()).is_err());
    }
    let mut corrupted = signed;
    let first = if corrupted.signature.starts_with('0') {
        "1"
    } else {
        "0"
    };
    corrupted.signature.replace_range(..1, first);
    assert!(corrupted.verify(&expected, &key.verifying_key()).is_err());
}

#[cfg(unix)]
#[test]
fn key_files_and_signatures_round_trip_through_explicit_cli_without_exposing_private_material() {
    use ravel::{format::Identity, repository::Repository, selector::Revision};
    use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let repo = Repository::initialize(root).unwrap();
    fs::write(root.join("file"), b"committed").unwrap();
    repo.stage_files(vec!["file".parse().unwrap()]).unwrap();
    let branch = "main".parse().unwrap();
    let commit = repo
        .commit_staged(
            &branch,
            Identity {
                name: b"A".to_vec(),
                email: b"a@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            b"fixture".to_vec(),
        )
        .unwrap();
    let private = root.join("local.seed");
    let public = root.join("local.pub");
    let envelope = root.join("commit.signature.json");
    let path = |p: &Path| p.to_str().unwrap().to_owned();
    let cli = |args: &[&str], expect: bool| {
        let o = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(root)
            .args(["--json", "signature"])
            .args(args)
            .output()
            .unwrap();
        assert_eq!(
            o.status.success(),
            expect,
            "{}",
            String::from_utf8_lossy(&o.stderr)
        );
        if expect {
            serde_json::from_slice::<serde_json::Value>(&o.stdout).unwrap()
        } else {
            serde_json::Value::Null
        }
    };
    let private_path = path(&private);
    let public_path = path(&public);
    let record = path(&envelope);
    let key = cli(
        &[
            "keygen",
            "--private",
            &private_path,
            "--public",
            &public_path,
        ],
        true,
    );
    assert_eq!(
        fs::metadata(&private).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(fs::metadata(&private).unwrap().len(), 32);
    assert_eq!(key.as_object().unwrap().len(), 2);
    assert!(signing::read_public(&public).is_ok());
    cli(
        &[
            "keygen",
            "--private",
            &private_path,
            "--public",
            &public_path,
        ],
        false,
    );
    let result = cli(
        &[
            "sign-commit",
            "@",
            "--private",
            &private_path,
            "--into",
            &record,
        ],
        true,
    );
    assert_eq!(result["statement"]["object"], commit.to_string());
    assert_eq!(result["public_key_id"], key["public_key_id"]);
    assert!(
        cli(
            &[
                "verify-commit",
                &commit.to_string(),
                "--public",
                &public_path,
                "--signature",
                &record
            ],
            true
        )["verified"]
            .as_bool()
            .unwrap()
    );
    fs::set_permissions(&private, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(signing::read_private(&private).is_err());
    let borrowed = repo.inspect_revision(&Revision::Commit(commit)).unwrap();
    assert_eq!(borrowed.id, commit);
}

#[cfg(unix)]
#[test]
fn restored_project_keeps_detached_attestation_scope_but_new_history_needs_a_new_signature() {
    use ravel::{
        project::Project, project_exchange::restore_snapshot_bundle, snapshots::SnapshotSelector,
    };
    use std::{collections::BTreeMap, fs, process::Command};
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("source");
    fs::create_dir(&root).unwrap();
    let project = Project::initialize(&root, "signed").unwrap();
    let branch = "main".parse().unwrap();
    let request = project
        .prepare_snapshot(&branch, None, &BTreeMap::new())
        .unwrap();
    let first = project.resume_snapshot(request.operation).unwrap();
    let private = t.path().join("signing.seed");
    let public = t.path().join("signing.pub");
    let output = t.path().join("first.signature");
    signing::generate(&private, &public).unwrap();
    let signed = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .args(["--json", "--at"])
        .arg(&root)
        .args(["signature", "sign-snapshot", "main", "--private"])
        .arg(&private)
        .arg("--into")
        .arg(&output)
        .output()
        .unwrap();
    assert!(
        signed.status.success(),
        "{}",
        String::from_utf8_lossy(&signed.stderr)
    );
    let second = project
        .prepare_snapshot(&branch, Some(first.id), &BTreeMap::new())
        .unwrap();
    let second = project.resume_snapshot(second.operation).unwrap();
    assert_eq!(second.content, first.content);
    assert_ne!(second.id, first.id);
    let envelope = signing::DetachedSignature::read(&output).unwrap();
    let verifier = signing::read_public(&public).unwrap();
    assert!(
        envelope
            .verify(
                &Statement::new(SubjectKind::ProjectSnapshot, project.info().id, second.id),
                &verifier
            )
            .is_err()
    );
    let bundle = t.path().join("portable.ravel");
    project
        .write_snapshot_bundle(&SnapshotSelector::Id(first.id), &bundle)
        .unwrap();
    let recovered = t.path().join("recovered");
    restore_snapshot_bundle(&bundle, &recovered, &branch).unwrap();
    fs::rename(root, t.path().join("source-away")).unwrap();
    let verified = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .args(["--json", "--at"])
        .arg(&recovered)
        .args(["signature", "verify-snapshot", "main", "--public"])
        .arg(&public)
        .arg("--signature")
        .arg(&output)
        .output()
        .unwrap();
    assert!(
        verified.status.success(),
        "{}",
        String::from_utf8_lossy(&verified.stderr)
    );
    let receipt: serde_json::Value = serde_json::from_slice(&verified.stdout).unwrap();
    assert_eq!(receipt["verified"], true);
    assert_eq!(receipt["statement"]["object"], first.id.to_string());
}

#[cfg(unix)]
#[test]
fn equal_artifact_bytes_do_not_make_distinct_run_provenance_interchangeable() {
    use ravel::{
        format::Identity, repository::Repository, run_store::RunStore, selector::Revision,
    };
    use std::fs;
    let t = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(t.path()).unwrap();
    fs::write(t.path().join("pipeline.toml"),
        "schema=1\nname='fixture'\n[[tasks]]\nname='build'\nargv=['/bin/sh','-c','mkdir nested; cp source index.html; cp source nested/data; : > nested/empty']\noutputs=['index.html','nested/data','nested/empty']\n").unwrap();
    fs::write(t.path().join("source"), "same artifact").unwrap();
    repo.stage_files(vec![
        "pipeline.toml".parse().unwrap(),
        "source".parse().unwrap(),
    ])
    .unwrap();
    let root = repo
        .commit_staged(
            &"main".parse().unwrap(),
            Identity {
                name: b"A".to_vec(),
                email: b"a@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            b"fixture".to_vec(),
        )
        .unwrap();
    let store = RunStore::open(&t.path().join(".ravel"), true).unwrap();
    let plan = repo
        .pipeline_plan(&Revision::Commit(root), &"pipeline.toml".parse().unwrap())
        .unwrap();
    let run = || {
        store
            .run_trusted_host(&plan, |into| {
                repo.materialize(&Revision::Commit(root), into).map(|_| ())
            })
            .unwrap()
    };
    let one = run();
    let two = run();
    let (statement, first) = store
        .output_statement(repo.info().id, one.id, "build")
        .unwrap();
    let (unrelated, second) = store
        .output_statement(repo.info().id, two.id, "build")
        .unwrap();
    assert_eq!(first.artifact, second.artifact);
    assert_eq!(first.history, second.history);
    assert_ne!(statement, unrelated);
    let key = SigningKey::from_bytes(&[11; 32]);
    let envelope = signing::sign(&key, statement.clone()).unwrap();
    assert!(envelope.verify(&statement, &key.verifying_key()).is_ok());
    assert!(envelope.verify(&unrelated, &key.verifying_key()).is_err());
    store.create_deployment("web", 48973).unwrap();
    let first_generation = store.promote("web", None, one.id, "build").unwrap();
    let second_generation = store
        .promote("web", Some(first_generation.id), two.id, "build")
        .unwrap();
    let rolled = store
        .rollback("web", second_generation.id, first_generation.id)
        .unwrap();
    let (original, _) = store
        .deployment_statement(repo.info().id, "WEB", first_generation.id)
        .unwrap();
    let (restored, evidence) = store
        .deployment_statement(repo.info().id, "web", rolled.id)
        .unwrap();
    let signing::DeploymentEvidence::Static {
        output, previous, ..
    } = evidence
    else {
        panic!("unexpected evidence")
    };
    assert_eq!(output.run, one.id);
    assert_eq!(previous, Some(second_generation.id));
    assert_ne!(
        original, restored,
        "rollback writes a separate immutable generation"
    );
    let proof = signing::sign(&key, original.clone()).unwrap();
    assert!(proof.verify(&original, &key.verifying_key()).is_ok());
    assert!(proof.verify(&restored, &key.verifying_key()).is_err());
    assert!(
        store
            .deployment_statement(repo.info().id, "unrelated", first_generation.id)
            .is_err()
    );

    #[cfg(feature = "backend")]
    {
        use ravel::backend_config::BackendSpec;
        let definition = BackendSpec::parse(
            r#"
            schema=1
            image='busybox@sha256:aa0fa572d0630601cc88d8f42cd617c4703cef2448bef4a1dbfdcd7c64c39e8a'
            argv=['/bin/httpd']
            container_port=8080
            health='/'
        "#,
        )
        .unwrap();
        store.create_backend("compiled", 48975).unwrap();
        let a = store
            .publish_backend("compiled", None, one.id, "build", &definition)
            .unwrap();
        let b = store
            .publish_backend("compiled", Some(a.id), two.id, "build", &definition)
            .unwrap();
        let (original, evidence) = store
            .backend_statement(repo.info().id, "compiled", a.id)
            .unwrap();
        let (other, _) = store
            .backend_statement(repo.info().id, "compiled", b.id)
            .unwrap();
        assert_eq!(a.runtime, b.runtime);
        assert_ne!(original, other);
        let proof = signing::sign(&key, original.clone()).unwrap();
        assert!(proof.verify(&original, &key.verifying_key()).is_ok());
        assert!(proof.verify(&other, &key.verifying_key()).is_err());
        let output = serde_json::to_value(evidence).unwrap();
        assert_eq!(output["profile"], "backend");
        assert_eq!(output["runtime"], a.runtime);
        assert!(output.get("spec").is_none());
        assert!(store.backend("compiled").unwrap().serving.is_none());
    }
    use std::process::Command;
    let inspector = t.path().join("independent");
    fs::create_dir(&inspector).unwrap();
    let seed = t.path().join("capsule.seed");
    let public = t.path().join("capsule.pub");
    let file = t.path().join("verified.output");
    signing::generate(&seed, &public).unwrap();
    let package = |into: &std::path::Path| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(t.path())
            .args([
                "--json",
                "signature",
                "pack-output",
                "--task",
                "build",
                "--run",
            ])
            .arg(one.id.to_string())
            .arg("--private")
            .arg(&seed)
            .arg("--into")
            .arg(into)
            .output()
            .unwrap()
    };
    let capsule = package(&file);
    assert!(capsule.status.success(), "{capsule:?}");
    let check_command = |input: &std::path::Path, run: Uuid, scope: Uuid| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ravel"));
        command
            .current_dir(&inspector)
            .args(["--json", "signature", "check-output-capsule"])
            .arg(input)
            .arg("--scope")
            .arg(scope.to_string())
            .arg("--run")
            .arg(run.to_string())
            .args(["--task", "build", "--public"])
            .arg(&public);
        command
    };
    let check = |input: &std::path::Path, run: Uuid, scope: Uuid| {
        check_command(input, run, scope).output().unwrap()
    };
    let expected_scope = repo.info().id;
    let verified = check(&file, one.id, expected_scope);
    assert!(verified.status.success(), "{verified:?}");
    let verified: serde_json::Value = serde_json::from_slice(&verified.stdout).unwrap();
    assert_eq!(verified["capsule"]["evidence"]["artifact"], first.artifact);
    assert_eq!(verified["extracted"], false);
    assert!(!check(&file, two.id, expected_scope).status.success());
    assert!(!check(&file, one.id, Uuid::new_v4()).status.success());
    assert!(fs::read_dir(&inspector).unwrap().next().is_none());
    let policy = t.path().join("output-policy.toml");
    fs::write(
        &policy,
        format!(
            "schema=1\n[[keys]]\npublic='{}'\nscopes=['{expected_scope}']\nkinds=['run_output']\n",
            fs::read_to_string(&public).unwrap().trim(),
        ),
    )
    .unwrap();
    let trusted = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .current_dir(&inspector)
        .args(["--json", "signature", "check-output-capsule"])
        .arg(&file)
        .arg("--scope")
        .arg(expected_scope.to_string())
        .arg("--run")
        .arg(one.id.to_string())
        .args(["--task", "build", "--trust"])
        .arg(&policy)
        .output()
        .unwrap();
    assert!(trusted.status.success(), "{trusted:?}");
    let original = fs::read(&file).unwrap();
    assert!(
        !package(&file).status.success(),
        "capsule must not replace an existing output"
    );
    assert_eq!(fs::read(&file).unwrap(), original);
    let repeated = t.path().join("identical.output");
    assert!(package(&repeated).status.success());
    assert_eq!(fs::read(&repeated).unwrap(), original);
    let corrupt = t.path().join("different.output");
    let mut damaged = original.clone();
    *damaged.last_mut().unwrap() ^= 1;
    fs::write(&corrupt, &damaged).unwrap();
    assert!(!check(&corrupt, one.id, expected_scope).status.success());
    let trailing = t.path().join("trailing.output");
    let mut extra = original;
    extra.push(0);
    fs::write(&trailing, extra).unwrap();
    assert!(!check(&trailing, one.id, expected_scope).status.success());
    let id = store
        .artifact(first.artifact.parse().unwrap())
        .unwrap()
        .entries[0]
        .blob
        .clone();
    let payload = store
        .root()
        .join("artifact-pool/objects")
        .join(&id[..2])
        .join(&id[2..]);
    let mut raw = fs::read(&payload).unwrap();
    *raw.last_mut().unwrap() ^= 1;
    fs::write(&payload, raw).unwrap();
    assert!(
        store
            .output_statement(repo.info().id, one.id, "build")
            .is_err()
    );
    assert!(
        store
            .deployment_statement(repo.info().id, "web", first_generation.id)
            .is_err()
    );
    let invalid = t.path().join("damaged-original.output");
    assert!(!package(&invalid).status.success());
    assert!(!invalid.exists());
    drop(store);
    drop(repo);
    fs::rename(
        t.path().join(".ravel"),
        t.path().join("offline-source-metadata"),
    )
    .unwrap();
    assert!(check(&file, one.id, expected_scope).status.success());

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let into = inspector.join("restored");
        let restored = check_command(&file, one.id, expected_scope)
            .arg("--into")
            .arg(&into)
            .output()
            .unwrap();
        assert!(restored.status.success(), "{restored:?}");
        let receipt: serde_json::Value = serde_json::from_slice(&restored.stdout).unwrap();
        assert_eq!(receipt["extracted"], true);
        assert_eq!(receipt["capsule"]["files"], 3);
        assert_eq!(fs::read(into.join("index.html")).unwrap(), b"same artifact");
        assert_eq!(
            fs::read(into.join("nested/data")).unwrap(),
            b"same artifact"
        );
        assert_eq!(fs::read(into.join("nested/empty")).unwrap().len(), 0);
        assert!(
            !check_command(&file, one.id, expected_scope)
                .arg("--into")
                .arg(&into)
                .output()
                .unwrap()
                .status
                .success()
        );
        assert_eq!(fs::read(into.join("index.html")).unwrap(), b"same artifact");
        for (damaged, run, scope) in [
            (&corrupt, one.id, expected_scope),
            (&trailing, one.id, expected_scope),
            (&file, two.id, expected_scope),
            (&file, one.id, Uuid::new_v4()),
        ] {
            let denied = inspector.join("must-not-appear");
            assert!(
                !check_command(damaged, run, scope)
                    .arg("--into")
                    .arg(&denied)
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
            assert!(!denied.exists());
        }
        assert_eq!(fs::read_dir(&inspector).unwrap().count(), 1);
    }
}

#[cfg(unix)]
#[test]
fn release_signature_binds_service_policy_and_exact_run_even_for_equal_artifacts() {
    use ravel::{
        format::Identity,
        project::{ComponentSpec, Project},
        repository::Repository,
        run_store::RunStore,
        snapshots::SnapshotSelector,
    };
    use std::{collections::BTreeMap, fs, process::Command};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let source = root.join("source");
    let workspace = root.join("project");
    fs::create_dir(&source).unwrap();
    fs::create_dir(&workspace).unwrap();
    let repo = Repository::initialize(&source).unwrap();
    fs::write(source.join("pipeline.toml"), "schema=1\nname='release'\n[[tasks]]\nname='build'\nargv=['/bin/sh','-c','printf content > index.html']\noutputs=['index.html']\n").unwrap();
    let pipeline = "pipeline.toml".parse().unwrap();
    repo.stage_files(vec![pipeline]).unwrap();
    let main = "main".parse().unwrap();
    repo.commit_staged(
        &main,
        Identity {
            name: b"A".to_vec(),
            email: b"a@example.test".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        },
        b"source".to_vec(),
    )
    .unwrap();
    let project = Project::initialize(&workspace, "signed-release").unwrap();
    project
        .add_component(
            &repo,
            ComponentSpec {
                name: "app".into(),
                mount: "app".into(),
                role: "source".into(),
                requires: Vec::new(),
            },
        )
        .unwrap();
    let intent = project
        .prepare_snapshot(&main, None, &BTreeMap::new())
        .unwrap();
    let snapshot = project.resume_snapshot(intent.operation).unwrap();
    let selector = SnapshotSelector::Id(snapshot.id);
    let plan = project
        .pipeline_plan(&selector, "app", &"pipeline.toml".parse().unwrap())
        .unwrap();
    let store = RunStore::open(&workspace.join(".ravel-project"), true).unwrap();
    let run = || {
        store
            .run_trusted_host(&plan, |into| {
                project.materialize_snapshot(&selector, into).map(|_| ())
            })
            .unwrap()
            .id
    };
    let one = run();
    let two = run();
    assert_eq!(
        store.run_artifacts(one).unwrap()[0].1.id,
        store.run_artifacts(two).unwrap()[0].1.id
    );
    let private = root.join("seed");
    let public = root.join("pub");
    let envelope = root.join("envelope");
    let policy = root.join("release.toml");
    let content = "schema=1\nmigration='none'\n[[services]]\nname='site'\ntask='build'\n";
    fs::write(&policy, content).unwrap();
    let command = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--json")
            .arg("--at")
            .arg(&workspace)
            .arg("signature")
            .args(args)
            .output()
            .unwrap()
    };
    assert!(
        command(&[
            "keygen",
            "--private",
            private.to_str().unwrap(),
            "--public",
            public.to_str().unwrap()
        ])
        .status
        .success()
    );
    let signed = command(&[
        "sign-release",
        policy.to_str().unwrap(),
        "--snapshot",
        &snapshot.id.to_string(),
        "--run",
        &one.to_string(),
        "--private",
        private.to_str().unwrap(),
        "--into",
        envelope.to_str().unwrap(),
    ]);
    assert!(signed.status.success(), "{signed:?}");
    let signed: serde_json::Value = serde_json::from_slice(&signed.stdout).unwrap();
    assert_eq!(signed["statement"]["kind"], "project_release");
    assert_eq!(signed["statement"]["object"], signed["plan"]);
    let verify = |id: uuid::Uuid| {
        command(&[
            "verify-release",
            policy.to_str().unwrap(),
            "--snapshot",
            &snapshot.id.to_string(),
            "--run",
            &id.to_string(),
            "--public",
            public.to_str().unwrap(),
            "--signature",
            envelope.to_str().unwrap(),
        ])
    };
    assert!(verify(one).status.success());
    assert!(!verify(two).status.success());
    fs::write(
        &policy,
        content.replace("migration='none'", "migration='manual'"),
    )
    .unwrap();
    assert!(!verify(one).status.success());
    fs::write(&policy, content).unwrap();
    assert!(verify(one).status.success());
    let rollout = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--json")
            .arg("--at")
            .arg(&workspace)
            .args(["project", "rollout"])
            .args(args)
            .output()
            .unwrap()
    };
    assert!(
        rollout(&["init", "web", "--port", "48971"])
            .status
            .success()
    );
    let promote = |id: uuid::Uuid| {
        rollout(&[
            "promote-signed",
            "web",
            policy.to_str().unwrap(),
            "--snapshot",
            &snapshot.id.to_string(),
            "--run",
            &id.to_string(),
            "--public",
            public.to_str().unwrap(),
            "--signature",
            envelope.to_str().unwrap(),
        ])
    };
    let rejected = promote(two);
    assert!(!rejected.status.success(), "{rejected:?}");
    assert!(project.rollout_status("web").unwrap().desired.is_none());
    let applied = promote(one);
    assert!(applied.status.success(), "{applied:?}");
    let generation: serde_json::Value = serde_json::from_slice(&applied.stdout).unwrap();
    assert_eq!(generation["generation"]["release"], signed["plan"]);
    let status = project.rollout_status("web").unwrap();
    assert_eq!(
        status.desired.unwrap().to_string(),
        generation["generation"]["id"].as_str().unwrap()
    );
    assert!(
        status.serving.is_none(),
        "authorization is not server activation"
    );
    let policy_path = tmp.path().join("trusted.toml");
    let public_hex = fs::read_to_string(&public).unwrap();
    let write_policy =
        |scope| {
            fs::write(&policy_path, format!(
        "schema=1\n[[keys]]\npublic='{}'\nscopes=['{scope}']\nkinds=['project_release']\n",
        public_hex.trim(),
    )).unwrap()
        };
    assert!(
        rollout(&["init", "policy-web", "--port", "48980"])
            .status
            .success()
    );
    let promote_policy = || {
        rollout(&[
            "promote-signed",
            "policy-web",
            policy.to_str().unwrap(),
            "--snapshot",
            &snapshot.id.to_string(),
            "--run",
            &one.to_string(),
            "--trust",
            policy_path.to_str().unwrap(),
            "--signature",
            envelope.to_str().unwrap(),
        ])
    };
    write_policy(uuid::Uuid::new_v4());
    assert!(!promote_policy().status.success());
    assert!(
        project
            .rollout_status("policy-web")
            .unwrap()
            .desired
            .is_none()
    );
    write_policy(project.info().id);
    let permitted = promote_policy();
    assert!(permitted.status.success(), "{permitted:?}");
    assert!(
        project
            .rollout_status("policy-web")
            .unwrap()
            .desired
            .is_some()
    );
    let published = status.desired.unwrap();
    let proof = tmp.path().join("generation.signature.json");
    let result = command(&[
        "sign-deployment",
        "WEB",
        "--generation",
        &published.to_string(),
        "--project",
        "--private",
        private.to_str().unwrap(),
        "--into",
        proof.to_str().unwrap(),
    ]);
    assert!(result.status.success(), "{result:?}");
    let record: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(record["evidence"]["evidence"]["run"], one.to_string());
    assert_eq!(record["statement"]["kind"], "deployment_generation");
    let repeated = project
        .rollout_rollback("web", published, published)
        .unwrap();
    assert_eq!(repeated.release, generation["generation"]["release"]);
    assert_ne!(repeated.id, published);
    let check = |id: Uuid| {
        command(&[
            "verify-deployment",
            "web",
            "--generation",
            &id.to_string(),
            "--project",
            "--public",
            public.to_str().unwrap(),
            "--signature",
            proof.to_str().unwrap(),
        ])
    };
    assert!(check(published).status.success());
    assert!(!check(repeated.id).status.success());
    assert_eq!(
        project.rollout_status("web").unwrap().desired,
        Some(repeated.id)
    );
    #[cfg(feature = "backend")]
    {
        use ravel::project_release::ReleaseSpec;
        let exact_runtime = format!(
            "{content}[services.backend]\nschema=1\nimage='fixture/web@sha256:{}'\nargv=['serve']\ncontainer_port=8080\nhealth='/ready'\n",
            "a".repeat(64)
        );
        let original = ReleaseSpec::parse(&exact_runtime).unwrap();
        let modified = ReleaseSpec::parse(&exact_runtime.replace("8080", "8081")).unwrap();
        let (statement, plan) = project
            .release_statement(&selector, one, &original)
            .unwrap();
        let key = SigningKey::from_bytes(&[53; 32]);
        let signed = signing::sign(&key, statement).unwrap();
        assert!(
            project
                .verify_signed_release(&selector, one, &modified, &signed, &key.verifying_key())
                .is_err()
        );
        project
            .rollout_init_backend("exact-backend", 48972)
            .unwrap();
        assert!(
            project
                .rollout_status("exact-backend")
                .unwrap()
                .desired
                .is_none()
        );
        let verified = project
            .verify_signed_release(&selector, one, &original, &signed, &key.verifying_key())
            .unwrap();
        let generation = project
            .rollout_promote_verified("exact-backend", None, verified)
            .unwrap();
        assert_eq!(generation.release, plan.id);
        let observed = project.rollout_status("exact-backend").unwrap();
        assert_eq!(observed.desired, Some(generation.id));
        assert!(observed.serving.is_none());
    }
}

#[cfg(unix)]
#[test]
fn signed_tag_is_exact_for_its_name_and_survives_named_repository_recovery() {
    use ravel::{format::Identity, repository::Repository};
    use std::{fs, path::Path, process::Command};
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    fs::create_dir(&source).unwrap();
    let repo = Repository::initialize(&source).unwrap();
    let who = Identity {
        name: b"Fixture".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    fs::write(source.join("build"), b"release input").unwrap();
    repo.stage_files(vec!["build".parse().unwrap()]).unwrap();
    let tip = repo
        .commit_staged(&"main".parse().unwrap(), who.clone(), b"release".to_vec())
        .unwrap();
    let tag = repo
        .create_tag(
            &"release/v1".parse().unwrap(),
            tip,
            Some((who, b"release note".to_vec())),
        )
        .unwrap();
    repo.create_tag(&"other/v1".parse().unwrap(), tip, None)
        .unwrap();
    let seed = temp.path().join("seed");
    let public = temp.path().join("public");
    let proof = temp.path().join("tag.sig.json");
    signing::generate(&seed, &public).unwrap();
    let run = |root: &Path, args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .args(["--at"])
            .arg(root)
            .args(["--json", "signature"])
            .args(args)
            .output()
            .unwrap()
    };
    let result = run(
        &source,
        &[
            "sign-tag",
            "release/v1",
            "--private",
            seed.to_str().unwrap(),
            "--into",
            proof.to_str().unwrap(),
        ],
    );
    assert!(result.status.success(), "{result:?}");
    let result: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(result["statement"]["kind"], "repository_tag");
    assert_eq!(result["evidence"]["id"], tag.id.to_string());
    assert_eq!(result["evidence"]["target"], tip.to_string());
    let verify = |repo: &Path, name| {
        run(
            repo,
            &[
                "verify-tag",
                name,
                "--public",
                public.to_str().unwrap(),
                "--signature",
                proof.to_str().unwrap(),
            ],
        )
    };
    assert!(!verify(&source, "other/v1").status.success());
    let archive = temp.path().join("archive");
    repo.archive_refs(&archive).unwrap();
    drop(repo);
    fs::rename(source, temp.path().join("source-offline")).unwrap();
    let restored = temp.path().join("restored");
    ravel::repository_archive::restore_refs(&archive, &restored).unwrap();
    assert!(verify(&restored, "release/v1").status.success());
    assert!(!verify(&restored, "other/v1").status.success());
}

#[test]
fn trust_policy_distinguishes_unknown_revoked_wrong_scope_and_invalid_signature() {
    use std::fs;
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("trust.toml");
    let author = SigningKey::from_bytes(&[51; 32]);
    let unrelated = SigningKey::from_bytes(&[52; 32]);
    let scope = Uuid::new_v4();
    let expected = Statement::new(SubjectKind::Commit, scope, blob_id(b"exact"));
    let envelope = signing::sign(&author, expected.clone()).unwrap();
    let key_line = |key: &SigningKey| {
        use std::fmt::Write;
        let mut hex = String::with_capacity(64);
        for byte in key.verifying_key().as_bytes() {
            write!(&mut hex, "{byte:02x}").unwrap();
        }
        hex
    };
    let use_policy = |key: &SigningKey, scope: Uuid, kind: &str, revoked: bool| {
        fs::write(&path, format!(
            "schema=1\n[[keys]]\npublic='{}'\nscopes=['{scope}']\nkinds=['{kind}']\nrevoked={revoked}\n",
            key_line(key),
        )).unwrap();
        signing::TrustPolicy::read(&path).unwrap()
    };
    let wrong = use_policy(&unrelated, scope, "commit", false)
        .verify(&envelope, &expected)
        .unwrap_err();
    assert!(wrong.to_string().contains("unknown"));
    let revoked = use_policy(&author, scope, "commit", true)
        .verify(&envelope, &expected)
        .unwrap_err();
    assert!(revoked.to_string().contains("revoked"));
    let other_scope = use_policy(&author, Uuid::new_v4(), "commit", false)
        .verify(&envelope, &expected)
        .unwrap_err();
    assert!(other_scope.to_string().contains("not authorized"));
    let other_kind = use_policy(&author, scope, "project_snapshot", false)
        .verify(&envelope, &expected)
        .unwrap_err();
    assert!(other_kind.to_string().contains("not authorized"));
    let authorized = use_policy(&author, scope, "commit", false);
    assert!(authorized.verify(&envelope, &expected).is_ok());
    let mut damaged = envelope.clone();
    let replacement = if damaged.signature.starts_with('0') {
        "1"
    } else {
        "0"
    };
    damaged.signature.replace_range(..1, replacement);
    assert_eq!(
        authorized.verify(&damaged, &expected).unwrap_err().kind(),
        std::io::ErrorKind::InvalidData
    );
    let text = fs::read_to_string(&path).unwrap();
    let (_, rule) = text.split_once("[[keys]]").unwrap();
    fs::write(&path, format!("{text}[[keys]]{rule}")).unwrap();
    assert!(signing::TrustPolicy::read(&path).is_err());
}
