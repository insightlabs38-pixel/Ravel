#![cfg(unix)]

use ravel::{
    format::Identity, pipeline::Pipeline, repository::Repository, run_store::RunStore,
    selector::Revision,
};
use std::fs;

fn definition(outputs: &str, program: &str) -> String {
    format!(
        "schema=1\nname='tree'\n[[tasks]]\nname='build'\nargv=['/bin/sh','-c',\"\"\"{program}\"\"\"]\noutputs=[{outputs}]\n"
    )
}

#[test]
fn an_explicit_tree_captures_hundreds_of_exact_build_files_and_one_literal() {
    let fixture = tempfile::tempdir().unwrap();
    let source = fixture.path().join("source");
    fs::create_dir(&source).unwrap();
    let repo = Repository::initialize(&source).unwrap();
    let text = definition(
        "'dist/','build-id'",
        "mkdir -p dist/assets; printf release > build-id; i=0; while [ \"$i\" -lt 768 ]; do printf \"asset-%s\" \"$i\" > \"dist/assets/page-$i.txt\"; i=$((i+1)); done; printf omit > unrelated",
    );
    let pipeline = Pipeline::parse(&text).unwrap();
    assert_eq!(
        Pipeline::parse(&pipeline.canonical().unwrap())
            .unwrap()
            .identity()
            .unwrap(),
        pipeline.identity().unwrap()
    );
    fs::write(source.join("pipeline.toml"), text).unwrap();
    repo.stage_files(vec!["pipeline.toml".parse().unwrap()])
        .unwrap();
    let commit = repo
        .commit_staged(
            &"main".parse().unwrap(),
            Identity {
                name: b"Fixture".to_vec(),
                email: b"fixture@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            b"large development output tree".to_vec(),
        )
        .unwrap();
    let plan = repo
        .pipeline_plan(&Revision::Commit(commit), &"pipeline.toml".parse().unwrap())
        .unwrap();
    let store = RunStore::open(&source.join(".ravel"), true).unwrap();
    let materialize = |into: &std::path::Path| {
        repo.materialize(&Revision::Commit(commit), into)
            .map(|_| ())
    };
    let first = store.run_trusted_host(&plan, materialize).unwrap();
    let second = store.run_trusted_host(&plan, materialize).unwrap();
    assert_eq!(first.state, "succeeded");
    assert_eq!(second.state, "succeeded");
    assert!(first.full_coverage && second.full_coverage);
    let first = store.run_artifacts(first.id).unwrap().remove(0).1;
    let second = store.run_artifacts(second.id).unwrap().remove(0).1;
    assert_eq!(first, second);
    assert_eq!(first.entries.len(), 769);
    let result = fixture.path().join("fresh-output");
    store
        .materialize_artifact(first.id.parse().unwrap(), &result)
        .unwrap();
    assert_eq!(fs::read(result.join("build-id")).unwrap(), b"release");
    assert!(!result.join("unrelated").exists());
    assert_eq!(
        fs::read_dir(result.join("dist/assets")).unwrap().count(),
        768
    );
    for i in 0..768 {
        assert_eq!(
            fs::read(result.join(format!("dist/assets/page-{i}.txt"))).unwrap(),
            format!("asset-{i}").as_bytes()
        );
    }
}

#[test]
fn unsafe_and_over_budget_tree_outputs_never_publish_a_successful_artifact() {
    for declarations in [
        "'dist/','dist/sub/a'",
        "'dist/','DIST/'",
        "'dist/left/','DIST/right/'",
        "'../'",
    ] {
        assert!(
            Pipeline::parse(&definition(declarations, "true")).is_err(),
            "{declarations}"
        );
    }
    let fixture = tempfile::tempdir().unwrap();
    for (case, program) in [
        ("empty", "mkdir dist"),
        ("budget", "mkdir dist; printf 123456789 >dist/large"),
        ("link", "mkdir dist; ln -s ../unrelated dist/link"),
    ] {
        let work = fixture.path().join(case);
        fs::create_dir(&work).unwrap();
        let repo = Repository::initialize(&work).unwrap();
        fs::write(work.join("pipeline.toml"), definition("'dist/'", program)).unwrap();
        repo.stage_files(vec!["pipeline.toml".parse().unwrap()])
            .unwrap();
        let commit = repo
            .commit_staged(
                &"main".parse().unwrap(),
                Identity {
                    name: b"Fixture".to_vec(),
                    email: b"fixture@example.test".to_vec(),
                    seconds: 1,
                    offset_minutes: 0,
                },
                b"guarded tree".to_vec(),
            )
            .unwrap();
        let rev = Revision::Commit(commit);
        let plan = repo
            .pipeline_plan(&rev, &"pipeline.toml".parse().unwrap())
            .unwrap();
        let store = RunStore::open(&work.join(".ravel"), true)
            .unwrap()
            .with_artifact_byte_budget(Some(8));
        let invalid = store.run_trusted_host(&plan, |at| repo.materialize(&rev, at).map(|_| ()));
        if let Ok(receipt) = invalid {
            assert_ne!(receipt.state, "succeeded", "{case}");
            assert!(store.run_artifacts(receipt.id).unwrap().is_empty());
        }
        assert!(!store.root().join("artifact-pool").exists(), "{case}");
    }
}
