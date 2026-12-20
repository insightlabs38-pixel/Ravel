use ravel::{
    format::Identity, pool::LoosePool, repository::Repository, selector::Revision,
    shared_pool::SharedPool,
};
use std::{
    fs, io,
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};

#[test]
fn guarded_pool_cut_child() {
    let Some(at) = std::env::var_os("RAVEL_TEST_GUARDED_REPOSITORY") else {
        return;
    };
    let at = Path::new(&at);
    let repository = Repository::open(at).unwrap();
    repository.inspect_revision(&Revision::Current).unwrap();
    fs::write(at.join("hold-ready"), []).unwrap();
    std::thread::sleep(Duration::from_secs(20));
    drop(repository);
}

#[test]
fn native_repository_owns_the_guard_through_its_pool_and_after_initializer_drop() {
    let temp = tempfile::tempdir().unwrap();
    let at = temp.path();
    let pool_path = at.join("pool");
    let repo_path = at.join("member");
    fs::create_dir(&repo_path).unwrap();
    let pool = SharedPool::initialize_guarded(&pool_path).unwrap();
    let id = pool.id();
    assert_eq!(
        fs::read(pool_path.join("READY")).unwrap(),
        b"RAVEL-SHARED-POOL 4\n"
    );
    let repository = Repository::initialize_shared(&repo_path, &pool).unwrap();
    let source = repo_path.join("file");
    fs::write(&source, b"exact bytes").unwrap();
    repository
        .stage_files(vec!["file".parse().unwrap()])
        .unwrap();
    let who = Identity {
        name: b"A".to_vec(),
        email: b"a@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let commit = repository
        .commit_staged(&"main".parse().unwrap(), who, b"guarded record".to_vec())
        .unwrap();
    drop(pool);
    assert_eq!(
        SharedPool::check_maintenance_idle(&pool_path, id)
            .unwrap_err()
            .kind(),
        io::ErrorKind::WouldBlock
    );
    assert!(LoosePool::open(&pool_path).is_err());
    drop(repository);
    SharedPool::check_maintenance_idle(&pool_path, id).unwrap();

    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "guarded_pool_cut_child"])
        .env("RAVEL_TEST_GUARDED_REPOSITORY", &repo_path)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    for _ in 0..150 {
        if repo_path.join("hold-ready").is_file() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let ready = repo_path.join("hold-ready").is_file();
    let blocked = SharedPool::check_maintenance_idle(&pool_path, id);
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(ready);
    assert_eq!(blocked.unwrap_err().kind(), io::ErrorKind::WouldBlock);
    SharedPool::check_maintenance_idle(&pool_path, id).unwrap();
    let reopened = Repository::open(&repo_path).unwrap();
    assert_eq!(
        reopened.inspect_revision(&Revision::Current).unwrap().id,
        commit
    );
    assert_eq!(fs::read(source).unwrap(), b"exact bytes");
}

#[test]
fn compatibility_preflight_refuses_unfenced_or_mismatched_pool() {
    let temp = tempfile::tempdir().unwrap();
    let old = temp.path().join("ordinary");
    let pool = SharedPool::initialize(&old).unwrap();
    assert!(SharedPool::check_maintenance_idle(&old, pool.id()).is_err());
    let guarded = temp.path().join("guarded");
    let pool = SharedPool::initialize_guarded(&guarded).unwrap();
    let id = pool.id();
    drop(pool);
    assert!(SharedPool::check_maintenance_idle(&guarded, uuid::Uuid::new_v4()).is_err());
    SharedPool::check_maintenance_idle(&guarded, id).unwrap();
}

