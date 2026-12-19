use serde_json::Value;
use std::{fs, path::Path, process::Command};

fn checked(repo: &Path, args: &[&str]) -> Value {
    let result = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .args(["--json", "--at"])
        .arg(repo)
        .args(args)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    serde_json::from_slice(&result.stdout).unwrap()
}

#[test]
fn doctor_storage_separates_loose_and_committed_blob_pack_observations() {
    let root = tempfile::tempdir().unwrap();
    let repo = root.path().join("repository");
    fs::create_dir(&repo).unwrap();
    checked(&repo, &["init"]);
    fs::write(repo.join("one"), b"ordinary exact storage fixture").unwrap();
    checked(&repo, &["add", "one"]);
    let head = checked(
        &repo,
        &[
            "commit",
            "-m",
            "fixture",
            "--author-name",
            "Fixture",
            "--author-email",
            "fixture@example.test",
        ],
    )["commit"]
        .clone();
    let pack = root.path().join("native.pack");
    checked(
        &repo,
        &[
            "pack",
            "from-revision",
            "@",
            "--into",
            pack.to_str().unwrap(),
        ],
    );
    checked(&repo, &["pack", "attach", pack.to_str().unwrap()]);
    let objects = repo.join(".ravel/pool/objects");
    fs::write(objects.join("fixture-note"), b"not a canonical object").unwrap();
    let expected_bytes: u64 = fs::read_dir(&objects)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|p| p.is_dir())
        .flat_map(|dir| fs::read_dir(dir).unwrap())
        .map(|entry| entry.unwrap().metadata().unwrap().len())
        .sum();
    let baseline = checked(&repo, &["verify", "--deep"]);
    let observation = checked(&repo, &["doctor", "--deep", "--storage"]);
    assert!(baseline.get("storage").is_none());
    assert_eq!(observation["verification"], baseline["verification"]);
    let storage = &observation["storage"];
    assert_eq!(storage["scope"], "bound_object_pool");
    assert_eq!(storage["advisory"], true);
    assert_eq!(storage["loose"]["ordinary_files"], 3);
    assert_eq!(storage["loose"]["file_bytes"], expected_bytes);
    assert_eq!(storage["loose"]["other_entries"], 1);
    assert_eq!(storage["blob_packs"]["committed_files"], 1);
    assert_eq!(storage["blob_packs"]["distinct_blobs"], 1);
    assert!(storage.get("grouped_metadata").is_none());
    assert_eq!(
        checked(&repo, &["doctor", "--deep", "--storage"]),
        observation
    );
    assert_eq!(checked(&repo, &["show", "@"])["id"], head);
}
