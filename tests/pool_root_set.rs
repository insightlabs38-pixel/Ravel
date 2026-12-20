use ravel::{format::Identity, object::ObjectId, repository::Repository, shared_pool::SharedPool};
use serde_json::Value;
use std::{fs, io::ErrorKind, path::Path, process::Command};

fn call(root: &Path, pool: &Path, more: &[&str], ok: bool) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .args(["--json", "--at"])
        .arg(root)
        .args(["pool", "audit"])
        .arg(pool)
        .args(more)
        .output()
        .unwrap();
    assert_eq!(
        output.status.success(),
        ok,
        "{more:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    if ok {
        serde_json::from_slice(&output.stdout).unwrap()
    } else {
        assert!(output.stdout.is_empty());
        Value::Null
    }
}

#[test]
fn a_frozen_root_set_receipt_pins_typed_membership_not_counts_or_filesystem_bytes() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let pool_path = root.join("pool");
    let pool = SharedPool::initialize(&pool_path).unwrap();
    let main = "main".parse().unwrap();
    let author = Identity {
        name: b"Fixture".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    for name in ["first", "second"] {
        let at = root.join(name);
        fs::create_dir(&at).unwrap();
        let repo = Repository::initialize_shared(&at, &pool).unwrap();
        fs::write(at.join("published"), name.as_bytes()).unwrap();
        repo.stage_files(vec!["published".parse().unwrap()])
            .unwrap();
        repo.commit_staged(&main, author.clone(), b"published".to_vec())
            .unwrap();
    }
    let a = Repository::open(&root.join("first")).unwrap();
    let source = a.info().root.join("stage");
    fs::write(&source, b"first staged payload").unwrap();
    a.stage_files(vec!["stage".parse().unwrap()]).unwrap();
    assert!(call(root, &pool_path, &[], true)["audit"]["frozen_root_capture"].is_null());
    call(
        root,
        &pool_path,
        &["--expect-root-set", &"00".repeat(32)],
        false,
    );
    let initial = call(root, &pool_path, &["--freeze-roots", "--deep"], true);
    let pin = initial["audit"]["frozen_root_capture"]["root_set"]
        .as_str()
        .unwrap();
    let count = initial["audit"]["frozen_root_capture"]["typed_roots"].clone();
    for args in [
        vec!["--freeze-roots", "--expect-root-set", pin],
        vec![
            "--deep",
            "--freeze-roots",
            "--expect-root-set",
            pin,
            "--top-unseen",
            "8",
        ],
    ] {
        let result = call(root, &pool_path, &args, true);
        assert_eq!(result["audit"]["frozen_root_capture"]["root_set"], pin);
    }
    fs::write(a.info().root.join("unstaged"), b"not observed in roots").unwrap();
    assert_eq!(
        call(
            root,
            &pool_path,
            &["--freeze-roots", "--expect-root-set", pin],
            true
        )["audit"]["frozen_root_capture"]["root_set"],
        pin
    );

    fs::write(&source, b"second staged payload").unwrap();
    a.stage_files(vec!["stage".parse().unwrap()]).unwrap();
    let updated = call(root, &pool_path, &["--freeze-roots", "--deep"], true);
    assert_eq!(
        updated["audit"]["frozen_root_capture"]["typed_roots"],
        count
    );
    assert_ne!(updated["audit"]["frozen_root_capture"]["root_set"], pin);
    assert_eq!(
        pool.audit_frozen_roots_at(true, pin.parse::<ObjectId>().unwrap())
            .unwrap_err()
            .kind(),
        ErrorKind::WouldBlock
    );
    call(
        root,
        &pool_path,
        &["--freeze-roots", "--expect-root-set", pin],
        false,
    );
    assert_eq!(fs::read(&source).unwrap(), b"second staged payload");
}
