//! A prepared Project Snapshot proposal must stay inside the retained root
//! authority of its component repository until it publishes or aborts.
#![cfg(any(target_os = "linux", target_os = "macos", windows))]
use std::{fs, path::Path, process::Output};

fn ravel(args: &[&str], at: &Path) -> Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(at)
        .args(args)
        .output()
        .unwrap()
}

fn ok(output: Output) -> Output {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn field(output: Output, path: &str) -> String {
    let mut value: serde_json::Value = serde_json::from_slice(&ok(output).stdout).unwrap();
    for part in path.split('.') {
        value = value[part].take();
    }
    value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_owned)
}

#[test]
fn a_pending_workspace_proposal_survives_retained_pool_checkpoint_recovery() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let (pool, app, project) = (root.join("pool"), root.join("app"), root.join("project"));
    for dir in [&app, &project] {
        fs::create_dir(dir).unwrap();
    }
    let p = |path: &Path| path.to_str().unwrap().to_owned();
    let author = ["--author-name", "E", "--author-email", "e@example.test"];
    ok(ravel(&["pool", "init", &p(&pool)], root));
    let pool_id = field(
        ravel(&["--json", "pool", "status", &p(&pool)], root),
        "pool.id",
    );
    ok(ravel(&["init", "--pool", &p(&pool)], &app));
    fs::write(app.join("page"), "one\n").unwrap();
    ok(ravel(&["add", "page"], &app));
    ok(ravel(
        &[&["commit", "-m", "one"][..], &author].concat(),
        &app,
    ));
    ok(ravel(&["project", "init", "demo"], &project));
    ok(ravel(
        &[
            "project",
            "component",
            "add",
            "app",
            "--repo",
            &p(&app),
            "--mount",
            "app",
        ],
        &project,
    ));
    let op = field(
        ravel(&["--json", "project", "snapshot", "prepare"], &project),
        "intent.operation",
    );
    let base = field(
        ravel(&["--json", "project", "snapshot", "resume", &op], &project),
        "snapshot.id",
    );
    let review = root.join("review");
    ok(ravel(
        &[
            "project",
            "workspace",
            "provision",
            "review",
            "--from",
            &base,
            "--into",
            &p(&review),
        ],
        &project,
    ));
    fs::write(review.join("app/page"), "review edit\n").unwrap();
    ok(ravel(&["add", "page"], &review.join("app")));
    ok(ravel(
        &[&["commit", "-m", "review"][..], &author].concat(),
        &review.join("app"),
    ));
    let proposal = field(
        ravel(
            &[
                "--json",
                "project",
                "workspace",
                "propose",
                "review",
                "--expect",
                &base,
            ],
            &project,
        ),
        "intent.operation",
    );
    let pending_count = |operation: &str| -> usize {
        let db = rusqlite::Connection::open_with_flags(
            app.join(".ravel/state.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        db.query_row(
            "SELECT count(*) FROM project_pins WHERE operation=?1",
            [format!("pending:{operation}")],
            |row| row.get(0),
        )
        .unwrap()
    };
    assert_eq!(pending_count(&proposal), 1);
    // Optionally exercise a pre-fix reader: its existing project_pins scan
    // must also preserve the prepared commit in its exact pool checkpoint.
    let checkpoint_reader = |args: &[&str], at: &Path| {
        if let Some(old) = std::env::var_os("RAVEL_PRE_PENDING_PIN_BINARY") {
            std::process::Command::new(old)
                .arg("--at")
                .arg(at)
                .args(args)
                .output()
                .unwrap()
        } else {
            ravel(args, at)
        }
    };
    // Checkpoint exactly the retained closure, then recover it offline.
    let audit = checkpoint_reader(
        &[
            "--json",
            "pool",
            "audit",
            &p(&pool),
            "--deep",
            "--freeze-roots",
        ],
        root,
    );
    let root_set = field(audit, "audit");
    let root_set: serde_json::Value = serde_json::from_str(&root_set).unwrap();
    let root_set = root_set["frozen_root_capture"]["root_set"]
        .as_str()
        .unwrap()
        .to_owned();
    let image = root.join("image");
    ok(checkpoint_reader(
        &[
            "pool",
            "checkpoint",
            &p(&pool),
            "--expect-root-set",
            &root_set,
            "--into",
            &p(&image),
        ],
        root,
    ));
    let checkpoint = field(
        ravel(&["--json", "pool", "verify-checkpoint", &p(&image)], root),
        "checkpoint.checkpoint",
    );
    // The old generation is retained elsewhere; its bound path is absent.
    fs::rename(&pool, root.join("pool-retired")).unwrap();
    let recovered = root.join("pool-recovered");
    ok(ravel(
        &[
            "pool",
            "recover-checkpoint",
            &p(&image),
            "--expect-checkpoint",
            &checkpoint,
            "--into",
            &p(&recovered),
        ],
        root,
    ));
    ok(ravel(
        &["pool", "rebind", &p(&recovered), "--expect", &pool_id],
        &app,
    ));
    // The recovered generation still holds the pending proposal.
    ok(ravel(
        &["project", "snapshot", "resume", &proposal],
        &project,
    ));
    ok(ravel(
        &["project", "doctor", "--all-refs", "--deep"],
        &project,
    ));
    ok(ravel(&["verify", "--deep"], &app));
    assert_eq!(pending_count(&proposal), 0);
    let abandoned = field(
        ravel(&["--json", "project", "snapshot", "prepare"], &project),
        "intent.operation",
    );
    assert_eq!(pending_count(&abandoned), 1);
    ok(ravel(
        &["project", "snapshot", "abort", &abandoned],
        &project,
    ));
    assert_eq!(pending_count(&abandoned), 0);
    ok(ravel(
        &["project", "doctor", "--all-refs", "--deep"],
        &project,
    ));
}
