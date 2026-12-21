#![cfg(any(unix, windows))]

use ravel::{
    format::{Identity, Kind, MetadataObject},
    object::ObjectId,
    refs::BranchName,
    repository::Repository,
};
use std::{
    fs,
    process::{Command, Output},
};

struct Fixture {
    scratch: tempfile::TempDir,
    repo: Repository,
    main: BranchName,
    side: BranchName,
}
impl Fixture {
    fn new() -> Self {
        let scratch = tempfile::tempdir().unwrap();
        let repo = Repository::initialize(scratch.path()).unwrap();
        let main = "main".parse().unwrap();
        let side = "side".parse().unwrap();
        let f = Self {
            scratch,
            repo,
            main,
            side,
        };
        let base = f.commit(&f.main, "shared", b"exact original line\n");
        f.repo.compare_and_set_branch(&f.side, None, base).unwrap();
        f
    }
    fn commit(&self, branch: &BranchName, path: &str, bytes: &[u8]) -> ObjectId {
        fs::write(self.scratch.path().join(path), bytes).unwrap();
        self.repo.stage_files(vec![path.parse().unwrap()]).unwrap();
        self.repo
            .commit_staged(
                branch,
                Identity {
                    name: b"Fixture".to_vec(),
                    email: b"fixture@example.test".to_vec(),
                    seconds: 1234,
                    offset_minutes: 0,
                },
                b"portable merge fixture".to_vec(),
            )
            .unwrap()
    }
    fn call(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(self.scratch.path())
            .arg("--json")
            .args(args)
            .output()
            .unwrap()
    }
    fn yes(&self, args: &[&str]) -> serde_json::Value {
        let answer = self.call(args);
        assert!(
            answer.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&answer.stderr)
        );
        serde_json::from_slice(&answer.stdout).unwrap()
    }
    fn path(&self, name: &str) -> std::path::PathBuf {
        self.scratch.path().join(name)
    }
    fn run_merge(&self, args: &[&str]) -> serde_json::Value {
        let mut cmd = vec!["merge"];
        cmd.extend_from_slice(args);
        cmd.extend_from_slice(&[
            "-m",
            "regular-file merge",
            "--author-name",
            "Fixture",
            "--author-email",
            "fixture@example.test",
        ]);
        self.yes(&cmd)
    }
    fn parents(&self, id: ObjectId) -> Vec<ObjectId> {
        let MetadataObject::Commit(commit) =
            self.repo.pool().get_metadata(id, Kind::Commit).unwrap()
        else {
            panic!("merge did not publish a Commit");
        };
        commit.parents
    }
}

#[test]
fn ordinary_three_way_merge_preserves_independent_ref_and_ordered_parents() {
    let f = Fixture::new();
    f.yes(&["switch", "side"]);
    let right = f.commit(&f.side, "right", b"side contribution");
    f.yes(&["switch", "main"]);
    let left = f.commit(&f.main, "left", b"main contribution");
    f.run_merge(&["side"]);
    let result = f.repo.read_branch(&f.main).unwrap().unwrap();
    assert_eq!(f.parents(result), vec![left, right]);
    assert_eq!(f.repo.read_branch(&f.side).unwrap(), Some(right));
    assert_eq!(fs::read(f.path("left")).unwrap(), b"main contribution");
    assert_eq!(fs::read(f.path("right")).unwrap(), b"side contribution");
    assert_eq!(
        fs::read(f.path("shared")).unwrap(),
        b"exact original line\n"
    );
    assert!(f.repo.pending_switch().unwrap().is_none());
    f.repo.verify(true).unwrap();
}

