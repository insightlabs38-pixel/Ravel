#![cfg(any(target_os = "linux", target_os = "macos", windows))]

use ravel::{format::Identity, repository::Repository};
use std::{fs, path::Path, process::Command};

fn ravel(at: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(at)
        .arg("--json")
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn checked_restore_recreates_only_the_missing_committed_file_and_directory_links() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("assets")).unwrap();
    fs::write(root.join("assets/note.txt"), b"expected working note").unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("assets/note.txt", root.join("note-link")).unwrap();
        std::os::unix::fs::symlink("assets", root.join("folder-link")).unwrap();
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::{symlink_dir, symlink_file};
        if let Err(err) = symlink_file("assets\\note.txt", root.join("note-link"))
            .and_then(|()| symlink_dir("assets", root.join("folder-link")))
        {
            if err.raw_os_error() == Some(1314)
                && std::env::var_os("RAVEL_REQUIRE_WINDOWS_LINKS").is_none()
            {
                return;
            }
            panic!(
                "native mandatory restore fixture requires real file and directory links: {err}"
            );
        }
    }
    let repo = Repository::initialize(root).unwrap();
    let main = "main".parse().unwrap();
    let who = Identity {
        name: b"Fixture".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    repo.stage_files_and_links(
        ["note-link", "folder-link", "assets/note.txt"]
            .map(|p| p.parse().unwrap())
            .to_vec(),
    )
    .unwrap();
    let head = repo
        .commit_staged(&main, who, b"exact checked links".to_vec())
        .unwrap();
    let leaf = root.join("note-link");
    let folder = root.join("folder-link");
    fs::remove_file(&leaf).unwrap();
    #[cfg(unix)]
    fs::remove_file(&folder).unwrap();
    #[cfg(windows)]
    fs::remove_dir(&folder).unwrap();

    // With no staged edit, the index view selects the exact committed link.
    let index = ravel(root, &["restore", "note-link", "--from-index"]);
    assert!(index.status.success(), "{index:?}");
    assert_eq!(fs::read(&leaf).unwrap(), b"expected working note");
    fs::remove_file(&leaf).unwrap();
    // Same bytes at the destination are still a user-owned ordinary file.
    fs::write(&leaf, b"assets/note.txt").unwrap();
    let occupied = ravel(root, &["restore", "note-link"]);
    assert!(!occupied.status.success() && leaf.is_file(), "{occupied:?}");
    assert_eq!(fs::read(&leaf).unwrap(), b"assets/note.txt");
    fs::remove_file(&leaf).unwrap();

    let old = root.join("assets");
    let shifted = root.join("assets-held");
    fs::rename(&old, &shifted).unwrap();
    let unexpected_case = root.join("Assets");
    fs::rename(&shifted, &unexpected_case).unwrap();
    let mismatched = ravel(root, &["restore", "note-link"]);
    assert!(
        !mismatched.status.success() && !leaf.exists(),
        "{mismatched:?}"
    );
    fs::rename(&unexpected_case, &shifted).unwrap();
    fs::rename(&shifted, &old).unwrap();

    fs::write(old.join("not-in-the-commit"), b"keep").unwrap();
    let dir = ravel(root, &["restore", "folder-link"]);
    assert!(!dir.status.success() && !folder.exists(), "{dir:?}");
    assert_eq!(fs::read(old.join("not-in-the-commit")).unwrap(), b"keep");
    fs::remove_file(old.join("not-in-the-commit")).unwrap();
    let pinned = head.to_string();
    for args in [
        vec!["restore", "note-link", "--revision", &pinned],
        vec!["restore", "folder-link", "--from", "main"],
    ] {
        let restored = ravel(root, &args);
        assert!(restored.status.success(), "{restored:?}");
    }
    assert!(fs::symlink_metadata(&leaf).unwrap().is_symlink());
    assert!(fs::symlink_metadata(&folder).unwrap().is_symlink());
    assert_eq!(fs::read(&leaf).unwrap(), b"expected working note");
    assert_eq!(
        fs::read(folder.join("note.txt")).unwrap(),
        b"expected working note"
    );
    assert_eq!(repo.read_branch(&main).unwrap(), Some(head));
    assert!(repo.staged_entries().unwrap().is_empty());
    assert!(repo.workspace_status(false).unwrap().is_empty());
    fs::write(root.join("other.txt"), b"next staged target").unwrap();
    fs::remove_file(&leaf).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("other.txt", &leaf).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_file("other.txt", &leaf).unwrap();
    repo.stage_files_and_links(
        ["note-link", "other.txt"]
            .map(|path| path.parse().unwrap())
            .to_vec(),
    )
    .unwrap();
    let expected = repo.staged_entries().unwrap();
    fs::remove_file(&leaf).unwrap();
    let staged = ravel(root, &["restore", "note-link", "--from-index"]);
    assert!(staged.status.success(), "{staged:?}");
    assert_eq!(fs::read_link(&leaf).unwrap(), Path::new("other.txt"));
    assert_eq!(fs::read(&leaf).unwrap(), b"next staged target");
    assert_eq!(repo.staged_entries().unwrap(), expected);
    assert_eq!(repo.read_branch(&main).unwrap(), Some(head));
    repo.stage_removals(&main, vec!["note-link".parse().unwrap()])
        .unwrap();
    fs::remove_file(&leaf).unwrap();
    let removed = ravel(root, &["restore", "note-link", "--from-index"]);
    assert!(
        !removed.status.success() && leaf.symlink_metadata().is_err(),
        "{removed:?}"
    );
    // An existing directory link must see newly staged children, not
    // only the committed inventory.
    #[cfg(unix)]
    fs::remove_file(&folder).unwrap();
    #[cfg(windows)]
    fs::remove_dir(&folder).unwrap();
    fs::write(old.join("new-child"), b"new staged child").unwrap();
    repo.stage_files(vec!["assets/new-child".parse().unwrap()])
        .unwrap();
    let wrong_source = ravel(root, &["restore", "folder-link", "--revision", &pinned]);
    assert!(!wrong_source.status.success() && folder.symlink_metadata().is_err());
    let exact = ravel(root, &["restore", "folder-link", "--from-index"]);
    assert!(exact.status.success(), "{exact:?}");
    assert_eq!(
        fs::read(folder.join("new-child")).unwrap(),
        b"new staged child"
    );

    let historical = ravel(root, &["restore", "note-link", "--revision", &pinned]);
    assert!(historical.status.success(), "{historical:?}");
    assert_eq!(fs::read(&leaf).unwrap(), b"expected working note");
    assert_eq!(repo.read_branch(&main).unwrap(), Some(head));
    repo.verify(true).unwrap();
}