#[test]
fn guarded_checkpoint_recovers_offline_with_its_lease_and_exact_roots() {
    let tmp = tempfile::tempdir().unwrap();
    let at = tmp.path();
    let source = at.join("source");
    let pool = SharedPool::initialize_guarded(&source).unwrap();
    let id = pool.id();
    let work = at.join("work");
    fs::create_dir(&work).unwrap();
    let repo = Repository::initialize_shared(&work, &pool).unwrap();
    fs::write(work.join("content"), b"exact checkpoint").unwrap();
    repo.stage_files(vec!["content".parse().unwrap()]).unwrap();
    let author = Identity {
        name: b"A".to_vec(),
        email: b"a@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let tip = repo
        .commit_staged(&"main".parse().unwrap(), author, b"checkpoint".to_vec())
        .unwrap();
    drop(repo);
    let observed = pool.audit_frozen_roots(true).unwrap();
    let root_set = observed
        .frozen_root_capture
        .unwrap()
        .root_set
        .parse()
        .unwrap();
    let archive = at.join("archive");
    let image = pool.checkpoint_retained(&archive, root_set).unwrap();
    drop(pool);
    fs::rename(&source, at.join("offline")).unwrap();
    let replacement = at.join("replacement");
    let report = SharedPool::recover_retained_checkpoint_guarded(
        &archive,
        &replacement,
        image.checkpoint.parse().unwrap(),
        None,
    )
    .unwrap();
    assert_eq!(report.installed_pool_format, Some(4));
    SharedPool::check_maintenance_idle(&replacement, id).unwrap();
    Repository::rebind_shared_pool(&work, &replacement, id).unwrap();
    let reopened = Repository::open(&work).unwrap();
    assert_eq!(
        reopened.inspect_revision(&Revision::Current).unwrap().id,
        tip
    );
    assert_eq!(
        SharedPool::check_maintenance_idle(&replacement, id)
            .unwrap_err()
            .kind(),
        io::ErrorKind::WouldBlock
    );
    drop(reopened);
    SharedPool::check_maintenance_idle(&replacement, id).unwrap();
}

#[test]
fn fenced_inventory_requires_exact_roots_and_retains_unseen_bytes() {
    let temp = tempfile::tempdir().unwrap();
    let at = temp.path();
    let pool_path = at.join("guarded");
    let work = at.join("work");
    fs::create_dir(&work).unwrap();
    let pool = SharedPool::initialize_guarded(&pool_path).unwrap();
    let id = pool.id();
    let repo = Repository::initialize_shared(&work, &pool).unwrap();
    fs::write(
        work.join("tracked"),
        b"retained only by exact branch history",
    )
    .unwrap();
    repo.stage_files(vec!["tracked".parse().unwrap()]).unwrap();
    let who = Identity {
        name: b"A".to_vec(),
        email: b"a@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let main = "main".parse().unwrap();
    let tip = repo
        .commit_staged(&main, who.clone(), b"retained".to_vec())
        .unwrap();
    let bytes: &[u8] = b"not in any reference or staged root";
    let old = repo.pool().put_blob(bytes, bytes.len() as u64).unwrap();
    let summary = pool.audit_frozen_roots(true).unwrap();
    let exact = summary
        .frozen_root_capture
        .unwrap()
        .root_set
        .parse()
        .unwrap();
    let busy = SharedPool::audit_guarded(&pool_path, id, exact, 8).unwrap_err();
    assert_eq!(busy.kind(), io::ErrorKind::WouldBlock);
    drop(repo);
    drop(pool);
    assert!(SharedPool::audit_guarded(&pool_path, id, exact, 65).is_err());
    let stale = SharedPool::audit_guarded(&pool_path, id, ravel::object::blob_id(b"unrelated"), 8)
        .unwrap_err();
    assert_eq!(stale.kind(), io::ErrorKind::WouldBlock);
    let inventory = SharedPool::audit_guarded(&pool_path, id, exact, 8).unwrap();
    let candidates = inventory.largest_unseen_loose_files.unwrap();
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].object, old.to_string());
    SharedPool::check_maintenance_idle(&pool_path, id).unwrap();
    let reopened = Repository::open(&work).unwrap();
    assert_eq!(
        reopened.inspect_revision(&Revision::Current).unwrap().id,
        tip
    );
    reopened.pool().verify_blob(old).unwrap();
    fs::write(work.join("tracked"), b"new root").unwrap();
    reopened
        .stage_files(vec!["tracked".parse().unwrap()])
        .unwrap();
    reopened
        .commit_staged(&main, who, b"change roots".to_vec())
        .unwrap();
    drop(reopened);
    assert_eq!(
        SharedPool::audit_guarded(&pool_path, id, exact, 0)
            .unwrap_err()
            .kind(),
        io::ErrorKind::WouldBlock
    );
}

