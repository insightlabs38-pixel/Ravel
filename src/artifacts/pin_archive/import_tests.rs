use super::*;
use std::{path::PathBuf, process::Command};

struct Fixture {
    tree: tempfile::TempDir,
    backup: PathBuf,
    metadata: PathBuf,
    witness: ObjectId,
    ids: [ObjectId; 2],
    blobs: [ObjectId; 2],
    bodies: [Vec<u8>; 2],
}

impl Fixture {
    fn new() -> Self {
        Self::new_with_alias(false)
    }

    fn new_with_alias(alias: bool) -> Self {
        let tree = tempfile::tempdir().unwrap();
        let sender = tree.path().join("sender");
        let metadata = tree.path().join("receiver");
        let backup = tree.path().join("backup");
        fs::create_dir(&sender).unwrap();
        fs::create_dir(&metadata).unwrap();
        let store = RunStore::open(&sender, true).unwrap();
        let pool = store.writable_artifact_pool().unwrap();
        let bodies = [vec![b'a'; 32_003], vec![b'b'; 15_033]];
        let blobs = bodies
            .each_ref()
            .map(|bytes| pool.put_blob(bytes.as_slice(), bytes.len() as u64).unwrap());
        let mut connection = store.connection().unwrap();
        let tx = connection.transaction().unwrap();
        let mut ids = Vec::new();
        for (blob, bytes) in blobs.iter().zip(&bodies) {
            let entries = ["assets/main", "assets/repeat"]
                .map(|path| ArtifactEntry {
                    path: path.into(),
                    bytes: bytes.len() as u64,
                    blob: blob.to_string(),
                    mode: 1,
                })
                .to_vec();
            let id = identity(&entries).unwrap();
            let artifact = Artifact {
                id: id.to_string(),
                entries,
            };
            store_manifest(&tx, id, &artifact).unwrap();
            ids.push(id);
        }
        let ids: [ObjectId; 2] = ids.try_into().unwrap();
        tx.commit().unwrap();
        let mut pins = vec!["first".parse().unwrap(), "other".parse().unwrap()];
        for (pin, id) in pins.iter().zip(ids) {
            store.pin_artifact(pin, id).unwrap();
        }
        if alias {
            let another: BranchName = "first-alias".parse().unwrap();
            store.pin_artifact(&another, ids[0]).unwrap();
            pins.push(another);
        }
        let witness = store
            .backup_artifact_pins(&pins, &backup, None)
            .unwrap()
            .backup
            .parse()
            .unwrap();
        drop(connection);
        drop(pool);
        drop(store);
        fs::rename(&sender, tree.path().join("offline")).unwrap();
        Self {
            tree,
            backup,
            metadata,
            witness,
            ids,
            blobs,
            bodies,
        }
    }

    fn select(&self, index: usize, budget: Option<u64>) -> io::Result<SelectedPinBackup> {
        SelectedPinBackup::open_exact(
            &self.backup,
            &["first", "other"][index].parse().unwrap(),
            self.ids[index],
            self.witness,
            budget,
        )
    }
}

