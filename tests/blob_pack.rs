use ravel::{blob_pack::BlobPack, object::blob_id, pool::LoosePool};
use std::{fs, io::ErrorKind};

#[test]
fn pack_is_deterministic_no_clobber_and_verified() {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join("objects")).unwrap();
    let pool = LoosePool::open(root.path()).unwrap();
    let inputs = [
        Vec::new(),
        b"a small blob".to_vec(),
        (0..100_007).map(|n| (n * 37 % 251) as u8).collect(),
    ];
    let ids: Vec<_> = inputs
        .iter()
        .map(|bytes| pool.put_blob(bytes.as_slice(), bytes.len() as u64).unwrap())
        .collect();
    let first = root.path().join("first.pack");
    let second = root.path().join("second.pack");
    BlobPack::write(&pool, ids.clone(), &first).unwrap();
    let mut reversed = ids.clone();
    reversed.reverse();
    reversed.push(ids[0]);
    BlobPack::write(&pool, reversed, &second).unwrap();
    let expected = fs::read(&first).unwrap();
    assert_eq!(expected, fs::read(&second).unwrap());
    assert_eq!(
        BlobPack::write(&pool, ids[..1].to_vec(), &first)
            .unwrap_err()
            .kind(),
        ErrorKind::AlreadyExists
    );
    assert_eq!(expected, fs::read(&first).unwrap());

    let absent = blob_id(b"absent");
    let dest = root.path().join("never-ready.pack");
    assert!(BlobPack::write(&pool, vec![ids[0], absent], &dest).is_err());
    assert!(!dest.exists());

    let mut packed = BlobPack::open(&first).unwrap();
    assert_eq!(packed.len(), 3);
    packed.verify_all().unwrap();
    assert_eq!(
        packed.copy_blob(absent, Vec::new()).unwrap_err().kind(),
        ErrorKind::NotFound
    );
    for (id, bytes) in ids.into_iter().zip(inputs) {
        let mut actual = Vec::new();
        packed.copy_blob(id, &mut actual).unwrap();
        assert_eq!(actual, bytes);
        pool.verify_blob(id).unwrap();
    }
}

#[test]
fn footer_loss_rebuilds_offsets_but_payload_damage_is_never_accepted() {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join("objects")).unwrap();
    let pool = LoosePool::open(root.path()).unwrap();
    let inputs = [b"alpha", b"bravo", b"delta"];
    let ids: Vec<_> = inputs
        .iter()
        .map(|bytes| pool.put_blob(bytes.as_slice(), 5).unwrap())
        .collect();
    let path = root.path().join("pack");
    BlobPack::write(&pool, ids.clone(), &path).unwrap();
    let original = fs::read(&path).unwrap();

    let records_end = 12 + 3 * (40 + 5);
    for end in [records_end, original.len() - 20] {
        fs::write(&path, &original[..end]).unwrap();
        assert!(BlobPack::open(&path).is_err());
        let mut recovered = BlobPack::recover_index(&path).unwrap();
        for (bytes, id) in inputs.iter().zip(&ids) {
            let mut actual = Vec::new();
            recovered.copy_blob(*id, &mut actual).unwrap();
            assert_eq!(&actual, bytes);
        }
    }
    let mut bad_index = original.clone();
    bad_index[records_end + 32] ^= 1;
    fs::write(&path, bad_index).unwrap();
    assert!(BlobPack::open(&path).is_err());
    BlobPack::recover_index(&path)
        .unwrap()
        .verify_all()
        .unwrap();

    let mut bad_payload = original;
    bad_payload[12 + 40 + 2] ^= 1;
    fs::write(&path, &bad_payload).unwrap();
    let mut pack = BlobPack::open(&path).unwrap();
    assert!(
        pack.copy_blob(*ids.iter().min().unwrap(), Vec::new())
            .is_err()
    );
    assert!(pack.verify_all().is_err());
    assert!(BlobPack::recover_index(&path).is_err());
    fs::write(&path, &bad_payload[..records_end - 1]).unwrap();
    assert!(BlobPack::recover_index(&path).is_err());
}