#[test]
fn ordinary_merge_conflict_does_not_touch_files_until_exact_continue() {
    let f = Fixture::new();
    f.yes(&["switch", "side"]);
    let right = f.commit(&f.side, "shared", b"theirs\n");
    f.yes(&["switch", "main"]);
    let left = f.commit(&f.main, "shared", b"ours\n");
    assert!(!f.call(&["merge", "side"]).status.success());
    assert_eq!(f.repo.read_branch(&f.main).unwrap(), Some(left));
    assert_eq!(fs::read(f.path("shared")).unwrap(), b"ours\n");
    assert_eq!(f.yes(&["merge", "--pending"])["phase"], "conflicted");
    let staged = f.path("resolution-input");
    fs::write(&staged, b"explicit resolved bytes\n").unwrap();
    let path = staged.to_str().unwrap();
    #[cfg(windows)]
    assert!(
        !f.call(&[
            "merge",
            "--resolve-file",
            "shared",
            "--using",
            path,
            "--executable"
        ])
        .status
        .success()
    );
    f.yes(&["merge", "--resolve-file", "shared", "--using", path]);
    fs::write(&staged, b"later untrusted worktree edit\n").unwrap();
    assert_eq!(fs::read(f.path("shared")).unwrap(), b"ours\n");
    f.run_merge(&["--continue"]);
    let result = f.repo.read_branch(&f.main).unwrap().unwrap();
    assert_eq!(f.parents(result), vec![left, right]);
    assert_eq!(f.repo.read_branch(&f.side).unwrap(), Some(right));
    assert_eq!(
        fs::read(f.path("shared")).unwrap(),
        b"explicit resolved bytes\n"
    );
    assert!(f.repo.pending_merge().unwrap().is_none());
    assert!(f.repo.pending_switch().unwrap().is_none());
    f.repo.verify(true).unwrap();
}

#[test]
fn conflict_resolved_in_place_continues_without_restoring_ours_first() {
    let f = Fixture::new();
    f.yes(&["switch", "side"]);
    let right = f.commit(&f.side, "shared", b"theirs\n");
    f.commit(&f.side, "other", b"clean side addition\n");
    let right = f.repo.read_branch(&f.side).unwrap().unwrap_or(right);
    f.yes(&["switch", "main"]);
    let left = f.commit(&f.main, "shared", b"ours\n");
    assert!(!f.call(&["merge", "side"]).status.success());
    // The ordinary editing loop: render into the conflicted file, edit it there.
    let rendered = f.yes(&["merge", "--render", "shared"]);
    assert!(rendered.to_string().contains("theirs"));
    fs::write(f.path("shared"), b"resolved where it stands\n").unwrap();
    f.yes(&["merge", "--resolve-file", "shared"]);
    // A later edit no longer equals the recorded resolution and is protected.
    fs::write(f.path("shared"), b"edited after recording\n").unwrap();
    assert!(!f.call(&["merge", "--continue", "-m", "x"]).status.success());
    assert_eq!(
        fs::read(f.path("shared")).unwrap(),
        b"edited after recording\n"
    );
    assert!(!f.path("other").exists());
    fs::write(f.path("shared"), b"resolved where it stands\n").unwrap();
    f.run_merge(&["--continue"]);
    let result = f.repo.read_branch(&f.main).unwrap().unwrap();
    assert_eq!(f.parents(result), vec![left, right]);
    assert_eq!(
        fs::read(f.path("shared")).unwrap(),
        b"resolved where it stands\n"
    );
    assert_eq!(fs::read(f.path("other")).unwrap(), b"clean side addition\n");
    assert!(f.yes(&["status"])["paths"].as_array().unwrap().is_empty());
    assert!(f.repo.pending_merge().unwrap().is_none());
    assert!(f.repo.pending_switch().unwrap().is_none());
    f.repo.verify(true).unwrap();
}

