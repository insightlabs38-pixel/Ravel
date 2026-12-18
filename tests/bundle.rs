use ravel::{format::Identity, repository::Repository, selector::Revision};
use std::{fs, process::Command};
#[test]
fn native_bundle_is_exact_deterministic_and_fails_closed_on_bad_input() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let repo_dir = root.join("original");
    fs::create_dir(&repo_dir).unwrap();
    let repo = Repository::initialize(&repo_dir).unwrap();
    let main = "main".parse().unwrap();
    let who = Identity {
        name: b"A".to_vec(),
        email: b"a@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    fs::write(repo_dir.join("f"), vec![7; 256 * 1024]).unwrap();
    repo.stage_files(vec!["f".parse().unwrap()]).unwrap();
    let first = repo
        .commit_staged(&main, who.clone(), b"first".to_vec())
        .unwrap();
    fs::write(repo_dir.join("f"), vec![9; 256 * 1024]).unwrap();
    repo.stage_files(vec!["f".parse().unwrap()]).unwrap();
    let last = repo.commit_staged(&main, who, b"next".to_vec()).unwrap();
    let path = root.join("native.bundle");
    let duplicate = root.join("again.bundle");
    let receipt = repo.write_bundle(&Revision::Current, &path).unwrap();
    repo.write_bundle(&Revision::Commit(last), &duplicate)
        .unwrap();
    let bytes = fs::read(&path).unwrap();
    assert_eq!(fs::read(&duplicate).unwrap(), bytes);
    assert!(repo.write_bundle(&Revision::Current, &path).is_err());
    let dest = root.join("restored");
    let output = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .args(["--json", "bundle", "restore"])
        .arg(&path)
        .arg("--into")
        .arg(&dest)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let restored = Repository::open(&dest).unwrap();
    assert_eq!(restored.read_branch(&main).unwrap(), Some(last));
    assert_eq!(
        restored
            .inspect_revision(&Revision::Current)
            .unwrap()
            .commit
            .parents,
        vec![first]
    );
    assert_eq!(restored.verify(true).unwrap().objects.commits, 2);
    assert_eq!(receipt.source_repository, repo.info().id);
    for (name, bad) in [
        ("truncated", bytes[..bytes.len() - 1].to_vec()),
        ("modified", {
            let mut bad = bytes.clone();
            let last = bad.len() - 1;
            bad[last] ^= 1;
            bad
        }),
        ("trailing", {
            let mut bad = bytes;
            bad.push(0);
            bad
        }),
    ] {
        let bad_input = root.join(format!("{name}.bundle"));
        let output = root.join(name);
        fs::write(&bad_input, bad).unwrap();
        assert!(ravel::bundle::restore(&bad_input, &output).is_err());
        assert!(
            Repository::open(&output)
                .unwrap()
                .branches()
                .unwrap()
                .is_empty()
        );
    }
}
