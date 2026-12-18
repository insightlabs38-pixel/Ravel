use ravel::{repository::Repository, status::Change};
use std::fs;

#[test]
fn status_distinguishes_staged_working_and_untracked_state() {
    let dir = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(dir.path()).unwrap();
    let main = "main".parse().unwrap();
    fs::write(dir.path().join("staged"), b"before").unwrap();
    repo.stage_files(vec!["staged".parse().unwrap()]).unwrap();
    fs::write(dir.path().join("staged"), b"after").unwrap();
    fs::write(dir.path().join("stray"), b"untracked").unwrap();
    let rows = repo.status(&main, true).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(
        (&rows[0].path[..], rows[0].staged, rows[0].working),
        ("staged", Some(Change::Added), Some(Change::Modified))
    );
    assert_eq!(
        (&rows[1].path[..], rows[1].staged, rows[1].working),
        ("stray", None, Some(Change::Untracked))
    );
    assert_eq!(repo.status(&main, false).unwrap().len(), 1);
    fs::remove_file(dir.path().join("staged")).unwrap();
    assert_eq!(
        repo.status(&main, false).unwrap()[0].working,
        Some(Change::Deleted)
    );
}

#[cfg(unix)]
#[test]
fn status_does_not_follow_a_replacement_of_a_staged_ancestor() {
    let dir = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let repo = Repository::initialize(dir.path()).unwrap();
    let main = "main".parse().unwrap();
    let sub = dir.path().join("sub");
    fs::create_dir(&sub).unwrap();
    fs::write(sub.join("file"), b"x").unwrap();
    repo.stage_files(vec!["sub/file".parse().unwrap()]).unwrap();
    fs::remove_file(sub.join("file")).unwrap();
    fs::remove_dir(&sub).unwrap();
    std::os::unix::fs::symlink(elsewhere.path(), sub).unwrap();
    let entries = repo.status(&main, false).unwrap();
    assert_eq!(entries[0].working, Some(Change::TypeChanged));
}
