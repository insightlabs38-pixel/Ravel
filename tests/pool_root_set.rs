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

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
#[test]
fn recovery_preflight_checks_current_typed_coverage_without_moving_the_source() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let source = root.join("source");
    let pool = SharedPool::initialize(&source).unwrap();
    let a = root.join("a");
    let b = root.join("b");
    for at in [&a, &b] {
        fs::create_dir(at).unwrap();
    }
    let first = Repository::initialize_shared(&a, &pool).unwrap();
    let second = Repository::initialize_shared(&b, &pool).unwrap();
    fs::write(a.join("left"), b"retained in first member").unwrap();
    fs::write(b.join("right"), b"retained in second member").unwrap();
    first.stage_files(vec!["left".parse().unwrap()]).unwrap();
    second.stage_files(vec!["right".parse().unwrap()]).unwrap();
    let observed = pool
        .audit_frozen_roots(true)
        .unwrap()
        .frozen_root_capture
        .unwrap();
    let image = root.join("checkpoint");
    let receipt = pool
        .checkpoint_retained_packed(&image, observed.root_set.parse().unwrap())
        .unwrap();
    let pin: ObjectId = receipt.checkpoint.parse().unwrap();
    let cli = |expected: &str, ok: bool| {
        let out = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .args(["--json", "pool", "check-recovery"])
            .arg(&source)
            .arg(&image)
            .args(["--expect-checkpoint", expected])
            .output()
            .unwrap();
        assert_eq!(
            out.status.success(),
            ok,
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        if ok {
            serde_json::from_slice::<Value>(&out.stdout).unwrap()["recovery_check"].clone()
        } else {
            assert!(out.stdout.is_empty());
            Value::Null
        }
    };
    cli(&"00".repeat(32), false);
    assert_eq!(cli(&receipt.checkpoint, true)["exact_root_set"], true);
    let unrelated = SharedPool::initialize(&root.join("unrelated")).unwrap();
    assert_eq!(
        unrelated
            .check_retained_recovery(&image, pin)
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidData
    );

    // Swapping staged data keeps the count but changes which bytes recovery requires.
    fs::write(b.join("right"), b"new payload absent from the image").unwrap();
    second.stage_files(vec!["right".parse().unwrap()]).unwrap();
    assert_eq!(
        pool.check_retained_recovery(&image, pin)
            .unwrap_err()
            .kind(),
        ErrorKind::NotFound
    );
    cli(&receipt.checkpoint, false);
    second.unstage(vec!["right".parse().unwrap()]).unwrap();
    let subset = cli(&receipt.checkpoint, true);
    assert_eq!(subset["exact_root_set"], false);
    assert_eq!(subset["observed_typed_roots"], 1);
    assert_eq!(subset["checkpoint"]["roots"], 2);
    assert_eq!(
        fs::read(b.join("right")).unwrap(),
        b"new payload absent from the image"
    );
    assert_eq!(Repository::open(&a).unwrap().info().pool_id, pool.id());
    assert_eq!(Repository::open(&b).unwrap().info().pool_id, pool.id());
    assert!(source.is_dir());

    let c = root.join("c");
    fs::create_dir(&c).unwrap();
    Repository::initialize_shared(&c, &pool).unwrap();
    let failure = pool.check_retained_recovery(&image, pin).unwrap_err();
    assert_eq!(failure.kind(), ErrorKind::WouldBlock);
    assert!(failure.to_string().contains("enrollment"));
}
