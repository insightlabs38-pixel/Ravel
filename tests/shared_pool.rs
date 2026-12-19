use ravel::{format::Identity, object::blob_id, repository::Repository, shared_pool::SharedPool};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn folder(root: &Path, name: &str) -> PathBuf {
    let p = root.join(name);
    fs::create_dir(&p).unwrap();
    p
}

#[test]
fn independent_repository_histories_enroll_and_reuse_one_physical_blob() {
    let t = tempfile::tempdir().unwrap();
    let pool_root = t.path().join("independent-storage");
    let pool = SharedPool::initialize(&pool_root).unwrap();
    let a = folder(t.path(), "one");
    let b = folder(t.path(), "two");
    let a = Repository::initialize_shared(&a, &pool).unwrap();
    let init = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .args(["--json", "--at"])
        .arg(&b)
        .args(["init", "--pool"])
        .arg(&pool_root)
        .output()
        .unwrap();
    assert!(
        init.status.success(),
        "{}",
        String::from_utf8_lossy(&init.stderr)
    );
    let b = Repository::open(&b).unwrap();
    let main = "main".parse().unwrap();
    assert_ne!(a.info().id, b.info().id);
    assert_eq!(a.info().pool_id, b.info().pool_id);
    assert_eq!(a.info().pool_id, pool.id());
    assert!(!a.info().root.join(".ravel/pool").exists());

    let data = b"same immutable bytes";
    let commit = |repo: &Repository, comment: &[u8]| {
        fs::write(repo.info().root.join("f"), data).unwrap();
        repo.stage_files(vec!["f".parse().unwrap()]).unwrap();
        repo.commit_staged(
            &main,
            Identity {
                name: b"A".to_vec(),
                email: b"a@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            comment.to_vec(),
        )
        .unwrap()
    };
    let one = commit(&a, b"one");
    assert!(b.read_branch(&main).unwrap().is_none());
    let two = commit(&b, b"two");
    assert_ne!(one, two);
    assert_eq!(a.read_branch(&main).unwrap(), Some(one));
    assert_eq!(b.read_branch(&main).unwrap(), Some(two));
    let blob = blob_id(data).to_string();
    assert!(
        pool_root
            .join("objects")
            .join(&blob[..2])
            .join(&blob[2..])
            .is_file()
    );
    let unique = fs::read_dir(pool_root.join("objects"))
        .unwrap()
        .map(|dir| fs::read_dir(dir.unwrap().path()).unwrap().count())
        .sum::<usize>();
    assert_eq!(unique, 4); // two distinct commits, one tree, one Blob
    assert_eq!(pool.members().unwrap().len(), 2);
    assert!(a.verify(true).is_ok());
    assert!(b.verify(true).is_ok());
}

#[test]
fn unavailable_or_replaced_shared_pool_never_falls_back_to_private_storage() {
    let t = tempfile::tempdir().unwrap();
    let pool_root = t.path().join("pool");
    let pool = SharedPool::initialize(&pool_root).unwrap();
    let repo = folder(t.path(), "repo");
    assert!(Repository::initialize_shared(&pool_root.join("objects"), &pool).is_err());
    Repository::initialize_shared(&repo, &pool).unwrap();
    let away = t.path().join("away");
    fs::rename(&pool_root, &away).unwrap();
    assert!(Repository::open(&repo).is_err());
    assert!(!repo.join(".ravel/pool").exists());
    let alternate = SharedPool::initialize(&pool_root).unwrap();
    assert_ne!(alternate.id(), pool.id());
    assert!(Repository::open(&repo).is_err());
    assert!(
        pool.audit(false)
            .unwrap_err()
            .to_string()
            .contains("different pool")
    );
    fs::rename(&pool_root, t.path().join("other")).unwrap();
    fs::rename(away, pool_root).unwrap();
    assert_eq!(Repository::open(&repo).unwrap().info().pool_id, pool.id());
}

#[test]
fn shared_pool_audit_observes_staged_roots_and_never_suggests_deletion_when_members_are_missing() {
    let t = tempfile::tempdir().unwrap();
    let pool = SharedPool::initialize(&t.path().join("pool")).unwrap();
    let a = folder(t.path(), "one");
    let b = folder(t.path(), "two");
    let one = Repository::initialize_shared(&a, &pool).unwrap();
    Repository::initialize_shared(&b, &pool).unwrap();
    fs::write(a.join("stage"), b"retained").unwrap();
    one.stage_files(vec!["stage".parse().unwrap()]).unwrap();
    let orphan = one.pool().put_blob(&b"unobserved"[..], 10).unwrap();
    let before = pool.audit(true).unwrap();
    assert_eq!(before.registered, 2);
    assert_eq!(before.observed, 2);
    assert_eq!(before.retained_objects_observed, 1);
    assert_eq!(before.physical_objects, 2);
    assert_eq!(before.object_file_bytes, 24 + 8 + 24 + 10);
    assert_eq!(before.objects_unseen_in_observed_roots, Some(1));
    assert_eq!(before.retained_loose_file_bytes_observed, 24 + 8);
    assert_eq!(
        before.loose_file_bytes_unseen_in_observed_roots,
        Some(24 + 10)
    );
    #[cfg(unix)]
    assert_eq!(
        before.allocated_object_bytes.unwrap(),
        before.allocated_retained_loose_bytes_observed.unwrap()
            + before
                .allocated_loose_bytes_unseen_in_observed_roots
                .unwrap()
    );

    let output = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .args(["--json", "pool", "audit"])
        .arg(pool.root())
        .arg("--deep")
        .output()
        .unwrap();
    assert!(output.status.success());
    let status: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(status["advisory"], true);
    assert_eq!(status["audit"]["retained_objects_observed"], 1);
    assert_eq!(
        status["audit"]["loose_file_bytes_unseen_in_observed_roots"],
        34
    );

    fs::rename(&b, t.path().join("moved")).unwrap();
    let degraded = pool.audit(true).unwrap();
    assert_eq!(degraded.observed, 1);
    assert_eq!(degraded.unverified_repositories.len(), 1);
    assert!(degraded.objects_unseen_in_observed_roots.is_none());
    assert!(degraded.loose_file_bytes_unseen_in_observed_roots.is_none());
    assert!(
        degraded
            .allocated_loose_bytes_unseen_in_observed_roots
            .is_none()
    );
    assert_eq!(degraded.retained_loose_file_bytes_observed, 24 + 8);
    assert_eq!(degraded.physical_objects, 2);
    one.pool().verify_blob(orphan).unwrap();
}

#[cfg(unix)]
#[test]
fn shared_pool_inventory_never_counts_objects_through_filesystem_links() {
    use std::os::unix::fs::symlink;
    let t = tempfile::tempdir().unwrap();
    let pool = SharedPool::initialize(&t.path().join("pool")).unwrap();
    let other = folder(t.path(), "unrelated");
    let outside = other.join("0".repeat(62));
    fs::write(&outside, b"not in the shared pool").unwrap();
    let objects = pool.root().join("objects");
    symlink(other, objects.join("aa")).unwrap();
    fs::create_dir(objects.join("bb")).unwrap();
    symlink(outside, objects.join("bb").join("1".repeat(62))).unwrap();
    let report = pool.audit(false).unwrap();
    assert_eq!(report.unexpected_entries, 2);
    assert_eq!(report.physical_objects, 0);
    assert_eq!(report.object_file_bytes, 0);
    assert!(report.objects_unseen_in_observed_roots.is_none());
    fs::rename(&objects, t.path().join("prior-objects")).unwrap();
    symlink(t.path().join("unrelated"), objects).unwrap();
    assert!(pool.audit(false).is_err());
}

#[test]
fn relocated_shared_pool_verifies_each_member_and_preserves_project_pins() {
    use ravel::{
        project::{ComponentSpec, Project},
        snapshots::SnapshotSelector,
    };
    use std::collections::BTreeMap;

    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let pool = SharedPool::initialize(&root.join("old-pool")).unwrap();
    let unrelated = SharedPool::initialize(&root.join("wrong-pool")).unwrap();
    let one = root.join("first");
    let two = root.join("second");
    fs::create_dir(&one).unwrap();
    fs::create_dir(&two).unwrap();
    let a = Repository::initialize_shared(&one, &pool).unwrap();
    let b = Repository::initialize_shared(&two, &pool).unwrap();
    let branch = "main".parse().unwrap();
    let bytes = b"preserve this immutable history";
    for item in [&a, &b] {
        fs::write(item.info().root.join("stable"), bytes).unwrap();
        item.stage_files(vec!["stable".parse().unwrap()]).unwrap();
        item.commit_staged(
            &branch,
            Identity {
                name: b"Fixture".to_vec(),
                email: b"fixture@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            b"first".to_vec(),
        )
        .unwrap();
    }
    let project_path = root.join("p");
    fs::create_dir(&project_path).unwrap();
    let p = Project::initialize(&project_path, "relocation").unwrap();
    p.add_component(
        &a,
        ComponentSpec {
            name: "source".into(),
            mount: "source".into(),
            role: "source".into(),
            requires: vec![],
        },
    )
    .unwrap();
    let ready = p.prepare_snapshot(&branch, None, &BTreeMap::new()).unwrap();
    let installed = p.resume_snapshot(ready.operation).unwrap();
    fs::write(one.join("stable"), b"independent uncommitted working bytes").unwrap();
    fs::write(one.join("staged"), b"must stay staged across relocation").unwrap();
    a.stage_files(vec!["staged".parse().unwrap()]).unwrap();

    let moved = root.join("new-pool");
    fs::rename(pool.root(), &moved).unwrap();
    let id = pool.id();
    assert!(Repository::open(&one).is_err());
    assert!(Repository::rebind_shared_pool(&one, unrelated.root(), id).is_err());
    fs::create_dir(pool.root()).unwrap();
    assert_eq!(
        Repository::rebind_shared_pool(&one, &moved, id)
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::AlreadyExists
    );
    fs::remove_dir(pool.root()).unwrap();

    let id_text = ravel::object::blob_id(bytes).to_string();
    let missing = moved
        .join("objects")
        .join(&id_text[..2])
        .join(&id_text[2..]);
    let persisted = fs::read(&missing).unwrap();
    fs::remove_file(&missing).unwrap();
    assert!(Repository::rebind_shared_pool(&one, &moved, id).is_err());
    assert!(Repository::open(&one).is_err());
    fs::write(&missing, &persisted).unwrap();
    let donor = root.join("alternate.pack");
    let physical = ravel::pool::LoosePool::open(&moved).unwrap();
    ravel::blob_pack::BlobPack::write(&physical, vec![blob_id(bytes)], &donor).unwrap();
    physical.attach_blob_pack(&donor).unwrap();
    fs::remove_file(&missing).unwrap();
    let compatibility = Repository::rebind_shared_pool(&one, &moved, id).unwrap_err();
    assert!(compatibility.to_string().contains("packed-only relocation"));
    assert!(Repository::open(&one).is_err());
    fs::write(&missing, persisted).unwrap();

    let moved_a = Repository::rebind_shared_pool(&one, &moved, id).unwrap();
    assert!(moved_a.changed);
    assert_eq!(moved_a.repository, a.info().id);
    assert_eq!(moved_a.pool, id);
    assert!(moved_a.verified_retained_objects >= 4);
    assert!(
        !Repository::rebind_shared_pool(&one, &moved, id)
            .unwrap()
            .changed
    );
    assert!(Repository::open(&two).is_err());
    let command = std::process::Command::new(env!("CARGO_BIN_EXE_ravel"))
        .args(["--json", "--at"])
        .arg(&two)
        .args(["pool", "rebind"])
        .arg(&moved)
        .args(["--expect", &id.to_string()])
        .output()
        .unwrap();
    assert!(
        command.status.success(),
        "{}",
        String::from_utf8_lossy(&command.stderr)
    );
    let receipt: serde_json::Value = serde_json::from_slice(&command.stdout).unwrap();
    assert_eq!(receipt["rebinding"]["repository"], b.info().id.to_string());
    assert_eq!(receipt["rebinding"]["pool"], id.to_string());
    assert_eq!(receipt["rebinding"]["changed"], true);
    let a_after = Repository::open(&one).unwrap();
    assert_eq!(a_after.verify(true).unwrap().staged, 1);
    assert_eq!(
        a_after.read_branch(&branch).unwrap(),
        a.read_branch(&branch).unwrap()
    );
    assert_eq!(
        fs::read(one.join("stable")).unwrap(),
        b"independent uncommitted working bytes"
    );
    assert_eq!(p.snapshot_ref(&branch).unwrap(), Some(installed.id));
    let materialized = root.join("snapshot");
    p.materialize_snapshot(&SnapshotSelector::Id(installed.id), &materialized)
        .unwrap();
    assert_eq!(fs::read(materialized.join("source/stable")).unwrap(), bytes);
    assert_eq!(
        SharedPool::open(&moved)
            .unwrap()
            .audit(true)
            .unwrap()
            .observed,
        2
    );
}

#[test]
fn shared_pool_cli_top_unseen_is_explicit_deep_frozen_and_advisory() {
    use std::process::Command;
    let temp = tempfile::tempdir().unwrap();
    let location = temp.path().join("pool");
    let pool = SharedPool::initialize(&location).unwrap();
    let member = temp.path().join("member");
    fs::create_dir(&member).unwrap();
    Repository::initialize_shared(&member, &pool).unwrap();
    let loose = ravel::pool::LoosePool::open(&location).unwrap();
    let body = vec![29; 5 << 10];
    let id = loose.put_blob(body.as_slice(), body.len() as u64).unwrap();

    let audit = |tail: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .args(["--json", "pool", "audit"])
            .arg(&location)
            .args(tail)
            .output()
            .unwrap()
    };
    assert!(!audit(&["--top-unseen", "1"]).status.success());
    let complete = audit(&["--deep", "--freeze-roots", "--top-unseen", "1"]);
    assert!(complete.status.success(), "{complete:?}");
    let value: serde_json::Value = serde_json::from_slice(&complete.stdout).unwrap();
    assert_eq!(value["advisory"], true);
    assert_eq!(
        value["audit"]["largest_unseen_loose_files"][0]["object"],
        id.to_string()
    );
    loose.verify_blob(id).unwrap();
}
