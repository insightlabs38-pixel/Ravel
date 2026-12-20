#![cfg(unix)]
use ravel::{
    change_sets::{ChangeSelection, QueueProbe, SetPhase},
    changes::RevisionCapture,
    format::Identity,
    project::{ComponentSpec, Project},
    repository::Repository,
    run_store::RunStore,
    selector::Revision,
    snapshots::SnapshotSelector,
};
use std::{collections::BTreeMap, fs};

#[test]
fn prepared_queue_demands_fresh_protected_validation_and_retains_exact_selections() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("project");
    fs::create_dir(&root).unwrap();
    let project = Project::initialize(&root, "protected-queue").unwrap();
    let main = "main".parse().unwrap();
    let path: ravel::path::RepoPath = "pipeline.toml".parse().unwrap();
    let mut sources = Vec::new();
    for name in ["app", "lib"] {
        let dir = d.path().join(name);
        fs::create_dir(&dir).unwrap();
        let repo = Repository::initialize(&dir).unwrap();
        fs::write(dir.join("value"), format!("old {name}")).unwrap();
        let mut files = vec!["value".parse().unwrap()];
        if name == "app" {
            fs::write(dir.join("pipeline.toml"),"schema=1\nname='protected-queue'\n[[tasks]]\nname='assemble'\nargv=['/bin/sh','-c','cat app/value lib/value > index.html']\noutputs=['index.html']\n").unwrap();
            files.push(path.clone());
        }
        repo.stage_files(files).unwrap();
        let commit = repo
            .commit_staged(&main, who(), b"initial".to_vec())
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
        sources.push((name, dir, repo, commit));
    }
    let pipeline = sources[0]
        .2
        .pipeline_plan(&Revision::Current, &path)
        .unwrap()
        .pipeline;
    let saved = project.manifest().unwrap();
    let mut model = saved.manifest;
    model.required_pipeline = Some(pipeline.to_string());
    project.apply_manifest(saved.id, model).unwrap();
    let store = RunStore::open(&root.join(".ravel-project"), true).unwrap();
    let validate = |operation| {
        let plan = project
            .proposal_pipeline_plan(operation, "app", &path)
            .unwrap();
        store
            .run_trusted_host(&plan, |into| {
                project.materialize_proposal(operation, into).map(|_| ())
            })
            .unwrap()
    };
    let seed = project
        .prepare_snapshot(&main, None, &BTreeMap::new())
        .unwrap();
    project
        .attest_snapshot(seed.operation, validate(seed.operation).id)
        .unwrap();
    let base = project.resume_snapshot(seed.operation).unwrap().id;
    for (name, dir, repo, head) in &sources {
        let edit = repo
            .create_change("edit", "frozen queue input", &Revision::Commit(*head))
            .unwrap();
        fs::write(dir.join("value"), format!("new {name}")).unwrap();
        let rev = repo
            .revise_change(
                "edit",
                RevisionCapture {
                    include: vec!["value".parse().unwrap()],
                    remove: vec![],
                    author: who(),
                    message: "make exact change".into(),
                    expected: edit.current.id,
                },
            )
            .unwrap();
        project
            .create_change_set(
                name,
                "select only this component",
                &SnapshotSelector::Id(base),
                &BTreeMap::from([(
                    (*name).into(),
                    ChangeSelection {
                        change: "edit".into(),
                        revision: Some(rev.id),
                    },
                )]),
            )
            .unwrap();
    }
    let selector = SnapshotSelector::Id(base);
    let sets = vec!["lib".into(), "app".into()];
    let plan = project.plan_change_queue(&selector, &sets).unwrap();
    let expected = plan.id.parse().unwrap();
    let back = project
        .plan_change_queue(&selector, &["app".into(), "lib".into()])
        .unwrap();
    assert!(
        project
            .prepare_change_queue(&selector, &sets, 2, back.id.parse().unwrap(), &main)
            .is_err()
    );
    assert!(project.snapshot_intents(10).unwrap().is_empty());
    let candidate = project
        .prepare_change_queue(&selector, &sets, 2, expected, &main)
        .unwrap();
    assert_eq!(project.snapshot_ref(&main).unwrap(), Some(base));
    let proof = project
        .change_queue_preparation(candidate.operation)
        .unwrap()
        .unwrap();
    assert_eq!(proof.plan, plan.id);
    assert_eq!(proof.snapshot, candidate.snapshot.id.to_string());
    assert_eq!(
        proof
            .selections
            .iter()
            .map(|row| row.change_set)
            .collect::<Vec<_>>(),
        vec![
            project.change_set("lib").unwrap().id,
            project.change_set("app").unwrap().id
        ]
    );
    let trial = project
        .test_change_queue(QueueProbe {
            base: &selector,
            sets: &sets,
            ordinal: 2,
            expected,
            pipeline: &path,
            component: "app",
            docker: false,
            evidence: &d.path().join("trial"),
        })
        .unwrap();
    assert_eq!(trial.run.state, "succeeded");
    assert!(!trial.run.full_coverage);
    assert!(
        project
            .attest_snapshot(candidate.operation, trial.run.id)
            .is_err()
    );
    assert!(project.resume_snapshot(candidate.operation).is_err());
    let fresh = validate(candidate.operation);
    assert!(fresh.full_coverage);
    let artifact = store
        .run_artifacts(fresh.id)
        .unwrap()
        .remove(0)
        .1
        .id
        .parse()
        .unwrap();
    let before = project.artifact_lineage(artifact, 20, false).unwrap();
    assert!(!before.sources[0].recorded_snapshot);
    assert_eq!(before.sources[0].queue_intents[0].phase, "prepared");
    assert_eq!(
        before.sources[0].queue_intents[0].operation,
        candidate.operation
    );
    project
        .attest_snapshot(candidate.operation, fresh.id)
        .unwrap();
    assert_eq!(
        project.resume_snapshot(candidate.operation).unwrap().id,
        candidate.snapshot.id
    );
    assert_eq!(
        project.snapshot_ref(&main).unwrap(),
        Some(candidate.snapshot.id)
    );
    assert_eq!(
        project
            .change_queue_preparation(candidate.operation)
            .unwrap()
            .unwrap()
            .plan,
        plan.id
    );
    assert_eq!(project.change_set("app").unwrap().phase, SetPhase::Draft);
    assert_eq!(project.change_set("lib").unwrap().phase, SetPhase::Draft);
    project.rollout_init("site", 29719).unwrap(); // record only
    let config = ravel::project_release::ReleaseSpec::parse(
        "schema=1\nmigration='none'\n[[services]]\nname='site'\ntask='assemble'\n",
    )
    .unwrap();
    let release = project
        .rollout_promote(
            "site",
            None,
            &SnapshotSelector::Id(candidate.snapshot.id),
            fresh.id,
            &config,
        )
        .unwrap();
    let after = project.artifact_lineage(artifact, 20, false).unwrap();
    assert!(after.sources[0].recorded_snapshot);
    assert_eq!(after.sources[0].queue_intents[0].phase, "published");
    assert_eq!(after.sources[0].queue_intents[0].proof.selections.len(), 2);
    assert_eq!(after.generations[0].generation, release.id);
    assert_eq!(after.generations[0].run, fresh.id);
    for (_, _, repo, head) in sources {
        assert_eq!(repo.inspect_revision(&Revision::Current).unwrap().id, head);
    }
}
fn who() -> Identity {
    Identity {
        name: b"Queue CI".to_vec(),
        email: b"queue@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    }
}
