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