#[test]
fn verified_content_import_adds_only_a_named_pin_and_reuses_exact_bytes() {
    let f = Fixture::new();
    let logical = 2 * f.bodies[0].len() as u64;
    assert!(f.select(0, Some(logical - 1)).is_err());
    assert!(!f.metadata.join("runtime").exists());
    let store = RunStore::open(&f.metadata, true).unwrap();
    let name = "chosen/again".parse().unwrap();
    let read_only = RunStore::open_read_only(&f.metadata).unwrap();
    assert!(
        read_only
            .import_pinned_artifact(f.select(0, None).unwrap(), &name)
            .is_err()
    );
    assert!(!store.root().join("artifact-pool").exists());
    let empty = f.select(0, None).unwrap().content;
    assert!(
        store
            .install_pin_content(empty, &name, |_, _, _| Ok(()))
            .is_err()
    );
    assert!(store.verify_artifact(f.ids[0]).is_err());
    let result = store
        .import_pinned_artifact(f.select(0, Some(logical)).unwrap(), &name)
        .unwrap();
    assert!(result.created);
    assert_eq!(result.artifact, f.ids[0].to_string());
    assert_eq!(result.distinct_payloads, 1);
    assert_eq!(result.distinct_payload_bytes, logical / 2);
    let pool = store.output_artifact_pool().unwrap();
    assert!(pool.blob_length(f.blobs[1]).is_err());
    let retry = store
        .import_pinned_artifact(f.select(0, None).unwrap(), &name)
        .unwrap();
    assert!(!retry.created);
    assert!(
        store
            .import_pinned_artifact(f.select(1, None).unwrap(), &name)
            .is_err()
    );
    assert!(pool.blob_length(f.blobs[1]).is_err());
    assert_eq!(
        store.artifact_retention_pins(None, 20).unwrap().pins[0].artifact,
        result.artifact
    );

    let read = store.connection().unwrap();
    for table in ["runs", "artifact_provenance"] {
        let count: u64 = read
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(count, 0, "{table}");
    }
    for table in [
        "isolated_actions",
        "host_action_cache",
        "deployments",
        "project_rollouts",
    ] {
        assert!(!census::exists(&read, table).unwrap(), "{table}");
    }
    let output = f.tree.path().join("export");
    store.materialize_artifact(f.ids[0], &output).unwrap();
    for path in ["assets/main", "assets/repeat"] {
        assert_eq!(fs::read(output.join(path)).unwrap(), f.bodies[0]);
    }
}

#[test]
fn import_cut_child() {
    let Some(root) = std::env::var_os("RAVEL_TEST_ARTIFACT_IMPORT_FIXTURE") else {
        return;
    };
    let root = PathBuf::from(root);
    let ids = fs::read_to_string(root.join("cut-ids")).unwrap();
    let (object, backup) = ids.split_once('\n').unwrap();
    let selected = SelectedPinBackup::open_exact(
        &root.join("backup"),
        &"first".parse().unwrap(),
        object.parse().unwrap(),
        backup.parse().unwrap(),
        None,
    )
    .unwrap();
    RunStore::open(&root.join("receiver"), true)
        .unwrap()
        .import_pinned_artifact(selected, &"after-cut".parse().unwrap())
        .unwrap();
    panic!("missing the expected process cut");
}

#[test]
fn cut_before_atomic_metadata_leaves_no_visible_artifact_or_pin_and_resumes() {
    for cut in ["before-artifact-pin-import", "during-artifact-pin-import"] {
        let f = Fixture::new();
        let root = f.tree.path();
        fs::write(root.join("cut-ids"), format!("{}\n{}", f.ids[0], f.witness)).unwrap();
        let out = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "artifacts::pin_archive::import_tests::import_cut_child",
            ])
            .env("RAVEL_TEST_ARTIFACT_IMPORT_FIXTURE", root)
            .env("RAVEL_TEST_BUNDLE_CUT", cut)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(81), "{out:?}");
        let store = RunStore::open(&f.metadata, false).unwrap();
        assert!(
            store
                .artifact_retention_pins(None, 20)
                .unwrap()
                .pins
                .is_empty()
        );
        assert!(store.verify_artifact(f.ids[0]).is_err());
        store
            .output_artifact_pool()
            .unwrap()
            .verify_blob(f.blobs[0])
            .unwrap();
        let name = "after-cut".parse().unwrap();
        assert!(
            store
                .import_pinned_artifact(f.select(0, None).unwrap(), &name)
                .unwrap()
                .created
        );
        assert_eq!(store.verify_artifact(f.ids[0]).unwrap().entries.len(), 2);
    }
}