#[test]
fn fenced_multi_member_capture_excludes_only_unpublished_unpinned_content() {
    use ravel::project::{ComponentSpec, Project};
    use std::collections::BTreeMap;
    let tmp = tempfile::tempdir().unwrap();
    let at = tmp.path();
    let path = at.join("bank");
    let pool = SharedPool::initialize_guarded(&path).unwrap();
    let id = pool.id();
    let p = at.join("project");
    fs::create_dir(&p).unwrap();
    let project = Project::initialize(&p, "guarded-project").unwrap();
    let branch = "main".parse().unwrap();
    let author = Identity {
        name: b"A".to_vec(),
        email: b"a@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let mut repos = Vec::new();
    for name in ["app", "library", "support"] {
        let root = at.join(name);
        fs::create_dir(&root).unwrap();
        let repo = Repository::initialize_shared(&root, &pool).unwrap();
        fs::write(root.join("shared"), b"identical input payload").unwrap();
        fs::write(root.join("local"), name).unwrap();
        repo.stage_files(vec!["shared".parse().unwrap(), "local".parse().unwrap()])
            .unwrap();
        repo.commit_staged(&branch, author.clone(), name.as_bytes().to_vec())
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
        repos.push(repo);
    }
    let prepared = project
        .prepare_snapshot(&branch, None, &BTreeMap::new())
        .unwrap();
    let head = project.resume_snapshot(prepared.operation).unwrap().id;
    fs::write(
        repos[1].info().root.join("staged"),
        b"kept from stage, not Commit",
    )
    .unwrap();
    repos[1]
        .stage_files(vec!["staged".parse().unwrap()])
        .unwrap();
    let staged = ravel::object::blob_id(b"kept from stage, not Commit");
    let bytes: &[u8] = b"never published into a root";
    let orphan = repos[2].pool().put_blob(bytes, bytes.len() as u64).unwrap();
    let frozen = pool.audit_frozen_roots(true).unwrap();
    let f = frozen.frozen_root_capture.unwrap();
    let root_set = f.root_set.parse().unwrap();
    drop(repos);
    drop(pool);
    let inventory = SharedPool::audit_guarded(&path, id, root_set, 16).unwrap();
    assert_eq!(inventory.observed, 3);
    assert_eq!(inventory.frozen_root_capture.unwrap().root_set, f.root_set);
    let unseen = inventory.largest_unseen_loose_files.unwrap();
    assert_eq!(unseen.len(), 1);
    assert_eq!(unseen[0].object, orphan.to_string());
    assert_eq!(project.snapshot_ref(&branch).unwrap(), Some(head));
    let reopened = Repository::open(&at.join("library")).unwrap();
    reopened.pool().verify_blob(staged).unwrap();
    reopened.pool().verify_blob(orphan).unwrap();
}

#[test]
fn guarded_pack_census_distinguishes_no_active_route_from_remaining_legacy_locators() {
    use ravel::{blob_pack::BlobPack, object::blob_id};
    let temp = tempfile::tempdir().unwrap();
    let at = temp.path();
    let bank = at.join("bank");
    let work = at.join("member");
    fs::create_dir(&work).unwrap();
    let pool = SharedPool::initialize_guarded(&bank).unwrap();
    let id = pool.id();
    let repo = Repository::initialize_shared(&work, &pool).unwrap();
    let mut ids = Vec::new();
    let mut packs = Vec::new();
    for (name, body) in [("a", &b"payload A"[..]), ("b", &b"payload B"[..])] {
        fs::write(work.join(name), body).unwrap();
        repo.stage_files(vec![name.parse().unwrap()]).unwrap();
        let object = blob_id(body);
        let donor = at.join(format!("{name}.pack"));
        BlobPack::write(repo.pool(), vec![object], &donor).unwrap();
        let pack = repo.pool().attach_blob_pack(&donor).unwrap().pack;
        let physical = bank.join("packs").join(format!("{pack}.pack"));
        packs.push((pack, fs::metadata(&physical).unwrap().len()));
        ids.push(object);
    }
    let branch = "main".parse().unwrap();
    repo.commit_staged(
        &branch,
        Identity {
            name: b"A".to_vec(),
            email: b"a@example.test".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        },
        b"two retained payloads".to_vec(),
    )
    .unwrap();
    let repack = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .current_dir(&work)
        .args([
            "--json",
            "pack",
            "repack",
            "--from",
            &packs[0].0,
            "--from",
            &packs[1].0,
        ])
        .output()
        .unwrap();
    assert!(repack.status.success(), "{repack:?}");
    let data: serde_json::Value = serde_json::from_slice(&repack.stdout).unwrap();
    let selected = data["repacking"]["target"].as_str().unwrap().to_owned();
    let before = pool.audit_frozen_roots(true).unwrap();
    assert!(
        before
            .packed
            .unwrap()
            .physical
            .inactive_pack_routes
            .is_none()
    );
    let expected = before
        .frozen_root_capture
        .unwrap()
        .root_set
        .parse()
        .unwrap();
    drop(repo);
    drop(pool);
    let inventory = SharedPool::audit_guarded(&bank, id, expected, 0)
        .unwrap()
        .packed
        .unwrap()
        .physical;
    assert_eq!(inventory.committed_files, 3);
    let inactive = inventory.inactive_pack_routes.unwrap();
    assert_eq!(inactive.whole_packs, 2);
    assert_eq!(
        inactive.file_bytes,
        packs.iter().map(|pack| pack.1).sum::<u64>()
    );
    assert_eq!(inactive.legacy_locators, 2);
    for (pack, _) in packs {
        assert!(
            inactive
                .largest
                .iter()
                .any(|candidate| candidate.id == pack && candidate.legacy_locators == 1)
        );
        assert!(bank.join("packs").join(format!("{pack}.pack")).is_file());
    }
    assert!(
        !inactive
            .largest
            .iter()
            .any(|candidate| candidate.id == selected)
    );
    let human = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .current_dir(&work)
        .args(["pool", "maintenance-plan"])
        .arg(&bank)
        .args([
            "--expect-pool",
            &id.to_string(),
            "--expect-root-set",
            &expected.to_string(),
        ])
        .output()
        .unwrap();
    assert!(human.status.success(), "{human:?}");
    let human = String::from_utf8(human.stdout).unwrap();
    assert!(human.contains("Packs with no active routes: 2"));
    assert!(human.contains("2 legacy locators"));
    assert!(human.contains("No files removed"));
    let repo = Repository::open(&work).unwrap();
    for object in ids {
        repo.pool().verify_blob(object).unwrap();
    }
}

#[test]
fn guarded_maintenance_captures_many_independent_member_roots_without_writer_reservations() {
    const N: usize = 64;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let bank = root.join("bank");
    let pool = SharedPool::initialize_guarded(&bank).unwrap();
    let id = pool.id();
    let who = Identity {
        name: b"Fixture".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    for n in 0..N {
        let work = root.join(format!("owner-{n}"));
        fs::create_dir(&work).unwrap();
        let repo = Repository::initialize_shared(&work, &pool).unwrap();
        fs::write(work.join("file"), format!("independent payload {n}")).unwrap();
        repo.stage_files(vec!["file".parse().unwrap()]).unwrap();
        repo.commit_staged(
            &"main".parse().unwrap(),
            who.clone(),
            b"independent".to_vec(),
        )
        .unwrap();
        if n == N - 1 {
            fs::write(work.join("stage"), b"leave staged").unwrap();
            repo.stage_files(vec!["stage".parse().unwrap()]).unwrap();
        }
    }
    // The advisory freeze still reserves every participating database and
    // retains its old bound. The compatible exclusive reader does not.
    assert!(pool.audit_frozen_roots(true).is_err());
    assert_eq!(
        SharedPool::inspect_guarded(&bank, id, None, 0)
            .unwrap_err()
            .kind(),
        io::ErrorKind::WouldBlock
    );
    drop(pool);
    let capture = SharedPool::inspect_guarded(&bank, id, None, 0).unwrap();
    assert_eq!(capture.registered, N);
    assert_eq!(capture.observed, N);
    assert_eq!(capture.retained_objects_observed, N * 3 + 1);
    let roots = capture.frozen_root_capture.unwrap();
    assert_eq!(roots.typed_roots, N + 1);
    assert_eq!(roots.writer_reservation_us, 0);
    let verified =
        SharedPool::audit_guarded(&bank, id, roots.root_set.parse().unwrap(), 0).unwrap();
    assert_eq!(
        verified.frozen_root_capture.unwrap().root_set,
        roots.root_set
    );
    let missing = root.join(format!("owner-{}", N - 1));
    fs::rename(&missing, root.join("offline")).unwrap();
    assert!(SharedPool::audit_guarded(&bank, id, roots.root_set.parse().unwrap(), 0).is_err());
    fs::rename(root.join("offline"), &missing).unwrap();

    let root_set = roots.root_set.parse().unwrap();
    let tip = Repository::open(&missing)
        .unwrap()
        .read_branch(&"main".parse().unwrap())
        .unwrap()
        .unwrap();
    let image = root.join("image");
    let checkpoint = SharedPool::checkpoint_guarded_source(
        &bank,
        id,
        &image,
        root_set,
        ravel::shared_pool::PoolCheckpointOptions {
            packed: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(checkpoint.repositories, N);
    assert_eq!(checkpoint.objects, N * 3 + 1);
    assert!(checkpoint.packed);
    let expected = checkpoint.checkpoint.parse().unwrap();
    let projected =
        SharedPool::check_guarded_recovery_source(&bank, id, &image, expected, None).unwrap();
    assert!(projected.exact_root_set);
    let recovered = root.join("recovered");
    assert!(
        SharedPool::recover_retained_checkpoint_guarded(&image, &recovered, expected, None)
            .is_err()
    );
    assert!(!recovered.exists());
    fs::rename(&bank, root.join("bank-offline")).unwrap();
    let restored =
        SharedPool::recover_retained_checkpoint_guarded_packed(&image, &recovered, expected, None)
            .unwrap();
    assert_eq!(restored.checkpoint, checkpoint.checkpoint);
    assert_eq!(restored.installed_pool_format, Some(4));
    assert!(restored.reused_image_blob_pack);
    let staged = ravel::object::blob_id(b"leave staged").to_string();
    assert!(
        !recovered
            .join("objects")
            .join(&staged[..2])
            .join(&staged[2..])
            .exists()
    );
    for n in 0..N {
        Repository::rebind_shared_pool(&root.join(format!("owner-{n}")), &recovered, id).unwrap();
    }
    let restored_roots = SharedPool::audit_guarded(&recovered, id, root_set, 0).unwrap();
    assert_eq!(restored_roots.retained_objects_observed, N * 2);
    let packed_roots = restored_roots.packed.unwrap();
    assert_eq!(packed_roots.retained_packed_only_observed, N + 1);
    assert_eq!(packed_roots.distinct_retained_objects_observed, N * 3 + 1);
    let repo = Repository::open(&missing).unwrap();
    assert_eq!(
        repo.read_branch(&"main".parse().unwrap()).unwrap(),
        Some(tip)
    );
    let verify = repo.verify(true).unwrap();
    assert_eq!(verify.staged, 1);
    drop(repo);
    // A second physical relocation also preserves the packed guard path.
    let moved_again = root.join("moved-again");
    fs::rename(&recovered, &moved_again).unwrap();
    Repository::rebind_shared_pool(&missing, &moved_again, id).unwrap();
    let repo = Repository::open(&missing).unwrap();
    assert_eq!(
        repo.read_branch(&"main".parse().unwrap()).unwrap(),
        Some(tip)
    );
    assert_eq!(repo.verify(true).unwrap().staged, 1);
}

#[test]
fn guarded_packed_recovery_keeps_its_fence_above_the_automatic_metadata_group_threshold() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let bank = root.join("bank");
    let work = root.join("member");
    fs::create_dir(&work).unwrap();
    let pool = SharedPool::initialize_guarded(&bank).unwrap();
    let id = pool.id();
    let repo = Repository::initialize_shared(&work, &pool).unwrap();
    let mut paths = Vec::new();
    for n in 0..520 {
        let dirname = format!("directory-{n:03}");
        let filename = format!("leaf-{n:03}");
        fs::create_dir(work.join(&dirname)).unwrap();
        fs::write(work.join(&dirname).join(&filename), b"exact shared Blob").unwrap();
        paths.push(format!("{dirname}/{filename}").parse().unwrap());
    }
    repo.stage_files(paths).unwrap();
    let branch = "main".parse().unwrap();
    let tip = repo
        .commit_staged(
            &branch,
            Identity {
                name: b"Fixture".to_vec(),
                email: b"fixture@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            b"large unique metadata forest".to_vec(),
        )
        .unwrap();
    drop(repo);
    drop(pool);
    let roots = SharedPool::inspect_guarded(&bank, id, None, 0)
        .unwrap()
        .frozen_root_capture
        .unwrap()
        .root_set
        .parse()
        .unwrap();
    let image = root.join("image");
    let checked = SharedPool::checkpoint_guarded_source(
        &bank,
        id,
        &image,
        roots,
        ravel::shared_pool::PoolCheckpointOptions {
            packed: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(checked.grouped_metadata_records >= 512);
    let expected = checked.checkpoint.parse().unwrap();
    fs::rename(&bank, root.join("source-offline")).unwrap();
    let recovered = root.join("recovered");
    let installed =
        SharedPool::recover_retained_checkpoint_guarded_packed(&image, &recovered, expected, None)
            .unwrap();
    assert_eq!(installed.installed_pool_format, Some(4));
    assert!(installed.reused_image_blob_pack);
    assert!(!recovered.join("objects/metadata-v1.pack").exists());
    SharedPool::check_maintenance_idle(&recovered, id).unwrap();
    Repository::rebind_shared_pool(&work, &recovered, id).unwrap();
    let repo = Repository::open(&work).unwrap();
    assert_eq!(repo.read_branch(&branch).unwrap(), Some(tip));
    repo.verify(true).unwrap();
    drop(repo);
    assert_eq!(
        SharedPool::audit_guarded(&recovered, id, roots, 0)
            .unwrap()
            .packed
            .unwrap()
            .distinct_retained_objects_observed,
        checked.objects
    );

    // The explicit grouped guarded layout is a distinct reader floor, not
    // the unguarded compact format that ordinary recovery would install.
    let grouped = root.join("grouped-recovery");
    let with_groups = SharedPool::recover_retained_checkpoint_guarded_packed_with_metadata(
        &image, &grouped, expected, None, true,
    )
    .unwrap();
    assert_eq!(with_groups.installed_pool_format, Some(5));
    assert!(with_groups.reused_image_blob_pack);
    assert!(grouped.join("objects/metadata-v1.pack").is_file());
    SharedPool::check_maintenance_idle(&grouped, id).unwrap();
    fs::rename(&recovered, root.join("format4-offline")).unwrap();
    Repository::rebind_shared_pool(&work, &grouped, id).unwrap();
    let repo = Repository::open(&work).unwrap();
    assert_eq!(repo.read_branch(&branch).unwrap(), Some(tip));
    assert_eq!(
        SharedPool::inspect_guarded(&grouped, id, Some(roots), 0)
            .unwrap_err()
            .kind(),
        io::ErrorKind::WouldBlock,
    );
    repo.verify(true).unwrap();
    drop(repo);
    let proved = SharedPool::audit_guarded(&grouped, id, roots, 0).unwrap();
    assert_eq!(
        proved.packed.unwrap().distinct_retained_objects_observed,
        checked.objects
    );
    assert!(proved.grouped_metadata.is_some());
}