#[cfg(unix)]
#[test]
#[ignore = "physical measurement; set RAVEL_PACK_BENCH_DIR to the filesystem under test"]
fn physical_allocation() {
    use std::{os::unix::fs::MetadataExt, time::Instant};
    let parent = std::env::var_os("RAVEL_PACK_BENCH_DIR").expect("explicit benchmark directory");
    let root = tempfile::tempdir_in(parent).unwrap();
    let store = root.path().join("loose");
    fs::create_dir(&store).unwrap();
    fs::create_dir(store.join("objects")).unwrap();
    let pool = LoosePool::open(&store).unwrap();
    let sizes = [64, 512, 2048, 7800];
    let mut ids = Vec::new();
    let start = Instant::now();
    for n in 0u64..4096 {
        let size = sizes[n as usize % sizes.len()];
        let mut input = vec![0; size];
        blake3::hash(&n.to_le_bytes())
            .as_bytes()
            .iter()
            .enumerate()
            .for_each(|(i, byte)| {
                input
                    .iter_mut()
                    .skip(i)
                    .step_by(32)
                    .for_each(|slot| *slot = *byte);
            });
        ids.push(pool.put_blob(input.as_slice(), input.len() as u64).unwrap());
    }
    let loose_write_ns = start.elapsed().as_nanos();
    let mut loose_bytes = 0;
    let mut loose_allocated = 0;
    let mut stack = vec![store];
    while let Some(path) = stack.pop() {
        let metadata = fs::metadata(&path).unwrap();
        loose_allocated += metadata.blocks() * 512;
        if metadata.is_dir() {
            stack.extend(fs::read_dir(path).unwrap().map(|item| item.unwrap().path()));
        } else {
            loose_bytes += metadata.len();
        }
    }
    let path = root.path().join("profile.pack");
    let start = Instant::now();
    BlobPack::write(&pool, ids.clone(), &path).unwrap();
    let pack_write_ns = start.elapsed().as_nanos();
    let meta = fs::metadata(&path).unwrap();
    let mut pack = BlobPack::open(&path).unwrap();
    let mut warm_loose = 0;
    let mut warm_pack = 0;
    for round in 0..4 {
        let mut loose = || {
            let t = Instant::now();
            for id in &ids {
                pool.verify_blob(*id).unwrap();
            }
            warm_loose += t.elapsed().as_nanos();
        };
        let mut packed = || {
            let t = Instant::now();
            for id in &ids {
                pack.copy_blob(*id, std::io::sink()).unwrap();
            }
            warm_pack += t.elapsed().as_nanos();
        };
        if round % 2 == 0 {
            loose();
            packed();
        } else {
            packed();
            loose();
        }
        ids.rotate_left(1709);
    }
    println!(
        "records,loose_bytes,pack_bytes,loose_allocated,pack_allocated,loose_write_ns,pack_write_ns,loose_verify_4_rounds_ns,pack_verify_4_rounds_ns"
    );
    println!(
        "4096,{loose_bytes},{},{loose_allocated},{},{loose_write_ns},{pack_write_ns},{warm_loose},{warm_pack}",
        meta.len(),
        meta.blocks() * 512
    );
}

#[test]
fn pack_empty_and_forged_bounds() {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join("objects")).unwrap();
    let pool = LoosePool::open(root.path()).unwrap();
    let path = root.path().join("empty");
    BlobPack::write(&pool, vec![], &path).unwrap();
    assert!(BlobPack::open(&path).unwrap().is_empty());
    assert!(BlobPack::recover_index(&path).unwrap().is_empty());
    let mut forged = fs::read(&path).unwrap();
    forged[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
    fs::write(&path, &forged).unwrap();
    assert!(BlobPack::open(&path).is_err());
    assert!(BlobPack::recover_index(&path).is_err());

    let packed = root.path().join("packed");
    let id = pool.put_blob(b"data".as_slice(), 4).unwrap();
    BlobPack::write(&pool, vec![id], &packed).unwrap();
    let mut forged = fs::read(&packed).unwrap();
    forged[44..52].copy_from_slice(&u64::MAX.to_le_bytes());
    fs::write(&packed, &forged).unwrap();
    assert!(BlobPack::open(&packed).unwrap().verify_all().is_err());
    assert!(BlobPack::recover_index(&packed).is_err());
}