#[test]
fn switch_adopts_identical_untracked_entries_but_not_different_ones() {
    let f = Fixture::new();
    f.yes(&["switch", "side"]);
    f.commit(&f.side, "incoming", b"same bytes\n");
    fs::remove_file(f.path("shared")).unwrap();
    f.repo
        .stage_removals(&f.side, vec!["shared".parse().unwrap()])
        .unwrap();
    f.repo
        .commit_staged(
            &f.side,
            Identity {
                name: b"Fixture".to_vec(),
                email: b"fixture@example.test".to_vec(),
                seconds: 1234,
                offset_minutes: 0,
            },
            b"drop shared".to_vec(),
        )
        .unwrap();
    f.yes(&["switch", "main"]);
    // An untracked file with different bytes is still never overwritten.
    fs::write(f.path("incoming"), b"different bytes\n").unwrap();
    assert!(!f.call(&["switch", "side"]).status.success());
    assert_eq!(fs::read(f.path("incoming")).unwrap(), b"different bytes\n");
    fs::write(f.path("incoming"), b"same bytes\n").unwrap();
    f.yes(&["switch", "side"]);
    assert_eq!(fs::read(f.path("incoming")).unwrap(), b"same bytes\n");
    assert!(!f.path("shared").exists());
    assert!(f.yes(&["status"])["paths"].as_array().unwrap().is_empty());
    f.repo.verify(true).unwrap();
}

#[cfg(unix)]
#[test]
fn working_resolution_never_reads_through_an_aliased_parent() {
    let f = Fixture::new();
    let alternate = tempfile::tempdir().unwrap();
    fs::write(alternate.path().join("shared"), b"ordinary fixture bytes").unwrap();
    std::os::unix::fs::symlink(alternate.path(), f.path("alias")).unwrap();
    assert!(
        f.repo
            .read_working_merge_resolution(&"alias/shared".parse().unwrap())
            .is_err()
    );
    assert_eq!(
        f.repo
            .read_working_merge_resolution(&"shared".parse().unwrap())
            .unwrap(),
        fs::read(f.path("shared")).unwrap()
    );
}

/// A merge whose other side adds and retargets checked links applies them
/// through the same journal as regular files.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn ordinary_merge_installs_checked_links_from_the_other_side() {
    use ravel::format::{Commit, Mode, TreeEntry};
    let f = Fixture::new();
    let base = f.repo.read_branch(&f.main).unwrap().unwrap();
    let MetadataObject::Commit(parent) = f.repo.pool().get_metadata(base, Kind::Commit).unwrap()
    else {
        panic!("base is a Commit");
    };
    let MetadataObject::Tree(mut entries) =
        f.repo.pool().get_metadata(parent.root, Kind::Tree).unwrap()
    else {
        panic!("root is a Tree");
    };
    let target = f.repo.pool().put_blob(b"shared".as_slice(), 6).unwrap();
    entries.push(TreeEntry {
        name: b"alias".to_vec(),
        mode: Mode::Symlink,
        child: target,
    });
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    let root = f
        .repo
        .pool()
        .put_metadata(&MetadataObject::Tree(entries))
        .unwrap();
    let side = f
        .repo
        .pool()
        .put_metadata(&MetadataObject::Commit(Commit {
            git_witness: None,
            root,
            parents: vec![base],
            message: b"add link".to_vec(),
            author: parent.author.clone(),
            committer: parent.committer.clone(),
        }))
        .unwrap();
    f.repo
        .compare_and_set_branch(&f.side, Some(base), side)
        .unwrap();
    let left = f.commit(&f.main, "left", b"main contribution");
    f.run_merge(&["side"]);
    let result = f.repo.read_branch(&f.main).unwrap().unwrap();
    assert_eq!(f.parents(result), vec![left, side]);
    assert_eq!(
        fs::read_link(f.path("alias")).unwrap(),
        std::path::Path::new("shared")
    );
    assert_eq!(fs::read(f.path("alias")).unwrap(), b"exact original line\n");
    assert!(f.yes(&["status"])["paths"].as_array().unwrap().is_empty());
    assert!(f.yes(&["diff"])["paths"].as_array().unwrap().is_empty());
    f.repo.verify(true).unwrap();
}
