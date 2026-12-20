use ravel::{
    blob_pack::{BlobPack, PackEncoding},
    format::Identity,
    local_remote::LocalRemote,
    object::{ObjectId, blob_id},
    pool::LoosePool,
    repository::Repository,
    selector::Revision,
    shared_pool::SharedPool,
};
use std::{
    fs,
    io::{self, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

fn loose(root: &Path, id: ObjectId) -> PathBuf {
    let hex = id.to_string();
    root.join("objects").join(&hex[..2]).join(&hex[2..])
}

#[test]
fn ordinary_shared_pool_readers_restore_and_export_exact_packed_only_retained_blobs() {
    let temporary = tempfile::tempdir().unwrap();
    let shared = SharedPool::initialize(&temporary.path().join("pool")).unwrap();
    let a = temporary.path().join("one");
    let b = temporary.path().join("two");
    fs::create_dir(&a).unwrap();
    fs::create_dir(&b).unwrap();
    let one = Repository::initialize_shared(&a, &shared).unwrap();
    let two = Repository::initialize_shared(&b, &shared).unwrap();
    let common = vec![b'w'; 96 * 1024 + 7];
    let unique = b"pack coexists with this independent loose object";
    let who = Identity {
        name: b"Fixture".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let main = "main".parse().unwrap();
    for repo in [&one, &two] {
        fs::write(repo.info().root.join("page"), &common).unwrap();
        repo.stage_files(vec!["page".parse().unwrap()]).unwrap();
        repo.commit_staged(&main, who.clone(), b"first".to_vec())
            .unwrap();
    }
    fs::write(a.join("keep"), unique).unwrap();
    one.stage_files(vec!["keep".parse().unwrap()]).unwrap();
    let tip = one
        .commit_staged(&main, who, b"independent addition".to_vec())
        .unwrap();
    let id = blob_id(&common);
    let raw = temporary.path().join("raw.pack");
    let compact = temporary.path().join("compact.pack");
    BlobPack::write(one.pool(), vec![id], &raw).unwrap();
    BlobPack::write_encoded(one.pool(), vec![id], &compact, PackEncoding::Compact).unwrap();
    assert_ne!(fs::read(&raw).unwrap(), fs::read(&compact).unwrap());
    assert_eq!(
        one.pool()
            .attach_blob_pack(&compact)
            .unwrap()
            .newly_registered,
        1
    );
    assert_eq!(
        one.pool().attach_blob_pack(&raw).unwrap().newly_registered,
        0
    );
    let old = loose(shared.root(), id);
    assert!(old.is_file(), "attachment must not retire loose objects");
    // Never done against real user data. This fixture proves alternate
    // representation for two separately committed roots in a disposable pool.
    fs::remove_file(old).unwrap();
    for repo in [&one, &two] {
        let mut actual = Vec::new();
        repo.pool().copy_blob(id, &mut actual).unwrap();
        assert_eq!(actual, common);
        assert!(repo.verify(true).unwrap().objects.blobs >= 1);
    }
    let inventory = shared.audit(true).unwrap();
    assert_eq!(inventory.observed, 2);
    assert!(inventory.packed_layout_present);
    assert_eq!(inventory.objects_unseen_in_observed_roots, None);
    let packed = inventory.packed.unwrap();
    assert_eq!(packed.retained_packed_only_observed, 1);
    let packed = packed.physical;
    assert_eq!(packed.committed_files, 2);
    assert_eq!(packed.record_copies, 2);
    assert_eq!(packed.distinct_blobs, 1);
    assert_eq!(packed.unregistered_entries, 0);
    assert!(packed.committed_pack_file_bytes > 0 && packed.catalog_file_bytes > 0);

    assert!(loose(shared.root(), blob_id(unique)).exists());
    let historical = temporary.path().join("historical");
    one.materialize(&Revision::Commit(tip), &historical)
        .unwrap();
    assert_eq!(fs::read(historical.join("page")).unwrap(), common);
    assert_eq!(fs::read(historical.join("keep")).unwrap(), unique);
    fs::remove_file(b.join("page")).unwrap();
    two.restore_missing(&main, &"page".parse().unwrap())
        .unwrap();
    assert_eq!(fs::read(b.join("page")).unwrap(), common);
    let remote = LocalRemote::initialize(&temporary.path().join("handoff")).unwrap();
    let transferred = remote
        .push(&one, &Revision::Commit(tip), &main, None)
        .unwrap();
    assert_eq!(transferred.commit, tip.to_string());
    let named_refs = remote.branches().unwrap();
    assert_eq!(named_refs, vec![(main.clone(), tip)]);
    let bundle = temporary.path().join("all.ravel");
    one.write_bundle(&Revision::Commit(tip), &bundle).unwrap();
    let destination = temporary.path().join("out");
    ravel::bundle::restore(&bundle, &destination).unwrap();
    let imported = Repository::open(&destination).unwrap();
    assert_eq!(imported.verify(true).unwrap().objects.blobs, 2);
    let imported_tree = temporary.path().join("restored-tree");
    imported
        .materialize(&Revision::Commit(tip), &imported_tree)
        .unwrap();
    assert_eq!(fs::read(imported_tree.join("page")).unwrap(), common);
    let missing_id = two.info().id;
    drop(two);
    fs::rename(&b, temporary.path().join("temporarily-unavailable")).unwrap();
    let incomplete = shared.audit(true).unwrap();
    assert_eq!(incomplete.observed, 1);
    assert_eq!(incomplete.unverified_repositories, vec![missing_id]);
    assert_eq!(incomplete.objects_unseen_in_observed_roots, None);
    assert_eq!(incomplete.packed.unwrap().physical.distinct_blobs, 1);
}

#[test]
fn loose_damage_and_committed_pack_damage_are_not_hidden_by_an_alternate() {
    let root = tempfile::tempdir().unwrap();
    let pool = LoosePool::open(root.path()).unwrap();
    let body = b"0123456789";
    let id = pool.put_blob(&body[..], body.len() as u64).unwrap();
    let raw = root.path().join("incoming.pack");
    BlobPack::write(&pool, vec![id], &raw).unwrap();
    let receipt = pool.attach_blob_pack(&raw).unwrap();
    let redundant = root.path().join("redundant.pack");
    let extra = pool.put_blob(&b"independent"[..], 11).unwrap();
    BlobPack::write(&pool, vec![id, extra], &redundant).unwrap();
    assert_eq!(
        pool.attach_blob_pack(&redundant).unwrap().newly_registered,
        1
    );
    let original = loose(root.path(), id);
    let mut handle = fs::OpenOptions::new().write(true).open(&original).unwrap();
    handle.seek(SeekFrom::Start(24)).unwrap();
    handle.write_all(b"x").unwrap();
    drop(handle);
    assert_eq!(
        pool.verify_blob(id).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    fs::remove_file(original).unwrap();
    pool.verify_blob(id).unwrap();
    let packed = root
        .path()
        .join("packs")
        .join(format!("{}.pack", receipt.pack));
    let mut handle = fs::OpenOptions::new().write(true).open(&packed).unwrap();
    handle.seek(SeekFrom::Start(12 + 40)).unwrap();
    handle.write_all(b"x").unwrap();
    drop(handle);
    // Reopen to avoid counting pre-existing buffered bytes as a disk read.
    let reopened = LoosePool::open(root.path()).unwrap();
    assert_eq!(
        reopened.verify_blob(id).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(
        reopened.attach_blob_pack(&raw).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    reopened.verify_blob(extra).unwrap();
}

#[test]
fn overlapping_pack_writers_publish_union_without_moving_any_existing_blob() {
    let temporary = tempfile::tempdir().unwrap();
    let pool = LoosePool::open(temporary.path()).unwrap();
    let [a, b, c] =
        [b"record A", b"record B", b"record C"].map(|data| pool.put_blob(&data[..], 8).unwrap());
    let first = temporary.path().join("first.pack");
    let second = temporary.path().join("second.pack");
    BlobPack::write(&pool, vec![a, b], &first).unwrap();
    BlobPack::write(&pool, vec![b, c], &second).unwrap();
    let both = std::thread::scope(|scope| {
        let l = scope.spawn(|| pool.attach_blob_pack(&first).unwrap());
        let r = scope.spawn(|| pool.attach_blob_pack(&second).unwrap());
        [l.join().unwrap(), r.join().unwrap()]
    });
    assert!(both.iter().all(|result| result.new_pack));
    assert_eq!(
        both.iter()
            .map(|result| result.newly_registered)
            .sum::<usize>(),
        3
    );
    let both = [a, b, c];
    for id in both {
        let path = loose(temporary.path(), id);
        assert!(path.exists());
        fs::remove_file(path).unwrap();
    }
    for id in both {
        pool.verify_blob(id).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn attachment_refuses_linked_pack_input_before_creating_a_catalog() {
    let temporary = tempfile::tempdir().unwrap();
    let pool = LoosePool::open(temporary.path()).unwrap();
    let id = pool.put_blob(&b"data"[..], 4).unwrap();
    let donor = temporary.path().join("valid.pack");
    BlobPack::write(&pool, vec![id], &donor).unwrap();
    let link = temporary.path().join("link.pack");
    std::os::unix::fs::symlink(&donor, &link).unwrap();
    assert!(pool.attach_blob_pack(&link).is_err());
    assert!(!temporary.path().join("packs").exists());
    pool.verify_blob(id).unwrap();
}

#[test]
fn an_open_read_catalog_observes_added_pack_without_restarting_its_pool() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    let old = LoosePool::open(root).unwrap();
    let writer = LoosePool::open(root).unwrap();
    let first = old.put_blob(&b"old pinned record"[..], 17).unwrap();
    let second = old.put_blob(&b"new pinned record"[..], 17).unwrap();
    let first_pack = root.join("first.pack");
    let second_pack = root.join("second.pack");
    BlobPack::write(&old, vec![first], &first_pack).unwrap();
    BlobPack::write(&old, vec![second], &second_pack).unwrap();
    writer.attach_blob_pack(&first_pack).unwrap();
    fs::remove_file(loose(root, first)).unwrap();
    old.verify_blob(first).unwrap(); // Open and retain a catalog connection and pack handle.
    fs::remove_file(loose(root, second)).unwrap();
    assert_eq!(
        old.verify_blob(second).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    writer.attach_blob_pack(&second_pack).unwrap();
    old.verify_blob(second).unwrap();
    old.verify_blob(first).unwrap();
}

#[test]
fn packed_inventory_labels_unregistered_files_and_refuses_a_false_locator() {
    let root = tempfile::tempdir().unwrap();
    let pool = SharedPool::initialize(&root.path().join("shared")).unwrap();
    let location = root.path().join("member");
    fs::create_dir(&location).unwrap();
    let repo = Repository::initialize_shared(&location, &pool).unwrap();
    let data = b"verified catalog membership";
    let id = repo.pool().put_blob(&data[..], data.len() as u64).unwrap();
    let donor = root.path().join("valid.pack");
    BlobPack::write(repo.pool(), vec![id], &donor).unwrap();
    repo.pool().attach_blob_pack(&donor).unwrap();
    let locator = pool.root().join("packs");
    fs::copy(&donor, locator.join("never-registered.pack")).unwrap();
    let inventory = pool.audit(true).unwrap();
    let packed = inventory.packed.unwrap().physical;
    assert_eq!(
        (
            packed.committed_files,
            packed.record_copies,
            packed.distinct_blobs,
            packed.unregistered_entries
        ),
        (1, 1, 1, 1)
    );
    assert_eq!(inventory.objects_unseen_in_observed_roots, None);
    let maintenance = rusqlite::Connection::open(locator.join("state.sqlite")).unwrap();
    maintenance.execute("DELETE FROM packed_blobs", []).unwrap();
    let failure = pool.audit(true).unwrap_err();
    assert!(failure.to_string().contains("locator omits"), "{failure}");
    assert!(loose(pool.root(), id).exists());
}

#[test]
fn cli_repack_retains_old_packs_and_is_noop_when_repeated() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let repo = Repository::initialize(root).unwrap();
    let mut sources = Vec::new();
    let mut ids = Vec::new();
    for (index, body) in [b"one exact Blob", b"two exact Blob"]
        .into_iter()
        .enumerate()
    {
        let id = repo.pool().put_blob(&body[..], body.len() as u64).unwrap();
        let original = root.join(format!("source-{index}.pack"));
        BlobPack::write(repo.pool(), vec![id], &original).unwrap();
        sources.push(repo.pool().attach_blob_pack(&original).unwrap().pack);
        ids.push(id);
    }
    let run = || {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_ravel"))
            .args(["--json", "--at"])
            .arg(root)
            .args([
                "pack",
                "repack",
                "--from",
                &sources[0],
                "--from",
                &sources[1],
            ])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
    };
    let first = run();
    assert_eq!(first["repacking"]["records"], 2);
    assert!(first["repacking"]["target"].is_string());
    assert_eq!(first["original_copies_retained"], true);
    let old = root.join(".ravel/pool");
    for source in sources.iter() {
        assert!(old.join("packs").join(format!("{source}.pack")).exists());
    }
    assert!(ids.iter().all(|&id| loose(&old, id).is_file()));
    let repeat = run();
    assert_eq!(repeat["repacking"]["records"], 0);
    assert_eq!(repeat["repacking"]["newly_registered_bytes"], 0);
}

#[test]
#[ignore = "writes and reads hundreds of MiB of disposable pack data"]
fn wide_repack_streams_one_stage_and_preserves_exact_prior_pack_bytes() {
    use std::io::Read;
    let t = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(t.path()).unwrap();
    let pool = repo.pool();
    let pool_path = t.path().join(".ravel/pool");
    let packs = pool_path.join("packs");
    let payload = 70u64 << 20;
    let mut ids = Vec::new();
    let mut sources = Vec::new();
    for marker in [b'a', b'z'] {
        let id = pool
            .put_blob(io::repeat(marker).take(payload), payload)
            .unwrap();
        let path = t.path().join("incoming.pack");
        BlobPack::write(pool, vec![id], &path).unwrap();
        let attached = pool.attach_blob_pack(&path).unwrap();
        let physical = packs.join(format!("{}.pack", attached.pack));
        assert_eq!(pack_digest(&physical), attached.pack);
        ids.push(id);
        sources.push(attached.pack);
        // Remove only our disposable imported payload and donor copy, so the
        // actual replacement must read both content bodies through the catalog.
        fs::remove_file(path).unwrap();
        fs::remove_file(loose(&pool_path, id)).unwrap();
    }
    let call = |extra: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_ravel"))
            .args(["--json", "--at"])
            .arg(t.path())
            .args([
                "pack",
                "repack",
                "--from",
                &sources[0],
                "--from",
                &sources[1],
            ])
            .args(extra)
            .output()
            .unwrap()
    };
    let source = sources
        .iter()
        .map(|name| {
            fs::metadata(packs.join(format!("{name}.pack")))
                .unwrap()
                .len()
        })
        .sum::<u64>();
    let source_exact = source.to_string();
    let source_short = (source - 1).to_string();
    let exact = (2 * payload).to_string();
    let short = (2 * payload - 1).to_string();
    for (options, message) in [
        (vec!["--dry-run"], "payload budget"),
        (
            vec!["--source-budget", &source_short, "--payload-budget", &exact],
            "scan budget",
        ),
        (
            vec!["--source-budget", &source_exact, "--payload-budget", &short],
            "payload budget",
        ),
    ] {
        let denied = call(&options);
        assert!(!denied.status.success());
        assert!(String::from_utf8_lossy(&denied.stderr).contains(message));
    }
    let preview = call(&[
        "--dry-run",
        "--source-budget",
        &source_exact,
        "--payload-budget",
        &exact,
    ]);
    assert!(
        preview.status.success(),
        "{}",
        String::from_utf8_lossy(&preview.stderr)
    );
    let preview: serde_json::Value = serde_json::from_slice(&preview.stdout).unwrap();
    assert_eq!(preview["preview"]["payload_bytes"], 2 * payload);
    assert_eq!(preview["preview"]["source_file_bytes"], source);
    let plan = preview["preview"]["plan_id"].as_str().unwrap();
    let applied = call(&[
        "--expect-plan",
        plan,
        "--source-budget",
        &source_exact,
        "--payload-budget",
        &exact,
    ]);
    assert!(
        applied.status.success(),
        "{}",
        String::from_utf8_lossy(&applied.stderr)
    );
    let applied: serde_json::Value = serde_json::from_slice(&applied.stdout).unwrap();
    assert_eq!(applied["repacking"]["payload_bytes"], 2 * payload);
    assert_eq!(applied["repacking"]["records"], 2);
    let new = applied["repacking"]["target"].as_str().unwrap();
    let target = packs.join(format!("{new}.pack"));
    assert_eq!(pack_digest(&target), new);
    assert_eq!(
        fs::metadata(&target).unwrap().len(),
        preview["preview"]["replacement_file_upper_bound_bytes"]
            .as_u64()
            .unwrap()
    );
    let reopened = Repository::open(t.path()).unwrap();
    for id in &ids {
        reopened.pool().copy_blob(*id, io::sink()).unwrap();
    }
    for name in &sources {
        assert_eq!(pack_digest(&packs.join(format!("{name}.pack"))), *name);
    }
    let reference = t.path().join("stock-builder.pack");
    BlobPack::write(reopened.pool(), ids, &reference).unwrap();
    assert_eq!(pack_digest(&reference), new);
}

fn pack_digest(path: &Path) -> String {
    let mut hash = blake3::Hasher::new();
    io::copy(&mut fs::File::open(path).unwrap(), &mut hash).unwrap();
    hash.finalize().to_hex().to_string()
}