#[test]
fn cli_pack_extract_never_publishes_bad_or_overlapping_output() {
    use ravel::repository::Repository;
    use std::process::Command;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let repo = Repository::initialize(root).unwrap();
    let bytes = b"pack command fixture";
    let id = repo
        .pool()
        .put_blob(bytes.as_slice(), bytes.len() as u64)
        .unwrap()
        .to_string();
    let file = root.join("sample.pack");
    let dest = root.join("extracted");
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--json")
            .arg("--at")
            .arg(root)
            .args(args)
            .output()
            .unwrap()
    };
    let created = run(&["pack", "create", "--into", file.to_str().unwrap(), &id]);
    assert!(created.status.success(), "{created:?}");
    assert!(
        run(&["pack", "verify", file.to_str().unwrap()])
            .status
            .success()
    );
    let args = [
        "pack",
        "extract",
        file.to_str().unwrap(),
        &id,
        "--into",
        dest.to_str().unwrap(),
    ];
    assert!(run(&args).status.success());
    assert_eq!(fs::read(&dest).unwrap(), bytes);
    assert!(!run(&args).status.success());
    assert_eq!(fs::read(&dest).unwrap(), bytes);
    fs::remove_file(&dest).unwrap();

    let intact = fs::read(&file).unwrap();
    let data_end = 12 + 40 + bytes.len();
    fs::write(&file, &intact[..data_end]).unwrap();
    assert!(!run(&args).status.success());
    assert!(!dest.exists());
    let mut recovery = args.to_vec();
    recovery.push("--recover-index");
    assert!(run(&recovery).status.success());
    assert_eq!(fs::read(&dest).unwrap(), bytes);
    fs::remove_file(&dest).unwrap();

    let mut corrupt = intact;
    corrupt[52] ^= 1;
    fs::write(&file, &corrupt).unwrap();
    assert!(!run(&args).status.success());
    assert!(!dest.exists());
    assert!(!run(&recovery).status.success());
    assert!(!dest.exists());
    repo.pool().verify_blob(id.parse().unwrap()).unwrap();
}

#[cfg(unix)]
#[test]
#[ignore = "physical holdout; set RAVEL_PACK_BENCH_DIR and RAVEL_PACK_CORPUS_DIR"]
fn actual_history_holdout() {
    use std::{collections::BTreeSet, os::unix::fs::MetadataExt, path::Path, time::Instant};
    fn contents(root: &Path) -> Vec<std::path::PathBuf> {
        let mut todo = vec![root.to_owned()];
        let mut files = Vec::new();
        while let Some(path) = todo.pop() {
            let kind = fs::symlink_metadata(&path).unwrap().file_type();
            if kind.is_dir() {
                todo.extend(
                    fs::read_dir(path)
                        .unwrap()
                        .map(|entry| entry.unwrap().path()),
                );
            } else if kind.is_file() {
                files.push(path);
            }
        }
        files.sort_unstable();
        files
    }
    let parent = std::env::var_os("RAVEL_PACK_BENCH_DIR").expect("explicit benchmark directory");
    let corpus = std::env::var_os("RAVEL_PACK_CORPUS_DIR").expect("explicit corpus directory");
    let inputs = contents(Path::new(&corpus));
    assert!(!inputs.is_empty());
    let tmp = tempfile::tempdir_in(parent).unwrap();
    let store = tmp.path().join("loose");
    fs::create_dir(&store).unwrap();
    fs::create_dir(store.join("objects")).unwrap();
    let pool = LoosePool::open(&store).unwrap();
    let mut ids = BTreeSet::new();
    for input in &inputs {
        let size = fs::metadata(input).unwrap().len();
        let bytes = fs::File::open(input).unwrap();
        ids.insert(pool.put_blob(bytes, size).unwrap());
    }
    let ids: Vec<_> = ids.into_iter().collect();
    let path = tmp.path().join("holdout.pack");
    BlobPack::write(&pool, ids.clone(), &path).unwrap();
    let mut file_count = 0;
    let mut bytes = 0;
    let mut allocated = 0;
    let mut todo = vec![store];
    while let Some(path) = todo.pop() {
        let metadata = fs::metadata(&path).unwrap();
        allocated += metadata.blocks() * 512;
        if metadata.is_dir() {
            todo.extend(
                fs::read_dir(&path)
                    .unwrap()
                    .map(|entry| entry.unwrap().path()),
            );
        } else {
            file_count += 1;
            bytes += metadata.len();
        }
    }
    assert_eq!(file_count, ids.len());
    let meta = fs::metadata(&path).unwrap();
    let mut packed = BlobPack::open(&path).unwrap();
    let mut times = Vec::new();
    let mut shuffled = ids.clone();
    for r in 0..6 {
        let loose = || {
            let start = Instant::now();
            for id in &shuffled {
                pool.verify_blob(*id).unwrap();
            }
            start.elapsed().as_nanos()
        };
        let mut pack = || {
            let start = Instant::now();
            for id in &shuffled {
                packed.copy_blob(*id, std::io::sink()).unwrap();
            }
            start.elapsed().as_nanos()
        };
        let measurements = if r % 2 == 0 {
            (loose(), pack())
        } else {
            let fast = pack();
            (loose(), fast)
        };
        times.push(measurements);
        let rotate = shuffled.len() / 2 + 1;
        if rotate < shuffled.len() {
            shuffled.rotate_left(rotate);
        }
        shuffled.reverse();
    }
    println!(
        "input_files,objects,loose_bytes,pack_bytes,loose_allocated,pack_allocated,round,loose_verify_ns,pack_verify_ns"
    );
    for (round, (loose, pack)) in times.iter().enumerate() {
        println!(
            "{},{},{bytes},{},{allocated},{},{round},{loose},{pack}",
            inputs.len(),
            ids.len(),
            meta.len(),
            meta.blocks() * 512
        );
    }
}