#[test]
fn local_artifact_projection_admits_only_requested_exact_files() {
    let f = Fixture::new();
    let store = RunStore::open(&f.metadata, true).unwrap();
    let selected = "assets/repeat".parse().unwrap();
    let name = "projectable".parse().unwrap();
    store
        .import_pinned_artifact(f.select(0, None).unwrap(), &name)
        .unwrap();
    store
        .import_pinned_artifact(f.select(1, None).unwrap(), &"other".parse().unwrap())
        .unwrap();
    let mut entries = store.artifact(f.ids[0]).unwrap().entries;
    let mut sibling = store.artifact(f.ids[1]).unwrap().entries.remove(0);
    sibling.path = "omitted-sibling".into();
    entries.push(sibling);
    let original = identity(&entries).unwrap();
    let mut db = store.connection().unwrap();
    let tx = db.transaction().unwrap();
    store_manifest(
        &tx,
        original,
        &Artifact {
            id: original.to_string(),
            entries,
        },
    )
    .unwrap();
    tx.commit().unwrap();
    let pool = store.output_artifact_pool().unwrap();
    let parked = f.blobs[1].to_string();
    fs::rename(
        pool.root()
            .join("objects")
            .join(&parked[..2])
            .join(&parked[2..]),
        f.tree.path().join("not-present"),
    )
    .unwrap();
    let check_all = f.tree.path().join("whole-unavailable");
    assert!(store.materialize_artifact(original, &check_all).is_err());
    assert!(!check_all.exists());
    let root = f.tree.path();
    let bytes = f.bodies[0].len() as u64;
    let occupied = root.join("occupied");
    fs::create_dir(&occupied).unwrap();
    assert!(
        store
            .materialize_artifact_paths(original, &occupied, std::slice::from_ref(&selected))
            .is_err()
    );
    let refused = root.join("refused");
    for picks in [
        vec![selected.clone(), selected.clone()],
        vec!["assets".parse().unwrap()],
        vec!["unavailable.txt".parse().unwrap()],
    ] {
        assert!(
            store
                .materialize_artifact_paths(original, &refused, &picks)
                .is_err()
        );
    }
    let into = root.join("narrow");
    let store = store.with_artifact_byte_budget(Some(bytes));
    assert!(store.materialize_artifact(original, &refused).is_err());
    assert!(!refused.exists());
    let result = store
        .materialize_artifact_paths(original, &into, &[selected])
        .unwrap();
    assert_eq!(result.original_id, original.to_string());
    assert_ne!(result.artifact.id, result.original_id);
    assert_eq!(result.selected_logical_bytes, bytes);
    assert_eq!(result.selected_unique_blob_bytes, bytes);
    assert_eq!(result.artifact.entries.len(), 1);
    assert_eq!(fs::read(into.join("assets/repeat")).unwrap(), f.bodies[0]);
    assert!(!into.join("assets/main").exists());
    let offline = root.join("projected-from-backup");
    let projected = recover_pin_artifact_paths_expected(
        &f.backup,
        &"first".parse().unwrap(),
        f.ids[0],
        Some(f.witness),
        &offline,
        Some(bytes),
        &["assets/repeat".parse().unwrap()],
    )
    .unwrap();
    assert_eq!(projected.original_id, f.ids[0].to_string());
    assert_eq!(projected.artifact, result.artifact);
    assert_eq!(
        fs::read(offline.join("assets/repeat")).unwrap(),
        f.bodies[0]
    );
    assert!(!offline.join("assets/main").exists());
}

#[test]
fn bulk_import_cut_child() {
    let Some(root) = std::env::var_os("RAVEL_TEST_BULK_PIN_IMPORT") else {
        return;
    };
    let root = PathBuf::from(root);
    let expected = fs::read_to_string(root.join("bulk-id"))
        .unwrap()
        .parse()
        .unwrap();
    let source =
        AdmittedPinBackupBatch::open_exact(&root.join("backup"), expected, None, None).unwrap();
    RunStore::open(&root.join("receiver"), true)
        .unwrap()
        .import_all_artifact_pins(source)
        .unwrap();
    panic!("bulk pin transaction cut did not fire");
}

