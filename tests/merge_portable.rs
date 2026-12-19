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