#[test]
fn cli_hydrates_verified_blob_names_but_no_refs_or_metadata() {
    use ravel::repository::Repository;
    use std::process::Command;
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("source");
    let destination = root.path().join("destination");
    fs::create_dir(&source).unwrap();
    fs::create_dir(&destination).unwrap();
    let input = Repository::initialize(&source).unwrap();
    let restored = Repository::initialize(&destination).unwrap();
    let small = b"small for collision control";
    let big = vec![0x1f; 32_768];
    let a = input
        .pool()
        .put_blob(small.as_slice(), small.len() as u64)
        .unwrap();
    let b = input
        .pool()
        .put_blob(big.as_slice(), big.len() as u64)
        .unwrap();
    let pack = root.path().join("hydration.pack");
    BlobPack::write(input.pool(), vec![b, a], &pack).unwrap();
    fs::rename(source, root.path().join("source-away")).unwrap();
    let intact = fs::read(&pack).unwrap();
    let footer = intact.len() - 2 * 40 - 40;
    let second = u64::from_le_bytes(
        intact[footer + 40 + 32..footer + 2 * 40]
            .try_into()
            .unwrap(),
    );
    let mut bad = intact.clone();
    bad[second as usize + 40] ^= 1;
    fs::write(&pack, bad).unwrap();
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--json")
            .arg("--at")
            .arg(&destination)
            .args(["pack", "hydrate"])
            .arg(&pack)
            .output()
            .unwrap()
    };
    assert!(!run().status.success());
    assert!(restored.pool().verify_blob(a).is_err());
    assert!(restored.pool().verify_blob(b).is_err());
    assert!(restored.branches().unwrap().is_empty());

    fs::write(&pack, intact).unwrap();
    for _ in 0..2 {
        let result = run();
        assert!(result.status.success(), "{result:?}");
        let receipt: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(receipt["records"], 2);
        assert_eq!(receipt["refs_changed"], false);
        assert!(restored.branches().unwrap().is_empty());
        let mut bytes = Vec::new();
        restored.pool().copy_blob(a, &mut bytes).unwrap();
        assert_eq!(bytes, small);
        bytes.clear();
        restored.pool().copy_blob(b, &mut bytes).unwrap();
        assert_eq!(bytes, big);
    }
}