#[test]
fn bulk_import_is_exact_deduplicated_and_all_or_nothing() {
    let f = Fixture::new_with_alias(true);
    let budget: u64 = f.bodies.iter().map(|v| v.len() as u64).sum();
    let open = |limit, prefix: Option<&BranchName>| {
        AdmittedPinBackupBatch::open_exact(&f.backup, f.witness, prefix, limit)
    };
    assert!(open(Some(budget - 1), None).is_err());
    assert!(!f.metadata.join("runtime").exists());

    fs::write(f.tree.path().join("bulk-id"), f.witness.to_string()).unwrap();
    let store = RunStore::open(&f.metadata, true).unwrap();
    for cut in ["before-artifact-pins-import", "during-artifact-pins-import"] {
        let process = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "artifacts::pin_archive::import_tests::bulk_import_cut_child",
            ])
            .env("RAVEL_TEST_BULK_PIN_IMPORT", f.tree.path())
            .env("RAVEL_TEST_BUNDLE_CUT", cut)
            .output()
            .unwrap();
        assert_eq!(process.status.code(), Some(81), "{process:?}");
        assert!(
            store
                .artifact_retention_pins(None, 10)
                .unwrap()
                .pins
                .is_empty()
        );
        assert!(store.verify_artifact(f.ids[0]).is_err());
        assert!(store.verify_artifact(f.ids[1]).is_err());
    }
    let name = "recovered".parse().unwrap();
    let accepted = store
        .import_all_artifact_pins(open(Some(budget), Some(&name)).unwrap())
        .unwrap();
    assert_eq!(accepted.created, 3);
    assert_eq!(accepted.manifests, 2);
    assert_eq!(accepted.distinct_payloads, 2);
    assert_eq!(accepted.distinct_payload_bytes, budget);
    assert_eq!(accepted.pins[0].name, "recovered/first");
    assert_eq!(accepted.pins[1].artifact, accepted.pins[0].artifact);
    assert_eq!(accepted.pins[2].artifact, f.ids[1].to_string());
    let repeat = store
        .import_all_artifact_pins(open(None, Some(&name)).unwrap())
        .unwrap();
    assert_eq!(repeat.created, 0);
    assert_eq!(
        store.artifact_retention_pins(None, 10).unwrap().pins.len(),
        3
    );
    for id in f.ids {
        store.verify_artifact(id).unwrap();
    }
    let read = store.connection().unwrap();
    for table in ["runs", "artifact_provenance"] {
        let count: u64 = read
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0, "{table}");
    }

    let conflicting = f.tree.path().join("conflicting");
    fs::create_dir(&conflicting).unwrap();
    let conflict = RunStore::open(&conflicting, true).unwrap();
    conflict
        .import_pinned_artifact(f.select(0, None).unwrap(), &"other".parse().unwrap())
        .unwrap();
    assert!(
        conflict
            .import_all_artifact_pins(open(None, None).unwrap())
            .is_err()
    );
    assert_eq!(
        conflict
            .artifact_retention_pins(None, 10)
            .unwrap()
            .pins
            .len(),
        1
    );
    assert!(
        conflict
            .output_artifact_pool()
            .unwrap()
            .blob_length(f.blobs[1])
            .is_err()
    );

    let alternate = f.tree.path().join("alternate");
    fs::create_dir(&alternate).unwrap();
    fs::copy(f.backup.join(MANIFEST), alternate.join(MANIFEST)).unwrap();
    let pool = store.output_artifact_pool().unwrap();
    BlobPack::write(&pool, f.blobs.to_vec(), &alternate.join(PAYLOAD)).unwrap();
    let new = f.tree.path().join("reject-alternate-catalog");
    fs::create_dir(&new).unwrap();
    let refused = RunStore::open(&new, true).unwrap();
    let known = AdmittedPinBackupBatch::open_exact(&alternate, f.witness, None, None).unwrap();
    assert!(refused.import_all_artifact_pins(known).is_err());
    assert!(
        refused
            .artifact_retention_pins(None, 10)
            .unwrap()
            .pins
            .is_empty()
    );
    assert!(refused.verify_artifact(f.ids[0]).is_err());
}
