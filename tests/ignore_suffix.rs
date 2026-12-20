use ravel::{format::Identity, index::RecursiveAdd, repository::Repository, status::Change};
use std::fs;

#[test]
fn suffix_rules_apply_to_actual_untracked_discovery_and_recursive_add_only() {
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    let repo = Repository::initialize(root).unwrap();
    let write = |path: &str, bytes: &[u8]| {
        let at = root.join(path);
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        fs::write(at, bytes).unwrap();
    };
    write("pkg/tracked.log", b"original");
    repo.stage_files(vec!["pkg/tracked.log".parse().unwrap()])
        .unwrap();
    let branch = "main".parse().unwrap();
    repo.commit_staged(
        &branch,
        Identity {
            name: b"Fixture".to_vec(),
            email: b"fixture@example.test".to_vec(),
            seconds: 1,
            offset_minutes: 0,
        },
        b"track a file that later matches an ignore suffix".to_vec(),
    )
    .unwrap();
    for name in [
        "pkg/noisy.log",
        "pkg/kept.txt",
        "pkg/edit.bak",
        "top.bak",
        "vendor/transient.cache/object",
        "pkg/vendor/transient.cache/kept",
    ] {
        write(name, b"ordinary file");
    }
    write("pkg/tracked.log", b"changed");
    write(".ravelignore", b"*.log\n/*.bak\nvendor/*.cache/\n");
    let state = |rows: &[ravel::status::PathStatus], path| {
        rows.iter()
            .find(|row| row.path == path)
            .and_then(|row| row.working)
    };
    let plain = repo.workspace_status(true).unwrap();
    assert_eq!(state(&plain, "pkg/tracked.log"), Some(Change::Modified));
    assert_eq!(state(&plain, "pkg/noisy.log"), None);
    assert_eq!(state(&plain, "top.bak"), None);
    assert_eq!(state(&plain, "pkg/edit.bak"), Some(Change::Untracked));
    assert_eq!(
        state(&plain, "pkg/vendor/transient.cache/kept"),
        Some(Change::Untracked)
    );
    let ignored = repo.workspace_status_including_ignored().unwrap();
    assert_eq!(state(&ignored, "pkg/noisy.log"), Some(Change::Ignored));
    assert_eq!(
        state(&ignored, "vendor/transient.cache"),
        Some(Change::Ignored)
    );
    assert_eq!(state(&ignored, "vendor/transient.cache/object"), None);

    let selected = RecursiveAdd::Directories(vec!["pkg".parse().unwrap()]);
    let staged = repo.stage_recursive(selected).unwrap();
    assert!(
        staged
            .iter()
            .any(|row| row.path.as_str() == "pkg/tracked.log")
    );
    assert!(staged.iter().any(|row| row.path.as_str() == "pkg/kept.txt"));
    assert!(
        !staged
            .iter()
            .any(|row| row.path.as_str() == "pkg/noisy.log")
    );
    let explicit = repo
        .stage_files(vec!["pkg/noisy.log".parse().unwrap()])
        .unwrap();
    assert_eq!(explicit[0].path.as_str(), "pkg/noisy.log");
}
