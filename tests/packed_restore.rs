#![cfg(any(target_os = "linux", target_os = "macos", windows))]

use ravel::{
    format::Identity,
    object::{ObjectId, blob_id},
    repository::Repository,
    selector::Revision,
};
use std::{fs, path::Path, process::Command};

fn identity() -> Identity {
    Identity {
        name: b"Packed fixture".to_vec(),
        email: b"packed@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    }
}

fn cli(root: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--json")
        .arg("--at")
        .arg(root)
        .args(args)
        .output()
        .unwrap()
}

fn json(output: std::process::Output) -> serde_json::Value {
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

fn path(p: &Path) -> &str {
    p.to_str().unwrap()
}

fn loose(repo: &Path, id: ObjectId) -> bool {
    let hex = id.to_string();
    repo.join(".ravel/pool/objects")
        .join(&hex[..2])
        .join(&hex[2..])
        .exists()
}

#[test]
fn restore_publishes_a_packed_history_with_no_loose_copies_and_allows_new_commits() {
    let scope = tempfile::tempdir().unwrap();
    let root = scope.path();
    let donor = root.join("donor");
    fs::create_dir(&donor).unwrap();
    let repo = Repository::initialize(&donor).unwrap();
    let branch = "main".parse().unwrap();
    let old = vec![3; 2 << 20];
    let new = b"entirely different bytes";
    fs::write(donor.join("large"), &old).unwrap();
    fs::write(donor.join("stable"), b"preserved sibling").unwrap();
    repo.stage_files(vec!["large".parse().unwrap(), "stable".parse().unwrap()])
        .unwrap();
    let first = repo
        .commit_staged(&branch, identity(), b"first".to_vec())
        .unwrap();
    fs::write(donor.join("large"), new).unwrap();
    repo.stage_files(vec!["large".parse().unwrap()]).unwrap();
    let last = repo
        .commit_staged(&branch, identity(), b"tip".to_vec())
        .unwrap();
    let orig = repo.verify(true).unwrap();
    let bundle = root.join("complete.bundle");
    let expected = repo
        .write_compact_bundle_from(&Revision::Current, None, &bundle)
        .unwrap();
    let thin = root.join("increment.bundle");
    repo.write_bundle_from(&Revision::Current, Some(&Revision::Commit(first)), &thin)
        .unwrap();
    let bundle_bytes = fs::read(&bundle).unwrap();
    drop(repo);
    fs::remove_dir_all(donor).unwrap();

    for (name, bytes) in [
        ("cut-bundle", &bundle_bytes[..bundle_bytes.len() - 1]),
        ("tail-bundle", &bundle_bytes),
    ] {
        let bad_file = root.join(name);
        let mut contents = bytes.to_vec();
        if name == "tail-bundle" {
            contents.push(0);
        }
        fs::write(&bad_file, contents).unwrap();
        let refused = root.join(format!("{name}-destination"));
        assert!(ravel::bundle::restore_packed(&bad_file, &refused).is_err());
        assert!(!refused.exists());
    }
    let refused = root.join("not-complete");
    assert!(ravel::bundle::restore_packed(&thin, &refused).is_err());
    assert!(!refused.exists());

    let dest = root.join("fresh-packed");
    let receipt = json(cli(
        root,
        &[
            "bundle",
            "restore",
            path(&bundle),
            "--into",
            path(&dest),
            "--packed",
        ],
    ));
    assert_eq!(receipt["bundle"]["commit"], last.to_string());
    assert_eq!(receipt["bundle"]["objects"], expected.objects);
    assert_eq!(
        receipt["bundle"]["source_repository"],
        expected.source_repository.to_string()
    );
    assert_eq!(receipt["pack"]["entries"], 3);
    assert_eq!(receipt["minimum_repository_schema"], 17);
    assert!(ravel::bundle::restore_packed(&bundle, &dest).is_err());
    assert_eq!(fs::read(&bundle).unwrap(), bundle_bytes);

    let reopened = Repository::open(&dest).unwrap();
    assert_eq!(reopened.read_branch(&branch).unwrap(), Some(last));
    assert_eq!(
        reopened
            .inspect_revision(&Revision::Current)
            .unwrap()
            .commit
            .parents,
        [first]
    );
    let physical = reopened.verify(true).unwrap();
    assert_eq!(physical.objects.commits, orig.objects.commits);
    assert_eq!(physical.objects.blobs, orig.objects.blobs);
    for id in [blob_id(&old), blob_id(new), blob_id(b"preserved sibling")] {
        assert!(!loose(&dest, id));
        reopened.pool().verify_blob(id).unwrap();
    }
    let v1 = root.join("historical");
    reopened.materialize(&Revision::Commit(first), &v1).unwrap();
    assert_eq!(fs::read(v1.join("large")).unwrap(), old);
    let v2 = root.join("current");
    reopened.materialize(&Revision::Current, &v2).unwrap();
    assert_eq!(fs::read(v2.join("large")).unwrap(), new);

    let addition = b"normal post-restore user commit";
    fs::write(dest.join("new"), addition).unwrap();
    reopened.stage_files(vec!["new".parse().unwrap()]).unwrap();
    let later = reopened
        .commit_staged(&branch, identity(), b"advance".to_vec())
        .unwrap();
    assert!(loose(&dest, blob_id(addition)));
    assert!(!loose(&dest, blob_id(new)));
    let exported = root.join("packed-export.bundle");
    reopened
        .write_bundle(&Revision::Current, &exported)
        .unwrap();
    let standard = root.join("rehydrated");
    ravel::bundle::restore(&exported, &standard).unwrap();
    let rehydrated = Repository::open(&standard).unwrap();
    assert_eq!(rehydrated.read_branch(&branch).unwrap(), Some(later));
    assert_eq!(rehydrated.verify(true).unwrap().objects.blobs, 4);
    assert!(loose(&standard, blob_id(&old)));
    drop(reopened);

    let pack = dest.join(".ravel/pool/packs").join(format!(
        "{}.pack",
        receipt["pack"]["pack"].as_str().unwrap()
    ));
    let mut packed_bytes = fs::read(&pack).unwrap();
    packed_bytes.truncate(packed_bytes.len() - 1);
    fs::write(&pack, packed_bytes).unwrap();
    let damaged = Repository::open(&dest).unwrap();
    assert!(damaged.verify(true).is_err());
    assert_eq!(damaged.read_branch(&branch).unwrap(), Some(later));
}