#[test]
fn pack_from_revision_uses_verified_history_and_never_the_dirty_checkout() {
    use ravel::{format::Identity, repository::Repository};
    use std::process::Command;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let repo = Repository::initialize(root).unwrap();
    let main = "main".parse().unwrap();
    let add = |data: &[u8]| {
        fs::write(root.join("f"), data).unwrap();
        repo.stage_files(vec!["f".parse().unwrap()]).unwrap();
        repo.commit_staged(
            &main,
            Identity {
                name: b"Fixture".to_vec(),
                email: b"fixture@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            data.to_vec(),
        )
        .unwrap()
    };
    let first = add(b"earlier");
    let second = add(b"current");
    fs::write(root.join("f"), b"dirty uncommitted").unwrap();
    let pack = root.join("history.pack");
    let run = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--json")
        .arg("--at")
        .arg(root)
        .args(["pack", "from-revision", &second.to_string(), "--into"])
        .arg(&pack)
        .output()
        .unwrap();
    assert!(run.status.success(), "{run:?}");
    let receipt: serde_json::Value = serde_json::from_slice(&run.stdout).unwrap();
    assert_eq!(receipt["source_commit"], second.to_string());
    assert_eq!(receipt["records"], 2);
    let mut packed = BlobPack::open(&pack).unwrap();
    for data in [b"earlier".as_slice(), b"current"] {
        let mut extracted = Vec::new();
        packed.copy_blob(blob_id(data), &mut extracted).unwrap();
        assert_eq!(extracted, data);
    }
    assert!(
        packed
            .copy_blob(blob_id(b"dirty uncommitted"), Vec::new())
            .is_err()
    );
    assert_eq!(repo.read_branch(&main).unwrap(), Some(second));
    assert_eq!(fs::read(root.join("f")).unwrap(), b"dirty uncommitted");
    let older = root.join("older.pack");
    let older =
        BlobPack::write_revision(&repo, &ravel::selector::Revision::Commit(first), &older).unwrap();
    assert_eq!(older, (first, 1));
}

#[test]
fn revision_recovery_uses_only_missing_blobs_never_rewrites_refs_or_corruption() {
    use ravel::{format::Identity, repository::Repository, selector::Revision};
    use std::process::Command;
    let home = tempfile::tempdir().unwrap();
    let root = home.path();
    let repo = Repository::initialize(root).unwrap();
    let main = "main".parse().unwrap();
    let who = Identity {
        name: b"Recovery fixture".to_vec(),
        email: b"test@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let old = b"prior revision only";
    let new = b"new revision";
    let retained = vec![53; 73 << 10];
    let commit = |data: &[u8]| {
        fs::write(root.join("edit"), data).unwrap();
        fs::write(root.join("stable"), &retained).unwrap();
        repo.stage_files(vec!["edit".parse().unwrap(), "stable".parse().unwrap()])
            .unwrap();
        repo.commit_staged(&main, who.clone(), b"repair source".to_vec())
            .unwrap()
    };
    let original = commit(old);
    let tip = commit(new);
    let outside = b"not in any selected history";
    let extra = repo
        .pool()
        .put_blob(outside.as_slice(), outside.len() as u64)
        .unwrap();
    let old_id = blob_id(old);
    let new_id = blob_id(new);
    let retained_id = blob_id(&retained);
    let first = root.join("first.pack");
    let second = root.join("second.pack");
    BlobPack::write(repo.pool(), vec![old_id, extra, retained_id], &first).unwrap();
    BlobPack::write(repo.pool(), vec![new_id], &second).unwrap();
    let physical = |id: ravel::object::ObjectId| {
        let hex = id.to_string();
        root.join(".ravel/pool/objects")
            .join(&hex[..2])
            .join(&hex[2..])
    };
    for id in [old_id, new_id, extra] {
        fs::rename(physical(id), root.join(format!("detached-{id}"))).unwrap();
    }
    let baseline = repo.operations(100).unwrap().len();
    let source = Revision::Commit(tip);
    let refused =
        BlobPack::recover_revision(&repo, &source, std::slice::from_ref(&first), false, false)
            .unwrap_err();
    assert!(refused.to_string().contains(&new_id.to_string()));
    assert!(!physical(old_id).exists());
    let damaged = root.join("damaged.pack");
    let mut damaged_bytes = fs::read(&second).unwrap();
    damaged_bytes[12 + 40] ^= 1;
    fs::write(&damaged, damaged_bytes).unwrap();
    assert!(
        BlobPack::recover_revision(&repo, &source, &[first.clone(), damaged], false, false)
            .is_err()
    );
    assert!(!physical(old_id).exists());
    assert!(!physical(new_id).exists());

    // The local object is present but damaged. No donor may hide or overwrite it.
    let physical_old = root.join(format!("detached-{old_id}"));
    let mut corrupted_local = fs::read(&physical_old).unwrap();
    *corrupted_local.last_mut().unwrap() ^= 1;
    fs::write(physical(old_id), &corrupted_local).unwrap();
    assert!(
        BlobPack::recover_revision(
            &repo,
            &source,
            &[first.clone(), second.clone()],
            false,
            false
        )
        .is_err()
    );
    assert_eq!(fs::read(physical(old_id)).unwrap(), corrupted_local);
    fs::remove_file(physical(old_id)).unwrap();

    let footer_lost = root.join("no-footer.pack");
    let original_pack = fs::read(&second).unwrap();
    fs::write(&footer_lost, &original_pack[..12 + 40 + new.len()]).unwrap();
    assert!(BlobPack::open(&footer_lost).is_err());
    let dry = BlobPack::recover_revision(
        &repo,
        &source,
        &[first.clone(), footer_lost.clone()],
        true,
        true,
    )
    .unwrap();
    assert_eq!(dry.needed_blobs, 2);
    assert_eq!(dry.checked_blobs, 3);
    assert_eq!(dry.donor_bytes, (old.len() + new.len()) as u64);
    assert_eq!(dry.installed_blobs, 0);
    assert!(!physical(old_id).exists());
    assert!(!physical(new_id).exists());

    let result = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--json")
        .arg("--at")
        .arg(root)
        .args([
            "pack",
            "recover-revision",
            &tip.to_string(),
            "--recover-index",
            "--from-pack",
        ])
        .arg(&first)
        .arg("--from-pack")
        .arg(&footer_lost)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let body: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(body["recovery"]["installed_blobs"], 2);
    assert_eq!(body["refs_changed"], false);
    assert!(!physical(extra).exists());
    assert_eq!(repo.read_branch(&main).unwrap(), Some(tip));
    assert_eq!(repo.operations(100).unwrap().len(), baseline);
    assert_eq!(fs::read(root.join("edit")).unwrap(), new);
    let retry =
        BlobPack::recover_revision(&repo, &source, &[first, footer_lost], true, false).unwrap();
    assert_eq!(retry.needed_blobs, 0);
    let exported = root.join("historical");
    repo.materialize(&Revision::Commit(original), &exported)
        .unwrap();
    assert_eq!(fs::read(exported.join("edit")).unwrap(), old);
    assert_eq!(fs::read(exported.join("stable")).unwrap(), retained);
    repo.verify(true).unwrap();
}

#[cfg(unix)]
#[test]
fn pack_readers_refuse_linked_donor_even_when_target_is_valid() {
    let t = tempfile::tempdir().unwrap();
    let pool = LoosePool::open(t.path()).unwrap();
    let id = pool.put_blob(b"verified".as_slice(), 8).unwrap();
    let regular = t.path().join("regular.pack");
    BlobPack::write(&pool, vec![id], &regular).unwrap();
    let link = t.path().join("linked.pack");
    std::os::unix::fs::symlink(&regular, &link).unwrap();
    assert!(BlobPack::open(&link).is_err());
    assert!(BlobPack::recover_index(&link).is_err());
}

#[test]
fn compact_pack_uses_exact_mixed_frames_and_repairs_only_verified_blobs() {
    use ravel::{
        blob_pack::PackEncoding, format::Identity, repository::Repository, selector::Revision,
    };
    use std::process::Command;
    let t = tempfile::tempdir().unwrap();
    let source = t.path().join("source");
    let target = t.path().join("target");
    fs::create_dir(&source).unwrap();
    fs::create_dir(&target).unwrap();
    let repo = Repository::initialize(&source).unwrap();
    let dest = Repository::initialize(&target).unwrap();
    let small = b"keep this small record raw";
    let large = vec![31u8; 1 << 20];
    let a = repo
        .pool()
        .put_blob(small.as_slice(), small.len() as u64)
        .unwrap();
    let b = repo
        .pool()
        .put_blob(large.as_slice(), large.len() as u64)
        .unwrap();
    fs::write(source.join("a"), small).unwrap();
    fs::write(source.join("b"), &large).unwrap();
    repo.stage_files(vec!["a".parse().unwrap(), "b".parse().unwrap()])
        .unwrap();
    let main = "main".parse().unwrap();
    let commit = repo
        .commit_staged(
            &main,
            Identity {
                name: b"Fixture".to_vec(),
                email: b"fixture@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            b"two exact objects".to_vec(),
        )
        .unwrap();
    let exact = t.path().join("cold.pack");
    let out = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(&source)
        .args([
            "pack",
            "from-revision",
            &commit.to_string(),
            "--compact",
            "--into",
        ])
        .arg(&exact)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let mut pack = BlobPack::open(&exact).unwrap();
    assert_eq!(pack.encoding(), PackEncoding::Compact);
    assert_eq!(pack.len(), 2);
    pack.verify_all().unwrap();

    let raw = t.path().join("raw.pack");
    BlobPack::write(repo.pool(), vec![b, a], &raw).unwrap();
    assert_eq!(BlobPack::open(&raw).unwrap().encoding(), PackEncoding::Raw);
    assert!(fs::metadata(&exact).unwrap().len() * 8 < fs::metadata(&raw).unwrap().len());

    let duplicate = t.path().join("same-compact.pack");
    BlobPack::write_encoded(repo.pool(), vec![a, b], &duplicate, PackEncoding::Compact).unwrap();
    assert_eq!(fs::read(&exact).unwrap(), fs::read(duplicate).unwrap());
    let extract = t.path().join("extracted");
    let extract_blob = || {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .args(["pack", "extract"])
            .arg(&exact)
            .arg(b.to_string())
            .arg("--into")
            .arg(&extract)
            .output()
            .unwrap()
    };
    let e = extract_blob();
    assert!(e.status.success(), "{}", String::from_utf8_lossy(&e.stderr));
    assert_eq!(fs::read(&extract).unwrap(), large);
    assert!(!extract_blob().status.success());
    assert_eq!(fs::read(extract).unwrap(), large);

    let data = fs::read(&exact).unwrap();
    let footer = u64::from_le_bytes(data[data.len() - 8..].try_into().unwrap()) as usize;
    let second = u64::from_le_bytes(data[footer + 72..footer + 80].try_into().unwrap()) as usize;
    let frames = [12, second];
    assert_eq!(frames.iter().map(|n| data[n + 48]).sum::<u8>(), 1);
    let compressed = frames.into_iter().find(|n| data[n + 48] == 1).unwrap();

    let truncated = t.path().join("footer-lost.pack");
    fs::write(&truncated, &data[..footer]).unwrap();
    assert!(BlobPack::open(&truncated).is_err());
    let mut recovered = BlobPack::recover_index(&truncated).unwrap();
    let mut bytes = Vec::new();
    recovered.copy_blob(b, &mut bytes).unwrap();
    assert_eq!(bytes, large);
    bytes.clear();
    recovered.copy_blob(a, &mut bytes).unwrap();
    assert_eq!(bytes, small);

    let broken = t.path().join("payload-damaged.pack");
    let mut altered = data.clone();
    altered[compressed + 49] ^= 1;
    fs::write(&broken, &altered).unwrap();
    let mut corrupt = BlobPack::open(&broken).unwrap();
    assert!(corrupt.hydrate(dest.pool()).is_err());
    assert!(dest.pool().verify_blob(a).is_err());
    assert!(dest.pool().verify_blob(b).is_err());
    assert!(BlobPack::recover_index(&broken).is_err());

    recovered.hydrate(dest.pool()).unwrap();
    assert!(dest.branches().unwrap().is_empty());
    dest.pool().verify_blob(a).unwrap();
    dest.pool().verify_blob(b).unwrap();
    let hex = b.to_string();
    let local = source
        .join(".ravel/pool/objects")
        .join(&hex[..2])
        .join(&hex[2..]);
    fs::remove_file(local).unwrap();
    let dry_run =
        BlobPack::recover_revision(&repo, &Revision::Current, &[&truncated], true, true).unwrap();
    assert_eq!(dry_run.needed_blobs, 1);
    assert_eq!(dry_run.installed_blobs, 0);
    assert_eq!(dry_run.donor_bytes, large.len() as u64);
    let repaired =
        BlobPack::recover_revision(&repo, &Revision::Current, &[&truncated], true, false).unwrap();
    assert_eq!(repaired.installed_blobs, 1);
    assert_eq!(repo.read_branch(&main).unwrap(), Some(commit));
    repo.verify(true).unwrap();
}
