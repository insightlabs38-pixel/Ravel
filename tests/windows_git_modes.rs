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

#[test]
fn windows_reads_and_records_checked_worktree_links_without_following_them() {
    use ravel::{format::Mode, repository::Repository};
    use std::os::windows::fs::{symlink_dir, symlink_file};
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let git_source = home.join("link-git");
    fs::create_dir(&git_source).unwrap();
    git(
        &git_source,
        &["init", "--object-format=sha1", "--initial-branch=main"],
    );
    fs::create_dir(git_source.join("assets")).unwrap();
    fs::write(git_source.join("alias"), b"old executable leaf").unwrap();
    fs::write(
        git_source.join("target.txt"),
        b"file body, not the link text",
    )
    .unwrap();
    fs::write(git_source.join("assets/item.txt"), b"directory content").unwrap();
    git(&git_source, &["add", "."]);
    git(&git_source, &["update-index", "--chmod=+x", "alias"]);
    git(&git_source, &["commit", "-m", "portable starting files"]);
    let native = home.join("working");
    ravel(
        home,
        &[
            "git",
            "import",
            git_source.to_str().unwrap(),
            "--checkout",
            "--into",
            native.to_str().unwrap(),
        ],
    );
    let repo = Repository::open(&native).unwrap();
    let main = "main".parse().unwrap();
    let old = repo.read_branch(&main).unwrap().unwrap();
    fs::remove_file(native.join("alias")).unwrap();
    if let Err(error) = symlink_file("target.txt", native.join("alias")) {
        assert_eq!(error.raw_os_error(), Some(1314), "{error:?}");
        assert!(
            std::env::var_os("RAVEL_REQUIRE_WINDOWS_LINKS").is_none(),
            "the mandatory native Windows lane could not create a real link"
        );
        return;
    }
    symlink_dir("assets", native.join("folder-alias")).unwrap();
    ravel(&native, &["add", "--safe-links", "alias"]);
    let explicit = repo.staged_entries().unwrap();
    assert_eq!(explicit.len(), 1);
    assert_eq!(explicit[0].path.as_str(), "alias");
    assert_eq!(explicit[0].mode, Mode::Symlink);
    ravel(&native, &["add", "--safe-links", "--recursive", "."]);
    let staged = repo.staged_entries().unwrap();
    // Recursive staging records selected ordinary files too. It must
    // stage the link leaves and never descend through the directory link.
    let paths_and_modes: Vec<_> = staged
        .iter()
        .map(|entry| (entry.path.as_str(), entry.mode))
        .collect();
    assert_eq!(
        paths_and_modes,
        [
            ("alias", Mode::Symlink),
            ("assets/item.txt", Mode::File),
            ("folder-alias", Mode::Symlink),
            ("target.txt", Mode::File),
        ]
    );
    let mut target = Vec::new();
    repo.pool().copy_blob(staged[0].id, &mut target).unwrap();
    assert_eq!(target, b"target.txt");
    assert_eq!(repo.read_branch(&main).unwrap(), Some(old));
    let author = [
        "--author-name",
        "Fixture",
        "--author-email",
        "fixture@example.test",
    ];
    let mut command = vec!["commit", "-m", "Record both checked link kinds"];
    command.extend(author);
    ravel(&native, &command);
    assert!(repo.staged_entries().unwrap().is_empty());
    let status = ravel(&native, &["status", "--tracked-only"]);
    assert!(status["paths"].as_array().unwrap().is_empty(), "{status}");
    fs::remove_file(native.join("alias")).unwrap();
    symlink_file("assets\\item.txt", native.join("alias")).unwrap();
    let diff = ravel(&native, &["diff"]);
    assert_eq!(diff["paths"].as_array().unwrap().len(), 1);
    assert_eq!(diff["paths"][0]["path"], "alias");
    assert_eq!(diff["paths"][0]["kind"], "modify");
    ravel(&native, &["add", "--safe-links", "alias"]);
    let recorded = repo.staged_entries().unwrap();
    let mut canonical = Vec::new();
    repo.pool()
        .copy_blob(recorded[0].id, &mut canonical)
        .unwrap();
    assert_eq!(canonical, b"assets/item.txt");
    let mut command = vec!["commit", "-m", "Record a relative Windows retarget"];
    command.extend(author);
    ravel(&native, &command);
    // Refuse an absolute input, even when it names a harmless local fixture.
    symlink_file(native.join("target.txt"), native.join("absolute")).unwrap();
    let decline = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(&native)
        .args(["add", "--safe-links", "absolute"])
        .output()
        .unwrap();
    assert!(!decline.status.success());
    assert!(repo.staged_entries().unwrap().is_empty());
    fs::remove_file(native.join("absolute")).unwrap();
    let exported = home.join("checked-native-output");
    ravel(
        &native,
        &[
            "materialize",
            "@",
            "--into",
            exported.to_str().unwrap(),
            "--safe-links",
        ],
    );
    assert_eq!(
        fs::read(exported.join("alias")).unwrap(),
        b"directory content"
    );
    assert_eq!(
        fs::read(exported.join("folder-alias/item.txt")).unwrap(),
        b"directory content"
    );
    let bare = home.join("result.git");
    ravel(
        &native,
        &[
            "git",
            "export",
            "--into",
            bare.to_str().unwrap(),
            "--packed",
        ],
    );
    assert_eq!(
        git(&bare, &["cat-file", "blob", "HEAD:alias"]),
        "assets/item.txt"
    );
    assert_eq!(
        git(&bare, &["cat-file", "blob", "HEAD:folder-alias"]),
        "assets"
    );
    git(&bare, &["fsck", "--full", "--strict"]);

    // Lower the exact bare history into a fresh native worktree only
    // with the checked-link policy. Failure never publishes a partial repo.
    let denied = home.join("default-import-refused");
    let normal = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(home)
        .args([
            "git",
            "import",
            bare.to_str().unwrap(),
            "--checkout",
            "--into",
            denied.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!normal.status.success() && !denied.exists(), "{normal:?}");
    let rebound = home.join("fresh-checked-checkout");
    ravel(
        home,
        &[
            "git",
            "import",
            bare.to_str().unwrap(),
            "--checkout",
            "--checkout-safe-links",
            "--into",
            rebound.to_str().unwrap(),
        ],
    );
    let receiver = Repository::open(&rebound).unwrap();
    let current = ravel::selector::Revision::Current;
    assert_eq!(
        receiver.inspect_revision(&current).unwrap().commit.root,
        repo.inspect_revision(&current).unwrap().commit.root,
    );
    assert!(receiver.verify(true).is_ok());
    assert_eq!(
        fs::read(rebound.join("alias")).unwrap(),
        b"directory content"
    );
    assert_eq!(
        fs::read(rebound.join("folder-alias/item.txt")).unwrap(),
        b"directory content"
    );
    assert!(
        ravel(&rebound, &["status", "--tracked-only"])["paths"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let exported_again = home.join("checked-roundtrip.git");
    ravel(
        &rebound,
        &[
            "git",
            "export",
            "--into",
            exported_again.to_str().unwrap(),
            "--packed",
        ],
    );
    assert_eq!(
        git(&exported_again, &["rev-parse", "HEAD"]),
        git(&bare, &["rev-parse", "HEAD"])
    );
    git(&exported_again, &["fsck", "--full", "--strict"]);

    let archive = home.join("portable-links.ravel");
    let id = receiver.info().id;
    let head = receiver.inspect_revision(&current).unwrap().id;
    ravel(
        &rebound,
        &[
            "bundle",
            "write-refs",
            "--compact",
            "--into",
            archive.to_str().unwrap(),
        ],
    );
    drop(receiver);
    for (from, to) in [
        (&rebound, home.join("checked-source-offline")),
        (&bare, home.join("original-git-offline")),
    ] {
        fs::rename(from, &to).unwrap();
    }
    let restored = home.join("fresh-archive-checkout");
    let restore = [
        "bundle",
        "restore-refs",
        archive.to_str().unwrap(),
        "--packed",
        "--checkout",
        "--into",
        restored.to_str().unwrap(),
    ];
    let normal = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(home)
        .args(restore)
        .output()
        .unwrap();
    assert!(!normal.status.success() && !restored.exists(), "{normal:?}");
    let mut restore = restore.to_vec();
    restore.push("--checkout-safe-links");
    let restored_receipt = ravel(home, &restore);
    assert_eq!(restored_receipt["checked_links"], 2);
    let native = Repository::open(&restored).unwrap();
    assert_eq!(native.info().id, id);
    assert_eq!(native.inspect_revision(&current).unwrap().id, head);
    assert!(native.workspace_status(false).unwrap().is_empty());
    assert!(native.verify(true).is_ok());
    assert_eq!(
        fs::read(restored.join("alias")).unwrap(),
        b"directory content"
    );
    assert_eq!(
        fs::read(restored.join("folder-alias/item.txt")).unwrap(),
        b"directory content"
    );
}
