use ravel::{
    format::Identity, local_remote::LocalRemote, repository::Repository, selector::Revision,
};
use serde_json::Value;
use std::{fs, path::Path, process::Command};

#[test]
fn compare_independent_remote_histories_without_fetching_or_moving_refs() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let create = |name: &str| {
        let dir = root.join(name);
        fs::create_dir(&dir).unwrap();
        Repository::initialize(&dir).unwrap()
    };
    let primary = create("primary");
    let other = create("unrelated");
    let remote_path = root.join("remote");
    let remote = LocalRemote::initialize(&remote_path).unwrap();
    let main = "main".parse().unwrap();
    let who = Identity {
        name: b"Fixture".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let put = |repo: &Repository, data: &[u8]| {
        fs::write(repo.info().root.join("file"), data).unwrap();
        repo.stage_files(vec!["file".parse().unwrap()]).unwrap();
        repo.commit_staged(&main, who.clone(), data.to_vec())
            .unwrap()
    };
    let compare = |at: &Path, branch: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .args(["--json", "--at"])
            .arg(at)
            .args(["remote", "compare"])
            .arg(&remote_path)
            .args(["--branch", branch])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["comparison"].clone()
    };
    let base = put(&primary, b"shared base");
    let absent = compare(&primary.info().root, "main");
    assert_eq!(absent["relation"], "missing_remote_branch");
    assert!(absent["remote_only"].is_null());
    remote
        .push(&primary, &Revision::Current, &main, None)
        .unwrap();
    let same = compare(&primary.info().root, "main");
    assert_eq!(same["relation"], "equal");
    assert_eq!(same["merge_bases"], serde_json::json!([base.to_string()]));
    let path = root.join("second");
    remote.clone_to(&main, &path).unwrap();
    let peer = Repository::open(&path).unwrap();
    let upstream = put(&primary, b"upstream update");
    let ahead = compare(&primary.info().root, "main");
    assert_eq!(ahead["relation"], "ahead");
    assert_eq!(ahead["local_only"], 1);
    assert_eq!(ahead["remote_only"], 0);
    remote
        .push(&primary, &Revision::Current, &main, Some(base))
        .unwrap();
    let behind = compare(&path, "main");
    assert_eq!(behind["relation"], "behind");
    assert_eq!(behind["local_only"], 0);
    assert_eq!(behind["remote_only"], 1);
    let own = put(&peer, b"alternative edit");
    let independent_tip = put(&other, b"no shared ancestry");
    let independent_branch = "independent".parse().unwrap();
    remote
        .push(&other, &Revision::Current, &independent_branch, None)
        .unwrap();
    let before = remote.branches().unwrap();
    fs::write(path.join("file"), b"keep this dirty working file").unwrap();
    let divergent = compare(&path, "main");
    assert_eq!(divergent["relation"], "diverged");
    assert_eq!(divergent["scope"], "verified_commit_ancestry");
    assert_eq!(divergent["local"], own.to_string());
    assert_eq!(divergent["remote"], upstream.to_string());
    assert_eq!(divergent["local_only"], 1);
    assert_eq!(divergent["remote_only"], 1);
    assert_eq!(
        divergent["merge_bases"],
        serde_json::json!([base.to_string()])
    );
    let unrelated = compare(&path, "independent");
    assert_eq!(unrelated["relation"], "unrelated");
    assert_eq!(unrelated["remote"], independent_tip.to_string());
    assert_eq!(unrelated["merge_bases"], serde_json::json!([]));
    assert_eq!(remote.branches().unwrap(), before);
    assert_eq!(peer.read_branch(&main).unwrap(), Some(own));
    assert!(peer.inspect_revision(&Revision::Commit(upstream)).is_err());
    assert_eq!(
        fs::read(path.join("file")).unwrap(),
        b"keep this dirty working file"
    );
}
