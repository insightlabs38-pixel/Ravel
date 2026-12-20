#![cfg(windows)]

use ravel::{format::Mode, repository::Repository};
use std::{fs, path::Path, process::Command};

fn git(at: &Path, args: &[&str]) -> String {
    let result = Command::new("git")
        .current_dir(at)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", at.join("absent-config"))
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout)
        .unwrap()
        .trim_end()
        .to_owned()
}

fn ravel(at: &Path, args: &[&str]) -> serde_json::Value {
    let result = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--json")
        .arg("--at")
        .arg(at)
        .args(args)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    serde_json::from_slice(&result.stdout).unwrap()
}

#[test]
fn windows_import_stage_and_git_export_preserve_logical_executability() {
    assert!(
        Command::new("git")
            .arg("--version")
            .status()
            .unwrap()
            .success()
    );
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let source = home.join("git-origin");
    fs::create_dir(&source).unwrap();
    git(
        &source,
        &["init", "--object-format=sha1", "--initial-branch=main"],
    );
    fs::write(source.join("build.sh"), b"echo original\n").unwrap();
    git(&source, &["add", "build.sh"]);
    git(&source, &["update-index", "--chmod=+x", "build.sh"]);
    git(&source, &["commit", "-m", "track POSIX executable"]);
    let original = git(&source, &["rev-parse", "HEAD"]);
    let native = home.join("native-windows");
    ravel(
        home,
        &[
            "git",
            "import",
            source.to_str().unwrap(),
            "--checkout",
            "--into",
            native.to_str().unwrap(),
        ],
    );
    assert_eq!(
        fs::read(native.join("build.sh")).unwrap(),
        b"echo original\n"
    );
    let loaded = ravel(&native, &["git", "map", &original]);
    assert!(loaded["native"].is_string());
    let repo = Repository::open(&native).unwrap();
    assert!(
        repo.status(&"main".parse().unwrap(), false)
            .unwrap()
            .is_empty()
    );
    fs::write(native.join("build.sh"), b"echo windows edit\n").unwrap();
    ravel(&native, &["add", "build.sh"]);
    assert_eq!(repo.staged_entries().unwrap()[0].mode, Mode::Executable);
    ravel(
        &native,
        &[
            "commit",
            "-m",
            "preserve logical mode",
            "--author-name",
            "Fixture",
            "--author-email",
            "fixture@example.test",
        ],
    );
    let replayed = home.join("git-returned");
    ravel(
        &native,
        &["git", "export", "--into", replayed.to_str().unwrap()],
    );
    assert_eq!(git(&replayed, &["rev-parse", "HEAD^"]), original);
    assert!(git(&replayed, &["ls-tree", "HEAD", "build.sh"]).starts_with("100755 blob "));
    assert_eq!(
        git(&replayed, &["show", "HEAD:build.sh"]),
        "echo windows edit"
    );
}

#[test]
fn windows_recursive_stage_keeps_modes_across_a_wide_independent_tree() {
    use ravel::{
        format::{Commit, Identity, MetadataObject, TreeEntry},
        object::blob_id,
    };
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let repo = Repository::initialize(home).unwrap();
    let old = b"same retained content\n";
    let old_blob = repo.pool().put_blob(&old[..], old.len() as u64).unwrap();
    let mut names = Vec::new();
    let mut group = Vec::new();
    fs::create_dir(home.join("source")).unwrap();
    for i in 0..192 {
        let name = format!("file-{i:03}");
        let mode = if i % 3 == 0 {
            Mode::Executable
        } else {
            Mode::File
        };
        fs::write(home.join("source").join(&name), b"changed on Windows\n").unwrap();
        group.push(TreeEntry {
            name: name.as_bytes().to_vec(),
            mode,
            child: old_blob,
        });
        names.push((format!("source/{name}"), mode));
    }
    let subtree = repo
        .pool()
        .put_metadata(&MetadataObject::Tree(group))
        .unwrap();
    let mut wide = Vec::new();
    for i in 0..32_768 {
        wide.push(TreeEntry {
            name: format!("other-{i:05}").into_bytes(),
            mode: Mode::File,
            child: old_blob,
        });
    }
    wide.push(TreeEntry {
        name: b"source".to_vec(),
        mode: Mode::Directory,
        child: subtree,
    });
    let root = repo
        .pool()
        .put_metadata(&MetadataObject::Tree(wide))
        .unwrap();
    let who = Identity {
        name: b"Fixture".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 0,
        offset_minutes: 0,
    };
    let before = repo
        .pool()
        .put_metadata(&MetadataObject::Commit(Commit {
            root,
            parents: Vec::new(),
            author: who.clone(),
            committer: who,
            message: b"portable width fixture".to_vec(),
            git_witness: None,
        }))
        .unwrap();
    let main = "main".parse().unwrap();
    assert_eq!(
        repo.compare_and_set_branch(&main, None, before).unwrap(),
        ravel::refs::RefUpdate::Applied
    );
    // Stage a prior row, then modify the same path again along with the
    // rest of the committed files and one entirely new path.
    ravel(home, &["add", "source/file-000"]);
    fs::write(home.join("source/file-000"), b"staged twice\n").unwrap();
    fs::write(home.join("source/new"), b"ordinary new file\n").unwrap();
    let receipt = ravel(home, &["add", "--recursive", "source"]);
    assert_eq!(receipt["staged"].as_array().unwrap().len(), 193);
    let actual = repo.staged_entries().unwrap();
    assert_eq!(actual.len(), 193);
    for (entry, (path, mode)) in actual.iter().zip(names) {
        assert_eq!(entry.path.as_str(), path);
        assert_eq!(entry.mode, mode);
    }
    assert_eq!(actual[0].id, blob_id(b"staged twice\n"));
    assert_eq!(actual[192].mode, Mode::File);
    assert_eq!(repo.read_branch(&main).unwrap(), Some(before));
}
