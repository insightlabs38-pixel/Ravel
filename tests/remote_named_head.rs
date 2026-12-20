use ravel::local_remote::LocalRemote;
use serde_json::{Value, json};
use std::process::Command;

#[test]
fn filesystem_head_reads_only_the_named_ref_without_a_worktree_or_object() {
    let fixture = tempfile::tempdir().unwrap();
    let path = fixture.path().join("remote");
    let remote = LocalRemote::initialize(&path).unwrap();
    let state = path.join("data/.ravel/state.sqlite");
    {
        let connection = rusqlite::Connection::open(&state).unwrap();
        let id = [17u8; 32];
        // A ref-only fixture deliberately has no corresponding Commit body.
        connection
            .execute(
                "INSERT INTO refs VALUES ('branch','release/one',?1)",
                [&id[..]],
            )
            .unwrap();
        connection
            .execute_batch(
                "PRAGMA ignore_check_constraints=ON;
             INSERT INTO refs VALUES ('branch','broken',x'ff');",
            )
            .unwrap();
    }
    let before = std::fs::read(&state).unwrap();
    let cli = |json: bool, branch: &str| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ravel"));
        cmd.current_dir(fixture.path());
        if json {
            cmd.arg("--json");
        }
        cmd.args(["remote", "head"])
            .arg(&path)
            .args(["--branch", branch])
            .output()
            .unwrap()
    };
    let good = cli(true, "release/one");
    assert!(
        good.status.success(),
        "{}",
        String::from_utf8_lossy(&good.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&good.stdout).unwrap(),
        json!({"schema":1,"branch":"release/one","head":"11".repeat(32)})
    );
    let absent = cli(true, "unpublished");
    assert!(absent.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&absent.stdout).unwrap(),
        json!({"schema":1,"branch":"unpublished","head":null})
    );
    let human = cli(false, "unpublished");
    assert!(human.status.success());
    assert_eq!(
        String::from_utf8(human.stdout).unwrap(),
        "unpublished: (no remote branch)\n"
    );
    assert!(!cli(true, "broken").status.success());
    assert!(remote.branches().is_err());
    assert_eq!(std::fs::read(&state).unwrap(), before);
    assert!(!fixture.path().join(".ravel").exists());
}
