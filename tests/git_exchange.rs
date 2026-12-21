use ravel::{
    format::{Kind, Mode},
    repository::Repository,
};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn git(root: &Path, args: &[&str]) -> String {
    let result = Command::new("git")
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", root.join("nonexistent-git-config"))
        .env("GIT_AUTHOR_NAME", "Writer")
        .env("GIT_AUTHOR_EMAIL", "writer@example.test")
        .env("GIT_COMMITTER_NAME", "Reviewer")
        .env("GIT_COMMITTER_EMAIL", "reviewer@example.test")
        .env("GIT_AUTHOR_DATE", "1760000000 +0530")
        .env("GIT_COMMITTER_DATE", "1760000001 -0400")
        .args(["-c", "commit.gpgSign=false", "-c", "tag.gpgSign=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "git {args:?} {}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout)
        .unwrap()
        .trim_end()
        .to_owned()
}

fn external_git() -> bool {
    Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success())
}

fn cli(root: &Path, args: &[&str]) -> serde_json::Value {
    let out = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--json")
        .arg("--at")
        .arg(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn source(temp: &Path, name: &str) -> PathBuf {
    source_with_algorithm(temp, name, "sha1")
}

fn source_with_algorithm(temp: &Path, name: &str, algorithm: &str) -> PathBuf {
    let root = temp.join(name);
    fs::create_dir(&root).unwrap();
    git(
        &root,
        &[
            "init",
            &format!("--object-format={algorithm}"),
            "--initial-branch=main",
            "-q",
        ],
    );
    fs::create_dir(root.join("nested")).unwrap();
    fs::write(root.join("nested/core"), b"original text\n").unwrap();
    fs::write(root.join("blob"), b"\0binary\r\n").unwrap();
    git(&root, &["add", "."]);
    git(&root, &["update-index", "--chmod=+x", "nested/core"]);
    git(&root, &["commit", "-m", "initial"]);
    root
}

#[test]
fn offline_lfs_exports_selected_exact_payloads_without_rewriting_git_history() {
    if !external_git() {
        eprintln!("Git executable unavailable; offline LFS exchange was not exercised.");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let source = source(home, "lfs-source");
    const OID: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    let pointer = format!("version https://git-lfs.github.com/spec/v1\noid sha256:{OID}\nsize 3\n");
    fs::write(source.join("one.bin"), &pointer).unwrap();
    fs::write(source.join("nested/two.bin"), &pointer).unwrap();
    fs::write(source.join("not-lfs"), "different, not an LFS pointer").unwrap();
    git(&source, &["add", "one.bin", "nested/two.bin", "not-lfs"]);
    git(&source, &["commit", "-m", "portable opaque LFS pointers"]);
    fs::write(
        source.join("legacy-lfs"),
        pointer.replace("git-lfs.github.com", "hawser.github.com"),
    )
    .unwrap();
    fs::write(source.join("empty-lfs"), b"").unwrap();
    git(&source, &["add", "legacy-lfs", "empty-lfs"]);
    git(
        &source,
        &["commit", "-m", "legacy and empty pointer compatibility"],
    );
    let head = git(&source, &["rev-parse", "HEAD"]);
    let native = home.join("native");
    cli(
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
    assert_eq!(fs::read_to_string(native.join("one.bin")).unwrap(), pointer);
    fs::rename(&source, home.join("source-offline")).unwrap();
    let store = home.join("objects");
    fs::create_dir_all(store.join("ba/78")).unwrap();
    let body = store.join("ba/78").join(OID);
    fs::write(&body, b"abc").unwrap();
    let target = home.join("hydrated");
    let run = |path, budget: &str| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .args(["--json", "--at"])
            .arg(&native)
            .args([
                "git",
                "materialize-lfs",
                "--path",
                "one.bin",
                "--path",
                path,
                "--store",
            ])
            .arg(&store)
            .args(["--byte-budget", budget, "--into"])
            .arg(&target)
            .output()
            .unwrap()
    };
    for (path, budget) in [("nested/two.bin", "5"), ("not-lfs", "6"), ("nested", "6")] {
        assert!(!run(path, budget).status.success());
        assert!(!target.exists());
    }
    fs::write(&body, b"bad").unwrap();
    assert!(!run("nested/two.bin", "6").status.success());
    assert!(!target.exists());
    fs::remove_file(&body).unwrap();
    assert!(!run("nested/two.bin", "6").status.success());
    assert!(!target.exists());
    fs::write(&body, b"abc").unwrap();
    let good = run("nested/two.bin", "6");
    assert!(good.status.success(), "{good:?}");
    let receipt: serde_json::Value = serde_json::from_slice(&good.stdout).unwrap();
    assert_eq!(receipt["materialized_lfs"]["payload_bytes"], 6);
    assert_eq!(fs::read(target.join("one.bin")).unwrap(), b"abc");
    assert_eq!(fs::read(target.join("nested/two.bin")).unwrap(), b"abc");
    assert!(!target.join("not-lfs").exists());
    assert_eq!(fs::read_to_string(native.join("one.bin")).unwrap(), pointer);
    let compatibility = home.join("compatibility");
    let compat = cli(
        &native,
        &[
            "git",
            "materialize-lfs",
            "--path",
            "legacy-lfs",
            "--path",
            "empty-lfs",
            "--store",
            store.to_str().unwrap(),
            "--byte-budget",
            "3",
            "--into",
            compatibility.to_str().unwrap(),
        ],
    );
    assert_eq!(compat["materialized_lfs"]["payload_bytes"], 3);
    assert_eq!(fs::read(compatibility.join("legacy-lfs")).unwrap(), b"abc");
    assert!(
        fs::read(compatibility.join("empty-lfs"))
            .unwrap()
            .is_empty()
    );
    let reverse = home.join("export");
    cli(
        &native,
        &["git", "export", "--into", reverse.to_str().unwrap()],
    );
    assert_eq!(git(&reverse, &["rev-parse", "HEAD"]), head);
    git(&reverse, &["fsck", "--full", "--strict"]);
}

#[test]
fn packed_git_round_trip_preserves_exact_refs_ordered_merge_parents_and_metadata() {
    packed_roundtrip("sha1");
}

#[test]
fn packed_sha256_uses_libgitoxide_and_preserves_the_exact_repository_history() {
    packed_roundtrip("sha256");
}

fn packed_roundtrip(algorithm: &str) {
    if !external_git() {
        eprintln!("Git executable unavailable: independent packed round-trip was not exercised.");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let from = source_with_algorithm(temp.path(), "source", algorithm);
    let initial = git(&from, &["rev-parse", "HEAD"]);
    git(&from, &["tag", "base"]);
    git(&from, &["branch", "topic"]);
    fs::write(from.join("main-file"), b"main\n").unwrap();
    git(&from, &["add", "main-file"]);
    git(&from, &["commit", "-m", "main change"]);
    let left = git(&from, &["rev-parse", "HEAD"]);
    git(&from, &["switch", "topic"]);
    fs::write(from.join("topic-file"), b"topic\n").unwrap();
    git(&from, &["add", "topic-file"]);
    git(&from, &["commit", "-m", "topic change"]);
    let right = git(&from, &["rev-parse", "HEAD"]);
    git(&from, &["branch", "-m", "main", "trunk"]);
    git(&from, &["switch", "trunk"]);
    git(&from, &["merge", "--no-ff", "--no-edit", "topic"]);
    let merged = git(&from, &["rev-parse", "HEAD"]);
    git(&from, &["tag", "-a", "v1", "-m", "release notes"]);
    let refs = git(&from, &["show-ref", "--heads", "--tags"]);
    git(&from, &["gc", "--prune=now"]);

    let into = temp.path().join("native");
    let result = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .args(["--json", "git", "import"])
        .arg(&from)
        .arg("--into")
        .arg(&into)
        .env("PATH", temp.path().join("no-git-executable"))
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let result: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(result["import"]["algorithm"], algorithm);
    assert_eq!(merged.len(), if algorithm == "sha256" { 64 } else { 40 });
    assert_eq!(result["import"]["head"], "trunk");
    assert_eq!(result["import"]["branches"], 2);
    assert_eq!(result["import"]["tags"], 2);
    assert!(!into.join("topic-file").exists());
    let report = cli(&into, &["verify", "--deep"]);
    assert_eq!(report["verification"]["objects"]["commits"], 4);
    let left_native = cli(&into, &["git", "map", &left])["native"]
        .as_str()
        .unwrap()
        .to_owned();
    let right_native = cli(&into, &["git", "map", &right])["native"]
        .as_str()
        .unwrap()
        .to_owned();
    let merged_native = cli(&into, &["git", "map", &merged])["native"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(cli(&into, &["git", "map", &initial])["native"].is_string());
    let inspected = cli(&into, &["show", "tag:v1"]);
    assert_eq!(
        inspected["parents"],
        serde_json::json!([left_native, right_native])
    );
    assert_eq!(inspected["id"], merged_native);
    assert_eq!(inspected["author"]["offset_minutes"], 330);
    assert_eq!(inspected["committer"]["offset_minutes"], -240);
    assert_eq!(inspected["tag"]["annotation"]["message"], "release notes\n");

    let repo = Repository::open(&into).unwrap();
    let initial_native = repo.inspect_revision(&"tag:base".parse().unwrap()).unwrap();
    let root_tree = repo
        .pool()
        .get_metadata(initial_native.commit.root, Kind::Tree)
        .unwrap();
    let ravel::format::MetadataObject::Tree(entries) = root_tree else {
        panic!("root is not Tree");
    };
    let nested = entries.iter().find(|e| e.name == b"nested").unwrap();
    let ravel::format::MetadataObject::Tree(nested) =
        repo.pool().get_metadata(nested.child, Kind::Tree).unwrap()
    else {
        panic!("nested is not Tree");
    };
    assert_eq!(nested[0].mode, Mode::Executable);

    let exported = temp.path().join("exported.git");
    let export = cli(
        &into,
        &[
            "git",
            "export",
            "--algorithm",
            algorithm,
            "--into",
            exported.to_str().unwrap(),
        ],
    );
    assert_eq!(export["export"]["head"], "trunk");
    assert_eq!(export["export"]["algorithm"], algorithm);
    assert_eq!(
        git(&exported, &["rev-parse", "--show-object-format"]),
        algorithm
    );
    let check = ravel::git_exchange::check_roundtrip(&from, None, Some(temp.path())).unwrap();
    assert!(check.exact_ref_roundtrip);
    assert_eq!(check.selection.algorithm, algorithm);
    assert_eq!(git(&exported, &["show-ref", "--heads", "--tags"]), refs);
    assert_eq!(git(&exported, &["rev-parse", "HEAD"]), merged);
    git(&exported, &["fsck", "--full", "--strict"]);
    if algorithm == "sha256" {
        let legacy = temp.path().join("default-format.git");
        let report = cli(
            &into,
            &["git", "export", "--into", legacy.to_str().unwrap()],
        );
        assert_eq!(report["export"]["algorithm"], "sha1");
        assert_eq!(git(&legacy, &["rev-parse", "--show-object-format"]), "sha1");
        let compare = ravel::git_exchange::compare_branch(
            &repo,
            &"branch:trunk".parse().unwrap(),
            &legacy,
            &"trunk".parse().unwrap(),
            Some(temp.path()),
        )
        .unwrap();
        assert_eq!(
            compare.relation,
            ravel::git_exchange::GitHistoryRelation::Equal
        );
        assert_eq!(compare.git_tip.len(), 40);
        assert_eq!(compare.native_tip, merged_native);
        git(&legacy, &["fsck", "--full", "--strict"]);
    }

    assert_eq!(
        git(&from, &["show-ref", "--heads", "--tags"]),
        refs,
        "source was modified"
    );
    let selected = temp.path().join("selected.git");
    fs::write(into.join("blob"), b"uncommitted private bytes").unwrap();
    let report = cli(
        &into,
        &[
            "git",
            "export",
            "--algorithm",
            algorithm,
            "--from",
            &left_native,
            "--branch",
            "review",
            "--into",
            selected.to_str().unwrap(),
        ],
    );
    let report = &report["export"];
    assert_eq!(report["source_revision"], left_native);
    assert_eq!(report["branches"], 1);
    assert_eq!(report["tags"], 0);
    assert_eq!(
        git(&selected, &["show-ref"]),
        format!("{left} refs/heads/review")
    );
    assert_eq!(
        git(&selected, &["symbolic-ref", "HEAD"]),
        "refs/heads/review"
    );
    assert_eq!(
        git(&selected, &["rev-list", "HEAD"]),
        format!("{left}\n{initial}")
    );
    assert_eq!(git(&selected, &["show", "HEAD:main-file"]), "main");
    git(&selected, &["fsck", "--full", "--strict"]);
    assert_eq!(
        fs::read(into.join("blob")).unwrap(),
        b"uncommitted private bytes"
    );
    assert_eq!(
        repo.inspect_revision(&"branch:trunk".parse().unwrap())
            .unwrap()
            .id
            .to_string(),
        merged_native
    );
    let absent = temp.path().join("no-export.git");
    assert!(
        ravel::git_exchange::export_revision(
            &repo,
            &"branch:no-such-branch".parse().unwrap(),
            &"main".parse().unwrap(),
            &absent,
        )
        .is_err()
    );
    assert!(!absent.exists());
}

#[test]
fn sha256_compat_mapping_is_not_silently_interpreted_as_single_format() {
    if !external_git() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let source = source_with_algorithm(temp.path(), "mixed-format", "sha256");
    git(
        &source,
        &["config", "extensions.compatObjectFormat", "sha1"],
    );
    let into = temp.path().join("must-not-open");
    assert!(ravel::git_exchange::import(&source, &into).is_err());
    assert!(!into.exists());
}

#[test]
fn incompatible_git_history_never_installs_native_refs() {
    if !external_git() {
        eprintln!("Git executable unavailable: incompatible Git fixture was not exercised.");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let from = source(temp.path(), "unsupported");
    let current = git(&from, &["rev-parse", "HEAD"]);
    let shallow = temp.path().join("shallow");
    fs::write(from.join(".git/shallow"), format!("{current}\n")).unwrap();
    assert!(ravel::git_exchange::import(&from, &shallow).is_err());
    assert!(!shallow.exists());
    fs::remove_file(from.join(".git/shallow")).unwrap();
    git(
        &from,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{current},external"),
        ],
    );
    git(&from, &["commit", "-m", "gitlink"]);
    let into = temp.path().join("no-gitlinks");
    assert!(ravel::git_exchange::import(&from, &into).is_err());
    assert!(Repository::open(&into).is_err());
    assert!(Repository::initialize(&into).is_err());
    assert!(!into.join(".ravel/READY").exists());
    let db = rusqlite::Connection::open_with_flags(
        into.join(".ravel/state.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM refs", [], |row| row.get::<_, u64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn native_git_adapter_works_without_a_git_executable_on_path() {
    use ravel::format::Identity;
    let temp = tempfile::tempdir().unwrap();
    let original = temp.path().join("native");
    fs::create_dir(&original).unwrap();
    let repo = Repository::initialize(&original).unwrap();
    fs::write(original.join("hello"), b"native content\n").unwrap();
    repo.stage_files(vec!["hello".parse().unwrap()]).unwrap();
    let main = "main".parse().unwrap();
    let who = Identity {
        name: b"Writer".to_vec(),
        email: b"w@example.test".to_vec(),
        seconds: 1_760_000_000,
        offset_minutes: 330,
    };
    let commit = repo
        .commit_staged(&main, who.clone(), b"message\n".to_vec())
        .unwrap();
    let annotated = repo
        .create_tag(
            &"release".parse().unwrap(),
            commit,
            Some((who, b"release\n".to_vec())),
        )
        .unwrap();

    let bare = temp.path().join("portable.git");
    let restored = temp.path().join("restored");
    let naked = |args: &[&str]| {
        let r = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(&original)
            .env("PATH", "")
            .args(args)
            .output()
            .unwrap();
        assert!(
            r.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&r.stderr)
        );
    };
    naked(&["git", "export", "--into", bare.to_str().unwrap()]);
    naked(&[
        "git",
        "import",
        bare.to_str().unwrap(),
        "--into",
        restored.to_str().unwrap(),
    ]);
    let reopened = Repository::open(&restored).unwrap();
    assert_eq!(reopened.read_branch(&main).unwrap(), Some(commit));
    assert_eq!(reopened.tags().unwrap()[0].id, annotated.id);
    assert_eq!(reopened.verify(true).unwrap().objects.commits, 1);
}

#[test]
fn explicit_git_branch_excludes_incompatible_side_history_and_verifies_offline() {
    if !external_git() {
        eprintln!("Git executable unavailable: selected Git fixture was not exercised.");
        return;
    }
    let t = tempfile::tempdir().unwrap();
    let source = source(t.path(), "branches");
    let retained = git(&source, &["rev-parse", "HEAD"]);
    git(&source, &["branch", "portable/one"]);
    git(&source, &["tag", "-a", "release", "-m", "annotated"]);
    git(
        &source,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{retained},external"),
        ],
    );
    git(
        &source,
        &["commit", "-m", "unsupported Git link on the default branch"],
    );
    let excluded = git(&source, &["rev-parse", "HEAD"]);
    git(&source, &["gc", "--prune=now"]);
    fs::write(source.join("nested/core"), b"dirty source is not imported").unwrap();

    let scratch = t.path().join("scratch");
    fs::create_dir(&scratch).unwrap();
    let bad = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .args([
            "git",
            "check",
            "--strict-metadata",
            source.to_str().unwrap(),
            "--scratch",
            scratch.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!bad.status.success(), "{bad:?}");
    assert_eq!(fs::read_dir(&scratch).unwrap().count(), 0);

    let checked = cli(
        t.path(),
        &[
            "git",
            "check",
            "--strict-metadata",
            source.to_str().unwrap(),
            "--branch",
            "portable/one",
            "--scratch",
            scratch.to_str().unwrap(),
        ],
    );
    assert_eq!(checked["check"]["exact_ref_roundtrip"], true);
    assert_eq!(checked["check"]["selection"]["head"], "portable/one");
    assert_eq!(checked["check"]["selection"]["branches"], 1);
    assert_eq!(checked["check"]["selection"]["tags"], 0);
    assert_eq!(checked["check"]["selection"]["excluded_local_refs"], 2);
    assert_eq!(checked["check"]["verified_native_objects"]["commits"], 1);
    assert_eq!(fs::read_dir(&scratch).unwrap().count(), 0);

    let absent = t.path().join("absent");
    assert!(
        ravel::git_exchange::import_branch(&source, &absent, &"missing".parse().unwrap()).is_err()
    );
    assert!(!absent.exists());
    let result = t.path().join("native");
    let imported = cli(
        t.path(),
        &[
            "git",
            "import",
            source.to_str().unwrap(),
            "--branch",
            "portable/one",
            "--into",
            result.to_str().unwrap(),
        ],
    );
    assert_eq!(checked["check"]["selection"], imported["import"]);
    let repo = Repository::open(&result).unwrap();
    assert_eq!(repo.current_branch().unwrap().as_str(), "portable/one");
    assert_eq!(repo.branches().unwrap().len(), 1);
    assert!(
        ravel::git_exchange::mapped_object(&repo, &retained)
            .unwrap()
            .is_some()
    );
    assert!(
        ravel::git_exchange::mapped_object(&repo, &excluded)
            .unwrap()
            .is_none()
    );
    let exported = t.path().join("checked.git");
    ravel::git_exchange::export(&repo, &exported).unwrap();
    assert_eq!(git(&exported, &["rev-parse", "HEAD"]), retained);
    git(&exported, &["fsck", "--full", "--strict"]);
    assert_eq!(git(&source, &["rev-parse", "HEAD"]), excluded);
    assert_eq!(
        fs::read(source.join("nested/core")).unwrap(),
        b"dirty source is not imported"
    );
}

#[test]
fn local_git_comparison_reports_exact_ancestry_without_moving_either_side() {
    if !external_git() {
        eprintln!("Git executable unavailable: independent comparison was not exercised.");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let from = source(temp.path(), "upstream");
    let base = git(&from, &["rev-parse", "HEAD"]);
    let native = temp.path().join("native");
    ravel::git_exchange::import(&from, &native).unwrap();
    let repo = Repository::open(&native).unwrap();
    let main: ravel::refs::BranchName = "main".parse().unwrap();
    let native_base = repo.read_branch(&main).unwrap().unwrap();
    let scratch = temp.path().join("comparison-scratch");
    fs::create_dir(&scratch).unwrap();
    let relate = |git_source: &Path, against: &str| {
        let result = cli(
            &native,
            &[
                "git",
                "compare",
                git_source.to_str().unwrap(),
                "--branch",
                "main",
                "--against",
                against,
                "--scratch",
                scratch.to_str().unwrap(),
            ],
        );
        assert_eq!(fs::read_dir(&scratch).unwrap().count(), 0);
        result["compare"].clone()
    };
    let report = relate(&from, "main");
    assert_eq!(report["relation"], "equal");
    assert_eq!(report["git_tip"], base);
    assert_eq!(report["native_tip"], native_base.to_string());
    assert_eq!(report["translated_git_tip"], native_base.to_string());
    assert_eq!(report["native_only"], 0);
    assert_eq!(report["git_only"], 0);
    assert_eq!(
        report["merge_bases"],
        serde_json::json!([native_base.to_string()])
    );

    fs::write(from.join("remote-only"), b"exact upstream revision").unwrap();
    git(&from, &["add", "."]);
    git(&from, &["commit", "-m", "upstream advance"]);
    let git_tip = git(&from, &["rev-parse", "HEAD"]);
    let report = relate(&from, "main");
    assert_eq!(report["relation"], "git_ahead");
    assert_eq!(report["git_tip"], git_tip);
    assert_eq!(report["native_only"], 0);
    assert_eq!(report["git_only"], 1);

    fs::write(native.join("local-only"), b"exact native revision").unwrap();
    repo.stage_files(vec!["local-only".parse().unwrap()])
        .unwrap();
    let native_tip = repo
        .commit_staged(
            &main,
            ravel::format::Identity {
                name: b"Fixture".to_vec(),
                email: b"fixture@example.test".to_vec(),
                seconds: 123_456,
                offset_minutes: 0,
            },
            b"native advance".to_vec(),
        )
        .unwrap();
    git(&from, &["branch", "baseline", &base]);
    let expected_git_refs = git(&from, &["show-ref"]);
    fs::write(native.join("local-only"), b"dirty working bytes").unwrap();
    fs::write(from.join("remote-only"), b"dirty Git working bytes").unwrap();
    fs::write(native.join("next"), b"staged and not part of comparison").unwrap();
    repo.stage_files(vec!["next".parse().unwrap()]).unwrap();
    let staged = repo.status(&main, false).unwrap();

    let report = relate(&from, "main");
    assert_eq!(report["relation"], "diverged");
    assert_eq!(report["native_tip"], native_tip.to_string());
    assert_eq!(report["native_only"], 1);
    assert_eq!(report["git_only"], 1);
    assert_eq!(
        report["merge_bases"],
        serde_json::json!([native_base.to_string()])
    );

    let reverse = temp.path().join("native-tip.git");
    ravel::git_exchange::export(&repo, &reverse).unwrap();
    assert_eq!(relate(&reverse, "main")["relation"], "equal");
    let earlier = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .args([
            "--at",
            native.to_str().unwrap(),
            "--json",
            "git",
            "compare",
            from.to_str().unwrap(),
            "--branch",
            "baseline",
            "--against",
            "main",
            "--scratch",
            scratch.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        earlier.status.success(),
        "{}",
        String::from_utf8_lossy(&earlier.stderr)
    );
    let earlier: serde_json::Value = serde_json::from_slice(&earlier.stdout).unwrap();
    assert_eq!(earlier["compare"]["relation"], "native_ahead");
    assert_eq!(earlier["compare"]["git_only"], 0);
    assert_eq!(earlier["compare"]["native_only"], 1);

    let unrelated = source(temp.path(), "unrelated");
    fs::write(unrelated.join("other-root"), b"change the root identity").unwrap();
    git(&unrelated, &["add", "."]);
    git(
        &unrelated,
        &["commit", "--amend", "-m", "an independent root"],
    );
    let report = relate(&unrelated, "main");
    assert_eq!(report["relation"], "unrelated");
    assert_eq!(report["merge_bases"], serde_json::json!([]));
    assert_eq!(report["native_only"], 2);
    assert_eq!(report["git_only"], 1);
    assert_eq!(git(&from, &["show-ref"]), expected_git_refs);
    assert_eq!(repo.read_branch(&main).unwrap(), Some(native_tip));
    assert_eq!(
        serde_json::to_value(repo.status(&main, false).unwrap()).unwrap(),
        serde_json::to_value(staged).unwrap(),
    );
    assert_eq!(
        fs::read(native.join("local-only")).unwrap(),
        b"dirty working bytes"
    );
    assert_eq!(
        fs::read(from.join("remote-only")).unwrap(),
        b"dirty Git working bytes"
    );

    // A good independently translated copy of the same base must not hide a
    // damaged local Commit. Ref inspection still sees the intact descendant.
    let hex = native_base.to_string();
    let local_meta = native
        .join(".ravel/pool/objects")
        .join(&hex[..2])
        .join(&hex[2..]);
    assert!(local_meta.is_file());
    fs::write(local_meta, b"injected local object damage").unwrap();
    let err = ravel::git_exchange::compare_branch(
        &repo,
        &"main".parse().unwrap(),
        &from,
        &main,
        Some(&scratch),
    )
    .unwrap_err();
    assert!(matches!(
        err.kind(),
        std::io::ErrorKind::InvalidData | std::io::ErrorKind::UnexpectedEof
    ));
    assert_eq!(fs::read_dir(&scratch).unwrap().count(), 0);
    assert_eq!(repo.read_branch(&main).unwrap(), Some(native_tip));
}

#[test]
fn git_comparison_keeps_both_maximal_bases_of_a_crisscross_merge() {
    if !external_git() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let from = source(temp.path(), "crisscross");
    let root = git(&from, &["rev-parse", "HEAD"]);
    let tree = git(&from, &["rev-parse", "HEAD^{tree}"]);
    let a = git(&from, &["commit-tree", &tree, "-p", &root, "-m", "fork a"]);
    let b = git(&from, &["commit-tree", &tree, "-p", &root, "-m", "fork b"]);
    let left = git(
        &from,
        &[
            "commit-tree",
            &tree,
            "-p",
            &a,
            "-p",
            &b,
            "-m",
            "merge a then b",
        ],
    );
    let right = git(
        &from,
        &[
            "commit-tree",
            &tree,
            "-p",
            &b,
            "-p",
            &a,
            "-m",
            "merge b then a",
        ],
    );
    git(&from, &["update-ref", "refs/heads/main", &left]);
    git(&from, &["update-ref", "refs/heads/other", &right]);
    let native = temp.path().join("native");
    let main = "main".parse().unwrap();
    ravel::git_exchange::import_branch(&from, &native, &main).unwrap();
    let repo = Repository::open(&native).unwrap();
    let git_bases = git(&from, &["merge-base", "--all", &left, &right]);
    let mut expected: Vec<_> = git_bases
        .lines()
        .map(|id| {
            ravel::git_exchange::mapped_object(&repo, id)
                .unwrap()
                .unwrap()
                .0
                .to_string()
        })
        .collect();
    assert_eq!(expected.len(), 2);
    expected.sort_unstable();
    let other = "other".parse().unwrap();
    let against = "main".parse().unwrap();
    let result = ravel::git_exchange::compare_branch(&repo, &against, &from, &other, None).unwrap();
    assert_eq!(
        result.relation,
        ravel::git_exchange::GitHistoryRelation::Diverged
    );
    assert_eq!(result.git_tip, right);
    assert_eq!((result.native_only, result.git_only), (1, 1));
    assert_eq!(result.merge_bases, expected);
    let scratch = temp.path().join("scratch");
    fs::create_dir(&scratch).unwrap();
    let missing = "missing".parse().unwrap();
    let error =
        ravel::git_exchange::compare_branch(&repo, &against, &from, &missing, Some(&scratch))
            .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    assert_eq!(fs::read_dir(&scratch).unwrap().count(), 0);
}

#[test]
fn unrepresentable_git_commit_names_the_object_and_only_bounded_header_categories() {
    use std::{io::Write, process::Stdio};
    if !external_git() {
        eprintln!("Git executable unavailable: extra-header fixture was not exercised.");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let from = source(temp.path(), "commit-metadata-boundary");
    let parent = git(&from, &["rev-parse", "HEAD"]);
    let tree = git(&from, &["rev-parse", "HEAD^{tree}"]);
    let raw = format!(
        "tree {tree}
parent {parent}
author Fixture <fixture@example.test> 1760000000 +0000
committer Fixture <fixture@example.test> 1760000001 +0000
encoding UTF-8
gpgsig opaque-fixture-value
x-private-fixture-field body-not-for-diagnostics

Fixture
"
    );
    let mut writer = Command::new("git")
        .current_dir(&from)
        .args(["hash-object", "-t", "commit", "-w", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    writer
        .stdin
        .take()
        .unwrap()
        .write_all(raw.as_bytes())
        .unwrap();
    let written = writer.wait_with_output().unwrap();
    assert!(written.status.success());
    let id = String::from_utf8(written.stdout).unwrap();
    let id = id.trim();
    git(&from, &["branch", "supported-prefix", &parent]);
    git(&from, &["update-ref", "refs/heads/main", id]);

    let into = temp.path().join("must-stay-unpublished");
    let error = ravel::git_exchange::import(&from, &into)
        .expect_err("the unsupported metadata cannot be imported");
    assert_eq!(error.kind(), std::io::ErrorKind::Unsupported);
    let message = error.to_string();
    for part in [id, "encoding", "signature metadata", "other extra metadata"] {
        assert!(message.contains(part), "{message}");
    }
    for secret in [
        "opaque-fixture-value",
        "x-private-fixture-field",
        "body-not-for-diagnostics",
    ] {
        assert!(!message.contains(secret), "{message}");
    }
    assert!(Repository::open(&into).is_err());
    let prefix = cli(
        temp.path(),
        &[
            "git",
            "check",
            from.to_str().unwrap(),
            "--branch",
            "supported-prefix",
        ],
    );
    assert_eq!(prefix["check"]["exact_ref_roundtrip"], true);
    assert_eq!(prefix["check"]["selection"]["head"], "supported-prefix");
    assert_eq!(
        git(&from, &["rev-parse", "refs/heads/supported-prefix"]),
        parent
    );
}

#[test]
fn unrepresentable_git_tag_names_the_exact_unsupported_tag_object() {
    if !external_git() {
        eprintln!("Git executable unavailable: tag-object fixture was not exercised.");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let from = source(temp.path(), "tag-metadata-boundary");
    let blob = git(&from, &["rev-parse", "HEAD:blob"]);
    git(
        &from,
        &[
            "tag",
            "-a",
            "non-commit-target",
            "-m",
            "Opaque tag text",
            &blob,
        ],
    );
    let tag = git(&from, &["rev-parse", "refs/tags/non-commit-target"]);
    let into = temp.path().join("must-stay-unpublished");
    let error = ravel::git_exchange::import(&from, &into)
        .expect_err("the unsupported tag target cannot be imported");
    assert_eq!(error.kind(), std::io::ErrorKind::Unsupported);
    let message = error.to_string();
    assert!(message.contains(&tag) && message.contains("non-commit target"));
    assert!(!message.contains("Opaque tag text"));
    assert!(Repository::open(&into).is_err());
}

#[test]
fn populated_git_migration_keeps_native_mode_and_does_not_copy_dirty_work() {
    populated_migration("sha1");
}

#[test]
fn populated_sha256_git_migration_keeps_exact_native_identity() {
    populated_migration("sha256");
}

fn populated_migration(algorithm: &str) {
    if !external_git() {
        eprintln!("Git executable unavailable: populated migration fixture skipped");
        return;
    }
    let t = tempfile::tempdir().unwrap();
    let from = source_with_algorithm(t.path(), "from", algorithm);
    git(&from, &["switch", "-c", "topic"]);
    fs::write(from.join("topic"), b"exact topic\n").unwrap();
    git(&from, &["add", "topic"]);
    // Git retains Unix executable metadata on Windows, but a native checkout
    // cannot faithfully materialize it there. Exercise an ordinary tip.
    #[cfg(not(any(unix, windows)))]
    git(&from, &["update-index", "--chmod=-x", "nested/core"]);
    git(&from, &["commit", "-m", "topic"]);
    let topic = git(&from, &["rev-parse", "HEAD"]);
    git(&from, &["switch", "main"]);
    fs::write(from.join("nested/core"), b"dirty\n").unwrap();
    fs::write(from.join("untracked"), b"private\n").unwrap();

    let into = t.path().join("native");
    let dst = into.to_str().unwrap();
    let src = from.to_str().unwrap();
    let args = [
        "git",
        "import",
        src,
        "--into",
        dst,
        "--branch",
        "topic",
        "--checkout",
    ];
    let imported = cli(t.path(), &args);
    assert_eq!(imported["import"]["algorithm"], algorithm);
    assert_eq!(imported["import"]["head"], "topic");
    assert_eq!(imported["import"]["branches"], 1);
    assert_eq!(imported["import"]["worktree_materialized"], true);
    let mapped = cli(&into, &["git", "map", &topic]);
    assert!(mapped["native"].is_string());
    assert_eq!(
        fs::read(into.join("nested/core")).unwrap(),
        b"original text\n"
    );
    assert_eq!(fs::read(into.join("blob")).unwrap(), b"\0binary\r\n");
    assert_eq!(fs::read(into.join("topic")).unwrap(), b"exact topic\n");
    assert!(!into.join("untracked").exists());
    assert!(
        cli(&into, &["status"])["paths"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_ne!(
            fs::metadata(into.join("nested/core"))
                .unwrap()
                .permissions()
                .mode()
                & 0o111,
            0
        );
    }

    #[cfg(not(any(unix, windows)))]
    {
        let rejected = t.path().join("executable-tip");
        let failed = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .args([
                "git",
                "import",
                src,
                "--into",
                rejected.to_str().unwrap(),
                "--checkout",
            ])
            .output()
            .unwrap();
        assert!(!failed.status.success(), "{failed:?}");
        assert!(
            String::from_utf8_lossy(&failed.stderr).contains("unqualified native file mode"),
            "{failed:?}"
        );
        assert!(!rejected.exists());
    }

    // Existing populated and empty destinations cannot be taken over.
    let occupied = t.path().join("occupied");
    fs::create_dir(&occupied).unwrap();
    for dest in [&into, &occupied] {
        let e = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .args([
                "git",
                "import",
                src,
                "--into",
                dest.to_str().unwrap(),
                "--checkout",
            ])
            .output()
            .unwrap();
        assert!(!e.status.success(), "{e:?}");
    }
    assert_eq!(fs::read_dir(&occupied).unwrap().count(), 0);
    assert_eq!(fs::read(from.join("nested/core")).unwrap(), b"dirty\n");
    assert_eq!(fs::read(from.join("untracked")).unwrap(), b"private\n");
}

#[test]
fn blocker_census_counts_objects_not_references_and_follows_local_history() {
    use std::{io::Write, process::Stdio};
    if !external_git() {
        eprintln!("Git executable unavailable: blocker census fixture was not exercised.");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let from = source(temp.path(), "blocker-census");
    let root = git(&from, &["rev-parse", "HEAD"]);
    let tree = git(&from, &["rev-parse", "HEAD^{tree}"]);
    let blob = git(&from, &["rev-parse", "HEAD:blob"]);

    let write = |kind: &str, body: &str| {
        let mut child = Command::new("git")
            .current_dir(&from)
            .args(["hash-object", "-t", kind, "-w", "--stdin"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(body.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    let metadata = "author Fixture <fixture@example.test> 1760000000 +0000\ncommitter Fixture <fixture@example.test> 1760000001 +0000\n";
    let signed = write(
        "commit",
        &format!(
            "tree {tree}\nparent {root}\n{metadata}gpgsig fake-value-one\ngpgsig-sha256 fake-value-two\n\nfirst\n"
        ),
    );
    let missing_gitlink = "13".repeat(root.len() / 2);
    git(
        &from,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{missing_gitlink},linked"),
        ],
    );
    let gitlink_tree = git(&from, &["write-tree"]);
    let tip = write(
        "commit",
        &format!(
            "tree {gitlink_tree}\nparent {signed}\n{metadata}encoding UTF-8\ngpgsig fixture-secret\nunknown-header dont-show-this\n\nsecond\n"
        ),
    );
    git(&from, &["update-ref", "refs/heads/main", &tip]);
    git(&from, &["update-ref", "refs/heads/second", &tip]);
    assert_eq!(git(&from, &["cat-file", "-t", &blob]), "blob");
    let tag = write(
        "tag",
        &format!(
            "object {blob}\ntype blob\ntag against-content\ntagger Fixture <fixture@example.test> 1760000000 +0000\n\nBody\n"
        ),
    );
    git(&from, &["update-ref", "refs/tags/against-content", &tag]);
    let ref_before = git(&from, &["show-ref"]);
    let report = cli(
        temp.path(),
        &[
            "git",
            "inspect",
            from.to_str().unwrap(),
            "--summarize-blockers",
        ],
    );
    let scan = &report["inspection"];
    assert_eq!(scan["result"], "unsupported_git_metadata");
    assert_eq!(scan["native_import_verified"], false);
    assert_eq!(scan["blockers"]["complete"], true);
    let categories = &scan["blockers"]["categories"];
    for (name, count, first) in [
        ("signature metadata", 2, &tip),
        ("encoding", 1, &tip),
        ("other extra metadata", 1, &tip),
        ("submodule entries", 1, &gitlink_tree),
        ("tag non-commit targets", 1, &tag),
    ] {
        assert_eq!(categories[name]["affected_objects"], count, "{scan}");
        assert_eq!(categories[name]["first_object"], *first);
    }
    let serialized = report.to_string();
    for forbidden in [
        "fixture-secret",
        "fake-value-one",
        "unknown-header",
        "dont-show-this",
        &missing_gitlink,
    ] {
        assert!(!serialized.contains(forbidden), "{serialized}");
    }
    assert_eq!(git(&from, &["show-ref"]), ref_before);
    let old = cli(
        temp.path(),
        &["git", "inspect", from.to_str().unwrap(), "--branch", "main"],
    );
    assert!(old["inspection"].get("blockers").is_none());
    assert_eq!(old["inspection"]["blocker"]["object"], tip);
    let selected = cli(
        temp.path(),
        &[
            "git",
            "inspect",
            from.to_str().unwrap(),
            "--branch",
            "main",
            "--summarize-blockers",
        ],
    );
    assert!(
        selected["inspection"]["blockers"]["categories"]
            .get("tag non-commit targets")
            .is_none()
    );

    let missing_local_tree = "24".repeat(root.len() / 2);
    let malformed = write(
        "commit",
        &format!(
            "tree {missing_local_tree}\nparent {tip}\n{metadata}gpgsig another-fixture\n\nmissing local tree\n"
        ),
    );
    git(
        &from,
        &["update-ref", "refs/heads/missing-local-tree", &malformed],
    );
    let branch = "missing-local-tree".parse().unwrap();
    assert!(
        ravel::git_exchange::inspect_source(&from, Some(&branch))
            .unwrap()
            .blocker
            .is_some()
    );
    assert!(ravel::git_exchange::inspect_source_blockers(&from, Some(&branch)).is_err());
}

#[test]
fn explicit_git_signature_preservation_keeps_exact_same_format_objects() {
    use std::{io::Write, process::Stdio};
    if !external_git() {
        eprintln!("Git executable unavailable: signed-header round trip was not exercised.");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    for (algorithm, other) in [("sha1", "sha256"), ("sha256", "sha1")] {
        let from = source_with_algorithm(temp.path(), algorithm, algorithm);
        // Retain the executable in history but select a portable file mode
        // for the signed checkout exercised on every native platform.
        git(&from, &["update-index", "--chmod=-x", "nested/core"]);
        git(&from, &["commit", "-m", "select portable checkout mode"]);
        let parent = git(&from, &["rev-parse", "HEAD"]);
        let tree = git(&from, &["rev-parse", "HEAD^{tree}"]);
        let write = |extra: &str| {
            let raw = format!(
                "tree {tree}\nparent {parent}\nauthor Fixture <fixture@example.test> 1760000000 +0000\ncommitter Fixture <fixture@example.test> 1760000001 +0000\n{extra}\nSame ordinary metadata\n"
            );
            let mut writer = Command::new("git")
                .current_dir(&from)
                .args(["hash-object", "-t", "commit", "-w", "--stdin"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            writer
                .stdin
                .take()
                .unwrap()
                .write_all(raw.as_bytes())
                .unwrap();
            let written = writer.wait_with_output().unwrap();
            assert!(written.status.success());
            (
                String::from_utf8(written.stdout)
                    .unwrap()
                    .trim()
                    .to_string(),
                raw,
            )
        };
        let (first, first_raw) = write("gpgsig fixture-A\n continuation\n \n final line\n");
        let (second, second_raw) =
            write("gpgsig-sha256 fixture-B\n continuation\ngpgsig fixture-C\n more\n");
        let (ordinary, _) = write("");
        git(&from, &["update-ref", "refs/heads/main", &first]);
        git(
            &from,
            &["update-ref", "refs/heads/other-signature", &second],
        );
        git(&from, &["update-ref", "refs/heads/unsigned", &ordinary]);
        git(&from, &["gc", "--prune=now"]);

        let strict = temp.path().join(format!("strict-{algorithm}"));
        assert_eq!(
            ravel::git_exchange::import(&from, &strict)
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::Unsupported
        );
        assert!(Repository::open(&strict).is_err());
        let native = temp.path().join(format!("native-{algorithm}"));
        let selection =
            ravel::git_exchange::import_preserving_signatures(&from, &native, None, true).unwrap();
        assert_eq!(selection.preserved_signed_commits, 2);
        assert!(selection.worktree_materialized);
        let native_repo = Repository::open(&native).unwrap();
        native_repo.verify(true).unwrap();
        let native_id = |name: &str| {
            native_repo
                .read_branch(&name.parse().unwrap())
                .unwrap()
                .unwrap()
        };
        assert_ne!(native_id("main"), native_id("other-signature"));
        assert_ne!(native_id("main"), native_id("unsigned"));
        assert_ne!(native_id("other-signature"), native_id("unsigned"));

        if cfg!(any(target_os = "linux", target_os = "macos", windows)) {
            let automatic = temp.path().join(format!("automatic-metadata-{algorithm}"));
            let git_source = from.to_str().unwrap();
            let imported = cli(
                temp.path(),
                &[
                    "git",
                    "import",
                    git_source,
                    "--loose",
                    "--into",
                    automatic.to_str().unwrap(),
                ],
            );
            assert_eq!(imported["import"]["preserved_signed_commits"], 2);
            let opened = Repository::open(&automatic).unwrap();
            for name in ["main", "other-signature", "unsigned"] {
                assert_eq!(
                    opened.read_branch(&name.parse().unwrap()).unwrap(),
                    Some(native_id(name))
                );
            }
            let inspection = cli(temp.path(), &["git", "inspect", git_source]);
            assert_eq!(inspection["inspection"]["result"], "metadata_checks_clear");
            assert_eq!(inspection["inspection"]["native_import_verified"], false);
            let rehearsal = cli(temp.path(), &["git", "check", git_source]);
            assert_eq!(rehearsal["check"]["exact_ref_roundtrip"], true);
            assert_eq!(
                rehearsal["check"]["selection"]["preserved_signed_commits"],
                2
            );
            let intentionally_strict = temp.path().join(format!("strict-cli-{algorithm}"));
            let result = Command::new(env!("CARGO_BIN_EXE_ravel"))
                .args(["git", "import", git_source, "--strict-metadata", "--into"])
                .arg(&intentionally_strict)
                .output()
                .unwrap();
            assert!(!result.status.success() && !intentionally_strict.exists());
            assert!(String::from_utf8_lossy(&result.stderr).contains("signature metadata"));
        }

        let into = temp.path().join(format!("roundtrip-{algorithm}"));
        let wrong = temp.path().join(format!("wrong-{algorithm}"));
        let result = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(&native)
            .args(["git", "export", "--algorithm", other, "--into"])
            .arg(&wrong)
            .output()
            .unwrap();
        assert!(!result.status.success() && !wrong.exists());
        assert!(String::from_utf8_lossy(&result.stderr).contains("original Git object format"));
        fs::rename(&from, temp.path().join(format!("offline-{algorithm}"))).unwrap();
        cli(
            &native,
            &[
                "git",
                "export",
                "--algorithm",
                algorithm,
                "--into",
                into.to_str().unwrap(),
            ],
        );
        assert_eq!(git(&into, &["rev-parse", "refs/heads/main"]), first);
        assert_eq!(
            git(&into, &["rev-parse", "refs/heads/other-signature"]),
            second
        );
        assert_eq!(git(&into, &["rev-parse", "refs/heads/unsigned"]), ordinary);
        for (id, expected) in [(first, first_raw), (second, second_raw)] {
            let body = Command::new("git")
                .current_dir(&into)
                .args(["cat-file", "commit", &id])
                .output()
                .unwrap();
            assert!(body.status.success());
            assert_eq!(body.stdout, expected.as_bytes());
        }
    }
}

#[test]
fn git_bridge_reuses_only_the_confirmed_native_boundary_when_old_source_data_is_offline() {
    if !external_git() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    for algorithm in ["sha1", "sha256"] {
        let home = temp.path().join(algorithm);
        fs::create_dir(&home).unwrap();
        let source = source_with_algorithm(&home, "source", algorithm);
        let branch = "main".parse().unwrap();
        let tracking = "upstream".parse().unwrap();
        let old = git(&source, &["rev-parse", "HEAD"]);
        let missing = git(&source, &["rev-parse", "HEAD:blob"]);
        let native = home.join("native");
        fs::create_dir(&native).unwrap();
        let repo = Repository::initialize(&native).unwrap();
        let request = |expected_git, expected_local| ravel::git_exchange::GitBridgeRequest {
            source: &source,
            upstream: &branch,
            expected_git,
            tracking: &tracking,
            expected_local,
            preserve_signed: false,
            preview: false,
        };
        let initial = ravel::git_exchange::fetch_bridge(&repo, &request(&old, None)).unwrap();
        let old_native = initial.native_tip.parse().unwrap();
        assert!(initial.reused_boundary.is_none());
        fs::write(native.join("private"), b"not in any Git object").unwrap();
        git(&source, &["rm", "blob"]);
        fs::write(source.join("new"), b"new independently verified bytes").unwrap();
        git(&source, &["add", "new"]);
        git(
            &source,
            &["commit", "-m", "follow-up after original receipt"],
        );
        let head = git(&source, &["rev-parse", "HEAD"]);
        let loose = source
            .join(".git/objects")
            .join(&missing[..2])
            .join(&missing[2..]);
        fs::rename(loose, home.join("retired-git-source-blob")).unwrap();
        assert!(
            ravel::git_exchange::fetch_bridge(&repo, &request(&head, Some(old_native))).is_err()
        );
        assert_eq!(repo.read_branch(&tracking).unwrap(), Some(old_native));
        let invalid_cut =
            ravel::git_exchange::fetch_bridge_with_boundary(&repo, &request(&old, None));
        assert!(invalid_cut.is_err());
        let update = ravel::git_exchange::fetch_bridge_with_boundary(
            &repo,
            &request(&head, Some(old_native)),
        )
        .unwrap();
        let boundary = update.reused_boundary.unwrap();
        assert_eq!(boundary.git_commit, old);
        assert_eq!(boundary.native_commit, old_native.to_string());
        assert!(boundary.translated_objects > 0);
        assert_eq!(
            repo.read_branch(&tracking).unwrap(),
            Some(update.native_tip.parse().unwrap())
        );
        assert_eq!(
            fs::read(native.join("private")).unwrap(),
            b"not in any Git object"
        );
        cli(&native, &["verify", "--deep"]);
        let returned = home.join("returned.git");
        cli(
            &native,
            &[
                "git",
                "export",
                "--from",
                "branch:upstream",
                "--algorithm",
                algorithm,
                "--into",
                returned.to_str().unwrap(),
            ],
        );
        assert_eq!(git(&returned, &["rev-parse", "HEAD"]), head);
        assert_eq!(git(&returned, &["rev-parse", "HEAD^:blob"]), missing);
        git(&returned, &["fsck", "--strict"]);
    }
}

#[test]
fn reverse_git_map_reports_both_recorded_algorithms_with_donors_offline() {
    if !external_git() {
        eprintln!("Git executable unavailable: reverse Git map was not exercised.");
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let sha1 = source_with_algorithm(root.path(), "sha-one", "sha1");
    let sha256 = source_with_algorithm(root.path(), "sha-two", "sha256");
    let first = git(&sha1, &["rev-parse", "HEAD"]);
    let second = git(&sha256, &["rev-parse", "HEAD"]);
    let native = root.path().join("received");
    cli(
        root.path(),
        &[
            "git",
            "import",
            sha1.to_str().unwrap(),
            "--into",
            native.to_str().unwrap(),
        ],
    );
    let local = Repository::open(&native).unwrap();
    let moved = ravel::git_exchange::fetch_bridge(
        &local,
        &ravel::git_exchange::GitBridgeRequest {
            source: &sha256,
            upstream: &"main".parse().unwrap(),
            expected_git: &second,
            tracking: &"second-format".parse().unwrap(),
            expected_local: None,
            preserve_signed: false,
            preview: false,
        },
    )
    .unwrap();
    let native_id = cli(&native, &["show", "@"])["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(moved.native_tip, native_id);
    fs::rename(&sha1, root.path().join("sha-one-offline")).unwrap();
    fs::rename(&sha256, root.path().join("sha-two-offline")).unwrap();
    let reverse = cli(&native, &["git", "map-native"]);
    assert_eq!(reverse["native"], native_id);
    assert_eq!(reverse["git_mappings"][0]["git"], first);
    assert_eq!(reverse["git_mappings"][0]["algorithm"], "sha1");
    assert_eq!(reverse["git_mappings"][1]["git"], second);
    assert_eq!(reverse["git_mappings"][1]["algorithm"], "sha256");
    assert_eq!(cli(&native, &["git", "map", &second])["native"], native_id);
    let empty = cli(&native, &["git", "map-native", &"ab".repeat(32)]);
    assert!(empty["git_mappings"].as_array().unwrap().is_empty());
    for (algorithm, expected) in [("sha1", first), ("sha256", second)] {
        let exported = root.path().join(algorithm);
        cli(
            &native,
            &[
                "git",
                "export",
                "--algorithm",
                algorithm,
                "--into",
                exported.to_str().unwrap(),
            ],
        );
        assert_eq!(git(&exported, &["rev-parse", "HEAD"]), expected);
        git(&exported, &["fsck", "--strict"]);
    }
}

#[test]
fn pinned_git_bridge_previews_and_advances_only_its_inactive_native_ref() {
    if !external_git() {
        eprintln!("Git executable unavailable: pinned bridge was not exercised.");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let from = source(tmp.path(), "upstream");
    let destination = tmp.path().join("destination");
    fs::create_dir(&destination).unwrap();
    let native = Repository::initialize(&destination).unwrap();
    let main = "main".parse().unwrap();
    let peer = "peer".parse().unwrap();
    let first = git(&from, &["rev-parse", "HEAD"]);
    let open = |git_branch, native_tip, preview| {
        ravel::git_exchange::fetch_bridge(
            &native,
            &ravel::git_exchange::GitBridgeRequest {
                source: &from,
                upstream: &main,
                expected_git: git_branch,
                tracking: &peer,
                expected_local: native_tip,
                preserve_signed: false,
                preview,
            },
        )
    };
    fs::write(destination.join("local"), b"staged local").unwrap();
    native.stage_files(vec!["local".parse().unwrap()]).unwrap();
    fs::write(destination.join("local"), b"dirty local").unwrap();
    let status = serde_json::to_value(native.status(&main, true).unwrap()).unwrap();
    let records = native.verify(true).unwrap().objects;

    let wrong_git = "a".repeat(40);
    assert!(open(&wrong_git, None, true).is_err());
    let preview = open(&first, None, true).unwrap();
    assert_eq!(preview.action, "create");
    assert!(!preview.published);
    assert_eq!(native.read_branch(&peer).unwrap(), None);
    assert_eq!(native.verify(true).unwrap().objects.blobs, records.blobs);
    assert!(
        ravel::git_exchange::mapped_object(&native, &first)
            .unwrap()
            .is_none()
    );
    assert!(
        ravel::git_exchange::fetch_bridge(
            &native,
            &ravel::git_exchange::GitBridgeRequest {
                source: &from,
                upstream: &main,
                expected_git: &first,
                tracking: &main,
                expected_local: None,
                preserve_signed: false,
                preview: false,
            }
        )
        .is_err()
    );

    let first_fetch = open(&first, None, false).unwrap();
    assert!(first_fetch.published);
    assert_eq!(first_fetch.native_tip, preview.native_tip);
    let native_first = first_fetch.native_tip.parse().unwrap();
    assert_eq!(native.read_branch(&peer).unwrap(), Some(native_first));
    assert_eq!(
        ravel::git_exchange::mapped_object(&native, &first)
            .unwrap()
            .unwrap()
            .0,
        native_first
    );
    let repeat = open(&first, Some(native_first), false).unwrap();
    assert_eq!(repeat.action, "unchanged");
    assert!(!repeat.published);

    fs::write(from.join("next"), b"upstream only").unwrap();
    git(&from, &["add", "next"]);
    git(&from, &["commit", "-m", "fast forward"]);
    let second = git(&from, &["rev-parse", "HEAD"]);
    assert!(open(&first, Some(native_first), false).is_err());
    let preview = open(&second, Some(native_first), true).unwrap();
    assert_eq!(preview.action, "fast_forward");
    assert_eq!(native.read_branch(&peer).unwrap(), Some(native_first));
    let accepted = open(&second, Some(native_first), false).unwrap();
    let native_second = accepted.native_tip.parse().unwrap();
    assert_eq!(accepted.native_tip, preview.native_tip);
    assert_eq!(native.read_branch(&peer).unwrap(), Some(native_second));

    git(&from, &["reset", "--hard", &first]);
    fs::write(from.join("other"), b"forked upstream").unwrap();
    git(&from, &["add", "other"]);
    git(&from, &["commit", "-m", "new conflicting line of history"]);
    let diverged = git(&from, &["rev-parse", "HEAD"]);
    for preview in [true, false] {
        let refused = open(&diverged, Some(native_second), preview).unwrap_err();
        assert!(refused.to_string().contains("diverged"));
    }
    assert_eq!(native.read_branch(&peer).unwrap(), Some(native_second));
    assert_eq!(native.read_branch(&main).unwrap(), None);
    assert_eq!(
        serde_json::to_value(native.status(&main, true).unwrap()).unwrap(),
        status
    );
    assert_eq!(fs::read(destination.join("local")).unwrap(), b"dirty local");
    native.verify(true).unwrap();
}

#[cfg(unix)]
#[test]
fn outbound_bridge_updates_only_a_pinned_local_bare_branch() {
    use ravel::{
        format::Identity,
        git_exchange::{GitBridgePushRequest, push_bridge},
        selector::Revision,
    };
    if !external_git() {
        eprintln!("Git executable unavailable: outbound bridge was not exercised.");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let main = "main".parse().unwrap();
    for algorithm in ["sha1", "sha256"] {
        let from = source_with_algorithm(tmp.path(), &format!("checkout-{algorithm}"), algorithm);
        let base = git(&from, &["rev-parse", "HEAD"]);
        let bare = tmp.path().join(format!("bare-{algorithm}"));
        git(
            tmp.path(),
            &[
                "clone",
                "--bare",
                from.to_str().unwrap(),
                bare.to_str().unwrap(),
            ],
        );
        git(&bare, &["pack-refs", "--all"]);
        let into = tmp.path().join(format!("native-{algorithm}"));
        ravel::git_exchange::import_checkout(&from, &into, None).unwrap();
        let native = Repository::open(&into).unwrap();
        let old_native = native.read_branch(&main).unwrap().unwrap();
        fs::write(into.join("transferred"), b"outbound bridge content").unwrap();
        native
            .stage_files(vec!["transferred".parse().unwrap()])
            .unwrap();
        let change = native
            .commit_staged(
                &main,
                Identity {
                    name: b"Fixture".to_vec(),
                    email: b"fixture@example.test".to_vec(),
                    seconds: 1_760_000_000,
                    offset_minutes: 0,
                },
                b"outbound native commit".to_vec(),
            )
            .unwrap();
        let push = |to: &Path, local, expected, preview| {
            push_bridge(
                &native,
                &GitBridgePushRequest {
                    target: to,
                    branch: &main,
                    from: &Revision::Commit(local),
                    expected_native: local,
                    expected_git: expected,
                    preview,
                },
            )
        };
        let physical_before = git(&bare, &["count-objects", "-v"]);
        assert!(push(&from, change, Some(&base), false).is_err());
        assert!(push(&bare, change, None, false).is_err());
        let plan = push(&bare, change, Some(&base), true).unwrap();
        assert!(!plan.published && plan.action == "fast_forward");
        assert_eq!(git(&bare, &["count-objects", "-v"]), physical_before);
        assert_eq!(git(&bare, &["rev-parse", "HEAD"]), base);
        let success = push(&bare, change, Some(&base), false).unwrap();
        assert!(success.published && success.installed_objects > 0);
        assert_eq!(success.git_tip, plan.git_tip);
        assert_eq!(git(&bare, &["rev-parse", "HEAD"]), success.git_tip);
        assert_eq!(
            git(&bare, &["show", "HEAD:transferred"]),
            "outbound bridge content"
        );
        git(&bare, &["fsck", "--full"]);
        assert!(push(&bare, change, Some(&base), false).is_err());
        let retry = push(&bare, change, Some(&success.git_tip), false).unwrap();
        assert!(!retry.published && retry.installed_objects == 0 && retry.action == "unchanged");
        let unchanged = git(&bare, &["count-objects", "-v"]);
        assert!(
            push(&bare, old_native, Some(&success.git_tip), false)
                .unwrap_err()
                .to_string()
                .contains("diverged")
        );
        assert_eq!(git(&bare, &["count-objects", "-v"]), unchanged);
        assert_eq!(git(&from, &["rev-parse", "HEAD"]), base);
        assert_eq!(native.read_branch(&main).unwrap(), Some(change));
        let side = "side".parse().unwrap();
        let separate = push_bridge(
            &native,
            &GitBridgePushRequest {
                target: &bare,
                branch: &side,
                from: &Revision::Commit(old_native),
                expected_native: old_native,
                expected_git: None,
                preview: false,
            },
        )
        .unwrap();
        assert!(separate.published && separate.action == "create");
        assert_eq!(git(&bare, &["rev-parse", "refs/heads/side"]), base);
        assert_eq!(git(&bare, &["rev-parse", "HEAD"]), success.git_tip);
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn git_links_export_only_into_a_fresh_fully_contained_tree() {
    use std::os::unix::fs::symlink;
    if !external_git() {
        eprintln!("Git executable unavailable: exact linked export was not exercised.");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let source = source(home, "git-linked");
    fs::create_dir(source.join("aliases")).unwrap();
    symlink("nested", source.join("directory-link")).unwrap();
    symlink("../blob", source.join("aliases/file-link")).unwrap();
    git(&source, &["add", "directory-link", "aliases/file-link"]);
    git(&source, &["commit", "-m", "safe contained links"]);
    let native = home.join("native-linked");
    cli(
        home,
        &[
            "git",
            "import",
            source.to_str().unwrap(),
            "--into",
            native.to_str().unwrap(),
        ],
    );
    let old_ref = Repository::open(&native).unwrap().branches().unwrap();
    let attempt = |root: &Path, dest: &Path, options: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(root)
            .args(["materialize", "--into"])
            .arg(dest)
            .args(options)
            .output()
            .unwrap()
    };
    let absent = home.join("absent");
    assert!(!attempt(&native, &absent, &[]).status.success());
    assert!(!absent.exists());
    assert!(
        !attempt(
            &native,
            &absent,
            &[
                "--safe-links",
                "--path",
                "directory-link",
                "--path",
                "nested/core"
            ]
        )
        .status
        .success()
    );
    assert!(!absent.exists());
    assert!(
        !attempt(
            &native,
            &absent,
            &["--safe-links", "--path", "aliases/file-link"]
        )
        .status
        .success()
    );
    assert!(!absent.exists());
    let output = home.join("portable-tree");
    let result = cli(
        &native,
        &[
            "materialize",
            "--into",
            output.to_str().unwrap(),
            "--safe-links",
        ],
    );
    assert_eq!(result["linked_export"]["links"], 2);
    assert_eq!(
        fs::read_link(output.join("directory-link")).unwrap(),
        Path::new("nested")
    );
    assert_eq!(
        fs::read_link(output.join("aliases/file-link")).unwrap(),
        Path::new("../blob")
    );
    assert_eq!(
        fs::read(output.join("directory-link/core")).unwrap(),
        b"original text\n"
    );
    assert_eq!(
        fs::read(output.join("aliases/file-link")).unwrap(),
        b"\0binary\r\n"
    );
    assert_eq!(
        Repository::open(&native).unwrap().branches().unwrap(),
        old_ref
    );
    assert!(!output.join(".ravel").exists());
    assert!(
        !attempt(&native, &output, &["--safe-links"])
            .status
            .success()
    );
    let scoped = home.join("scoped-linked");
    let exported = cli(
        &native,
        &[
            "materialize",
            "--into",
            scoped.to_str().unwrap(),
            "--safe-links",
            "--path",
            "directory-link",
            "--path",
            "nested",
        ],
    );
    assert_eq!(exported["linked_export"]["links"], 1);
    assert!(scoped.join("directory-link/core").is_file());
    assert!(!scoped.join("blob").exists());
    let outside = home.join("untouched");
    fs::write(&outside, b"independent fixture stays still").unwrap();
    for (n, target) in [
        "../untouched",
        "nested/../directory-link",
        "aliases",
        "missing/../blob",
        outside.to_str().unwrap(),
    ]
    .iter()
    .enumerate()
    {
        let bad = source.join("bad-link");
        symlink(target, &bad).unwrap();
        git(&source, &["add", "bad-link"]);
        git(
            &source,
            &["commit", "-m", "link that must not be materialized"],
        );
        let inaccessible = home.join(format!("blocked-{n}"));
        cli(
            home,
            &[
                "git",
                "import",
                source.to_str().unwrap(),
                "--into",
                inaccessible.to_str().unwrap(),
            ],
        );
        assert!(
            !attempt(&inaccessible, &absent, &["--safe-links"])
                .status
                .success(),
            "{target}"
        );
        assert!(!absent.exists());
        fs::remove_file(bad).unwrap();
    }
    assert_eq!(
        fs::read(outside).unwrap(),
        b"independent fixture stays still"
    );
}

#[test]
fn linked_git_import_pins_one_attached_branch_from_the_approved_common_repository() {
    if !external_git() {
        eprintln!("Git executable unavailable: linked checkout integration was not exercised.");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let root = source(home, "source");
    git(&root, &["update-index", "--chmod=-x", "nested/core"]);
    git(&root, &["commit", "-m", "ordinary portable mode"]);
    let linked = home.join("linked");
    git(
        &root,
        &[
            "worktree",
            "add",
            "-b",
            "parallel",
            linked.to_str().unwrap(),
        ],
    );
    fs::write(linked.join("independent"), b"exact linked branch").unwrap();
    git(&linked, &["add", "independent"]);
    git(&linked, &["commit", "-m", "linked history"]);
    let tip = git(&linked, &["rev-parse", "HEAD"]);
    fs::write(linked.join("independent"), b"dirty working file").unwrap();
    let other = source(home, "other");
    let rejected = home.join("refused");
    for extra in [
        vec!["--linked-common", other.to_str().unwrap()],
        vec![
            "--linked-common",
            root.to_str().unwrap(),
            "--branch",
            "main",
        ],
        vec![],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .args(["git", "import"])
            .arg(&linked)
            .arg("--into")
            .arg(&rejected)
            .args(extra)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(!rejected.exists());
    }
    let scratch = tempfile::tempdir_in(home).unwrap();
    let checked = cli(
        home,
        &[
            "git",
            "check",
            linked.to_str().unwrap(),
            "--linked-common",
            root.to_str().unwrap(),
            "--branch",
            "parallel",
            "--scratch",
            scratch.path().to_str().unwrap(),
            "--packed",
        ],
    );
    assert_eq!(checked["check"]["exact_ref_roundtrip"], true);
    assert_eq!(checked["check"]["selection"]["head"], "parallel");
    assert_eq!(checked["check"]["selection"]["branches"], 1);
    assert!(fs::read_dir(scratch.path()).unwrap().next().is_none());
    let native = home.join("imported-linked-branch");
    let imported = cli(
        home,
        &[
            "git",
            "import",
            linked.to_str().unwrap(),
            "--linked-common",
            root.to_str().unwrap(),
            "--into",
            native.to_str().unwrap(),
            "--checkout",
        ],
    );
    assert_eq!(imported["import"]["head"], "parallel");
    assert_eq!(imported["import"]["branches"], 1);
    assert_eq!(
        fs::read(native.join("independent")).unwrap(),
        b"exact linked branch"
    );
    let checked = cli(&native, &["verify", "--deep"]);
    assert_eq!(checked["verification"]["branches"], 1);
    assert!(cli(&native, &["git", "map", &tip])["native"].is_string());
    let export = home.join("returned-git");
    cli(
        &native,
        &["git", "export", "--into", export.to_str().unwrap()],
    );
    assert_eq!(git(&export, &["rev-parse", "refs/heads/parallel"]), tip);
    assert_eq!(git(&linked, &["rev-parse", "HEAD"]), tip);
    assert_eq!(
        fs::read(linked.join("independent")).unwrap(),
        b"dirty working file"
    );
}

#[test]
fn detached_linked_git_import_requires_the_exact_unreferenced_head() {
    if !external_git() {
        eprintln!("Git executable unavailable: detached worktree was not exercised.");
        return;
    }
    for algorithm in ["sha1", "sha256"] {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let common = source_with_algorithm(home, "common", algorithm);
        let earlier = git(&common, &["rev-parse", "HEAD"]);
        let linked = home.join("linked");
        git(
            &common,
            &[
                "worktree",
                "add",
                "--detach",
                linked.to_str().unwrap(),
                &earlier,
            ],
        );
        fs::write(linked.join("detached"), b"exact detached Commit bytes").unwrap();
        git(&linked, &["add", "detached"]);
        git(&linked, &["commit", "-m", "detached work"]);
        let pinned = git(&linked, &["rev-parse", "HEAD"]);
        assert_ne!(pinned, earlier);
        assert_eq!(git(&common, &["for-each-ref", "--points-at", &pinned]), "");
        fs::write(
            linked.join("detached"),
            b"dirty bytes not part of the Commit",
        )
        .unwrap();

        let rejected = home.join("rejected");
        let run = |destination: &Path, pin: Option<&str>| {
            let mut command = Command::new(env!("CARGO_BIN_EXE_ravel"));
            command
                .args(["git", "import"])
                .arg(&linked)
                .arg("--linked-common")
                .arg(&common)
                .arg("--into")
                .arg(destination);
            if let Some(pin) = pin {
                command.args(["--from-commit", pin, "--checkout"]);
            }
            command.output().unwrap()
        };
        for pin in [
            None,
            Some(earlier.as_str()),
            Some(&pinned[..12]),
            Some("not-a-git-id"),
        ] {
            assert!(!run(&rejected, pin).status.success());
            assert!(!rejected.exists());
        }
        let scratch = tempfile::tempdir_in(home).unwrap();
        let check = |source: &Path, shared: Option<&Path>, commit: Option<&str>, budget: &str| {
            let mut command = Command::new(env!("CARGO_BIN_EXE_ravel"));
            command
                .args(["--json", "git", "check"])
                .arg(source)
                .arg("--scratch")
                .arg(scratch.path())
                .args(["--packed", "--decoded-byte-budget", budget]);
            if let Some(shared) = shared {
                command.arg("--linked-common").arg(shared);
            }
            if let Some(commit) = commit {
                command.args(["--from-commit", commit]);
            }
            let output = command.output().unwrap();
            assert!(fs::read_dir(scratch.path()).unwrap().next().is_none());
            output
        };
        for commit in [None, Some(earlier.as_str()), Some(&pinned[..12])] {
            assert!(
                !check(&linked, Some(&common), commit, "65536")
                    .status
                    .success()
            );
        }
        assert!(
            !check(&linked, None, Some(&pinned), "65536")
                .status
                .success()
        );
        let too_small = check(&linked, Some(&common), Some(&pinned), "1");
        assert!(!too_small.status.success());
        assert!(String::from_utf8_lossy(&too_small.stderr).contains("decoded input budget"));
        for (source, shared) in [(&linked, Some(common.as_path())), (&common, None)] {
            let exact = check(source, shared, Some(&pinned), "65536");
            assert!(exact.status.success(), "{exact:?}");
            let exact: serde_json::Value = serde_json::from_slice(&exact.stdout).unwrap();
            assert_eq!(exact["check"]["exact_ref_roundtrip"], true);
            assert_eq!(exact["check"]["exact_input_commit"], pinned);
            assert_eq!(exact["check"]["selection"]["algorithm"], algorithm);
            assert_eq!(exact["check"]["selection"]["head"], "main");
            assert_eq!(exact["check"]["selection"]["branches"], 1);
            assert_eq!(exact["check"]["selection"]["tags"], 0);
        }

        let native = home.join("native-detached");
        let imported = run(&native, Some(&pinned));
        assert!(imported.status.success(), "{imported:?}");
        assert_eq!(git(&common, &["rev-parse", "refs/heads/main"]), earlier);
        assert_eq!(git(&linked, &["rev-parse", "HEAD"]), pinned);
        assert_eq!(
            fs::read(linked.join("detached")).unwrap(),
            b"dirty bytes not part of the Commit"
        );
        assert_eq!(
            fs::read(native.join("detached")).unwrap(),
            b"exact detached Commit bytes"
        );

        fs::rename(&linked, home.join("linked-offline")).unwrap();
        fs::rename(&common, home.join("common-offline")).unwrap();
        cli(&native, &["verify", "--deep"]);
        let reverse = home.join("reverse");
        cli(
            &native,
            &[
                "git",
                "export",
                "--algorithm",
                algorithm,
                "--into",
                reverse.to_str().unwrap(),
            ],
        );
        assert_eq!(git(&reverse, &["rev-parse", "HEAD"]), pinned);
        assert_eq!(
            git(
                &reverse,
                &["for-each-ref", "refs/heads", "--format=%(refname)"]
            ),
            "refs/heads/main"
        );
        git(&reverse, &["fsck", "--full", "--strict"]);
    }
}

#[test]
fn shallow_inputs_show_exact_full_history_only_with_an_approved_complete_donor() {
    if !external_git() {
        eprintln!("Git executable unavailable: shallow reconstruction was not exercised.");
        return;
    }
    for format in ["sha1", "sha256"] {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let donor = source_with_algorithm(home, "donor", format);
        for round in 1..=5 {
            fs::write(donor.join("history"), format!("retained round {round}\n")).unwrap();
            git(&donor, &["add", "history"]);
            git(&donor, &["commit", "-m", "independent prior revision"]);
        }
        let expected = git(&donor, &["rev-parse", "HEAD"]);
        let shallow = home.join("shallow");
        git(
            home,
            &[
                "clone",
                "--quiet",
                "--no-local",
                "--depth",
                "2",
                donor.to_str().unwrap(),
                shallow.to_str().unwrap(),
            ],
        );
        assert_eq!(
            git(&shallow, &["rev-parse", "--is-shallow-repository"]),
            "true"
        );
        assert_eq!(git(&shallow, &["rev-list", "--count", "HEAD"]), "2");
        fs::write(donor.join("later"), b"not in the shallow branch pin").unwrap();
        git(&donor, &["add", "later"]);
        git(&donor, &["commit", "-m", "donor advanced independently"]);
        assert_ne!(git(&donor, &["rev-parse", "HEAD"]), expected);
        let refused = home.join("refused");
        let wrong = source_with_algorithm(home, "wrong", format);
        for extra in [vec![], vec!["--complete-donor", wrong.to_str().unwrap()]] {
            let result = Command::new(env!("CARGO_BIN_EXE_ravel"))
                .args(["git", "import"])
                .arg(&shallow)
                .arg("--into")
                .arg(&refused)
                .args(extra)
                .output()
                .unwrap();
            assert!(!result.status.success());
            assert!(!refused.exists());
        }
        let native = home.join("native");
        let report = cli(
            home,
            &[
                "git",
                "import",
                shallow.to_str().unwrap(),
                "--complete-donor",
                donor.to_str().unwrap(),
                "--into",
                native.to_str().unwrap(),
            ],
        );
        assert_eq!(report["import"]["branches"], 1);
        assert_eq!(report["import"]["head"], "main");
        assert_eq!(
            cli(&native, &["verify", "--deep"])["verification"]["objects"]["commits"],
            6
        );
        let returned = home.join("returned");
        cli(
            &native,
            &[
                "git",
                "export",
                "--into",
                returned.to_str().unwrap(),
                "--algorithm",
                format,
            ],
        );
        assert_eq!(git(&returned, &["rev-parse", "HEAD"]), expected);
        assert_eq!(git(&returned, &["rev-list", "--count", "HEAD"]), "6");
        assert_eq!(
            git(&returned, &["rev-parse", "--is-shallow-repository"]),
            "false"
        );
        assert_eq!(git(&shallow, &["rev-parse", "HEAD"]), expected);
        assert_eq!(git(&shallow, &["rev-list", "--count", "HEAD"]), "2");
    }
}

#[test]
fn selected_gitlinks_round_trip_as_typed_independent_pins_without_donor_files() {
    if !external_git() {
        eprintln!("Git executable unavailable: exact submodule-pin integration was not exercised.");
        return;
    }
    for algorithm in ["sha1", "sha256"] {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let donor = source_with_algorithm(home, "donor", algorithm);
        let pin = git(&donor, &["rev-parse", "HEAD"]);
        let origin = source_with_algorithm(home, "origin", algorithm);
        fs::write(
            origin.join(".gitmodules"),
            b"[submodule \"tool\"]\n\tpath = deps/tool\n\turl = ../independent-tool\n",
        )
        .unwrap();
        git(&origin, &["add", ".gitmodules"]);
        git(
            &origin,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("160000,{pin},deps/tool"),
            ],
        );
        git(
            &origin,
            &["commit", "-m", "pin independently owned component"],
        );
        let tip = git(&origin, &["rev-parse", "HEAD"]);
        let unadmitted = home.join("strict");
        let refusal = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .args(["git", "import", "--strict-metadata"])
            .arg(&origin)
            .arg("--into")
            .arg(&unadmitted)
            .output()
            .unwrap();
        assert!(!refusal.status.success());
        assert!(!unadmitted.join(".ravel/READY").exists());
        fs::rename(&donor, home.join("donor-offline")).unwrap();

        let native = home.join("native");
        cli(
            home,
            &[
                "git",
                "import",
                origin.to_str().unwrap(),
                "--into",
                native.to_str().unwrap(),
            ],
        );
        let inspection = cli(home, &["git", "inspect", origin.to_str().unwrap()]);
        assert_eq!(inspection["inspection"]["result"], "metadata_checks_clear");
        let check = cli(home, &["git", "check", origin.to_str().unwrap()]);
        assert_eq!(check["check"]["exact_ref_roundtrip"], true);
        let checkout = home.join("checkout-refused");
        let refusal = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .args(["git", "import", "--checkout"])
            .arg(&origin)
            .arg("--into")
            .arg(&checkout)
            .output()
            .unwrap();
        assert!(!refusal.status.success());
        assert!(!checkout.exists());
        fs::rename(&origin, home.join("origin-offline")).unwrap();
        cli(&native, &["verify", "--deep"]);
        let pins = cli(&native, &["git", "gitlinks"]);
        assert_eq!(pins["gitlinks"].as_array().unwrap().len(), 1);
        assert_eq!(pins["gitlinks"][0]["path"], "deps/tool");
        assert_eq!(pins["gitlinks"][0]["commit"], pin);
        assert_eq!(pins["gitlinks"][0]["algorithm"], algorithm);
        assert!(!native.join("deps/tool").exists());
        let plain = home.join("plain-refused");
        let refused = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(&native)
            .args(["materialize", "--into"])
            .arg(&plain)
            .output()
            .unwrap();
        assert!(!refused.status.success());
        assert!(!plain.exists());

        let nested_donor = home.join("donor-offline");
        // The explicitly authorized donor's branch and working bytes no
        // longer match what the native superproject recorded.
        fs::write(
            nested_donor.join("nested/core"),
            b"newly committed successor",
        )
        .unwrap();
        git(&nested_donor, &["add", "nested/core"]);
        git(
            &nested_donor,
            &["commit", "-m", "successor after the pinned input"],
        );
        fs::write(
            nested_donor.join("nested/core"),
            b"dirty donor must not be imported",
        )
        .unwrap();
        let correct = format!("deps/tool={}", nested_donor.display());
        // A different repository can legitimately hold the same immutable
        // commit. Use an empty same-format donor to prove an actually missing pin.
        let missing_donor = home.join("empty-donor");
        fs::create_dir(&missing_donor).unwrap();
        git(
            &missing_donor,
            &["init", "--bare", &format!("--object-format={algorithm}")],
        );
        let wrong = format!("deps/tool={}", missing_donor.display());
        let misplaced = format!("deps/unbound={}", nested_donor.display());
        let absent = home.join("not-published");
        for extra in [
            vec!["--bind", wrong.as_str()],
            vec!["--bind", misplaced.as_str()],
            vec!["--bind", correct.as_str(), "--donor-budget", "1"],
            vec!["--bind", correct.as_str(), "--bind", correct.as_str()],
        ] {
            let refusal = Command::new(env!("CARGO_BIN_EXE_ravel"))
                .arg("--at")
                .arg(&native)
                .args(["git", "materialize", "--into"])
                .arg(&absent)
                .args(&extra)
                .output()
                .unwrap();
            assert!(!refusal.status.success(), "{extra:?}: {refusal:?}");
            assert!(!absent.exists());
        }
        let bound = home.join("explicit-bound-export");
        let result = cli(
            &native,
            &[
                "git",
                "materialize",
                "--into",
                bound.to_str().unwrap(),
                "--bind",
                &correct,
            ],
        );
        assert_eq!(result["materialized"]["bindings"][0]["git_commit"], pin);
        assert_eq!(
            fs::read(bound.join("deps/tool/nested/core")).unwrap(),
            b"original text\n"
        );
        assert_eq!(
            fs::read(bound.join(".gitmodules")).unwrap(),
            b"[submodule \"tool\"]\n\tpath = deps/tool\n\turl = ../independent-tool\n"
        );
        assert!(!bound.join("deps/tool/.git").exists());
        assert!(!native.join("deps/tool").exists());

        let bundle = home.join("refs.bundle");
        cli(
            &native,
            &["bundle", "write-refs", "--into", bundle.to_str().unwrap()],
        );
        let restored = home.join("restored");
        cli(
            home,
            &[
                "bundle",
                "restore-refs",
                bundle.to_str().unwrap(),
                "--into",
                restored.to_str().unwrap(),
            ],
        );
        let restored_pins = cli(&restored, &["git", "gitlinks"]);
        assert_eq!(pins, restored_pins);
        let wrong = if algorithm == "sha1" {
            "sha256"
        } else {
            "sha1"
        };
        let wrong_output = home.join("wrong-format");
        let refused = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(&restored)
            .args(["git", "export", "--algorithm", wrong, "--into"])
            .arg(&wrong_output)
            .output()
            .unwrap();
        assert!(!refused.status.success());
        assert!(!wrong_output.exists());
        let back = home.join("back");
        cli(
            &restored,
            &[
                "git",
                "export",
                "--algorithm",
                algorithm,
                "--into",
                back.to_str().unwrap(),
            ],
        );
        assert_eq!(git(&back, &["rev-parse", "HEAD"]), tip);
        assert_eq!(
            git(&back, &["ls-tree", "HEAD", "deps/tool"]),
            format!("160000 commit {pin}\tdeps/tool")
        );
        git(&back, &["fsck", "--strict"]);
    }
}

#[test]
fn independent_git_donor_resolves_an_exact_detached_commit_not_the_donor_tip() {
    if !external_git() {
        eprintln!("Git executable unavailable: exact Git pin integration was not exercised.");
        return;
    }
    for format in ["sha1", "sha256"] {
        let temporary = tempfile::tempdir().unwrap();
        let parent = temporary.path();
        let donor = source_with_algorithm(parent, "donor", format);
        let witness = git(&donor, &["rev-parse", "HEAD"]);
        fs::write(donor.join("added-later"), b"new unrelated donor state").unwrap();
        git(&donor, &["add", "added-later"]);
        git(&donor, &["commit", "-m", "independent successor"]);
        let latest = git(&donor, &["rev-parse", "HEAD"]);
        assert_ne!(latest, witness);
        git(&donor, &["checkout", "--quiet", "--detach", &latest]);
        let tree = git(&donor, &["rev-parse", "HEAD^{tree}"]);
        for (n, candidate) in [
            (0, &witness[..12]),
            (1, &tree),
            (2, &"1".repeat(witness.len())),
        ] {
            let bad = parent.join(format!("refused-{n}"));
            let result = Command::new(env!("CARGO_BIN_EXE_ravel"))
                .args(["git", "import"])
                .arg(&donor)
                .args(["--from-commit", candidate, "--into"])
                .arg(&bad)
                .output()
                .unwrap();
            assert!(!result.status.success());
            assert!(!bad.exists());
        }
        let native = parent.join("exact-component");
        let result = cli(
            parent,
            &[
                "git",
                "import",
                donor.to_str().unwrap(),
                "--from-commit",
                &witness,
                "--checkout",
                "--into",
                native.to_str().unwrap(),
            ],
        );
        assert_eq!(result["import"]["head"], "main");
        assert_eq!(result["import"]["branches"], 1);
        assert_eq!(result["import"]["tags"], 0);
        assert_eq!(git(&donor, &["rev-parse", "HEAD"]), latest);
        assert!(!native.join("added-later").exists());
        fs::rename(&donor, parent.join("donor-offline")).unwrap();
        cli(&native, &["verify", "--deep"]);
        let back = parent.join("checked-git");
        cli(
            &native,
            &[
                "git",
                "export",
                "--algorithm",
                format,
                "--into",
                back.to_str().unwrap(),
            ],
        );
        assert_eq!(git(&back, &["rev-parse", "HEAD"]), witness);
        git(&back, &["fsck", "--strict"]);
    }
}

#[test]
fn checkout_keeps_historical_gitlinks_but_never_materializes_live_submodules() {
    if !external_git() {
        eprintln!("Git executable unavailable: historical Gitlink checkout was not exercised.");
        return;
    }
    for algorithm in ["sha1", "sha256"] {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let origin = source_with_algorithm(home, "checkout-history", algorithm);
        let pin = "ab".repeat(if algorithm == "sha1" { 20 } else { 32 });
        git(
            &origin,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("160000,{pin},dep"),
            ],
        );
        git(&origin, &["commit", "-m", "historical independent pin"]);
        let historical = git(&origin, &["rev-parse", "HEAD"]);
        let native = home.join("historical-only");
        let import = || {
            Command::new(env!("CARGO_BIN_EXE_ravel"))
                .args(["--json", "git", "import"])
                .arg(&origin)
                .args(["--preserve-gitlinks", "--checkout", "--into"])
                .arg(&native)
                .output()
                .unwrap()
        };
        let refused = import();
        assert!(!refused.status.success());
        assert!(
            String::from_utf8_lossy(&refused.stderr)
                .contains("unbound independent Git submodule pins")
        );
        assert!(!native.exists());
        git(&origin, &["update-index", "--force-remove", "dep"]);
        fs::write(
            origin.join("ordinary"),
            b"regular file at the supported tip",
        )
        .unwrap();
        git(&origin, &["add", "ordinary"]);
        git(&origin, &["commit", "-m", "tip without submodules"]);
        let tip = git(&origin, &["rev-parse", "HEAD"]);
        let out = import();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(
            fs::read(native.join("ordinary")).unwrap(),
            b"regular file at the supported tip"
        );
        assert!(!native.join("dep").exists());
        fs::rename(&origin, home.join("origin-offline")).unwrap();
        cli(&native, &["verify", "--deep"]);
        let mapped = cli(&native, &["git", "map", &historical]);
        let commit = mapped["native"].as_str().unwrap();
        let pins = cli(&native, &["git", "gitlinks", &format!("commit:{commit}")]);
        assert_eq!(pins["gitlinks"][0]["commit"], pin);
        assert_eq!(pins["gitlinks"][0]["path"], "dep");
        assert!(
            cli(&native, &["git", "gitlinks"])["gitlinks"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        let export = home.join("reverse");
        cli(
            &native,
            &[
                "git",
                "export",
                "--algorithm",
                algorithm,
                "--into",
                export.to_str().unwrap(),
            ],
        );
        assert_eq!(git(&export, &["rev-parse", "HEAD"]), tip);
        assert_eq!(git(&export, &["rev-parse", "HEAD^"]), historical);
        git(&export, &["fsck", "--full", "--strict"]);
    }
}

#[test]
fn scoped_git_sources_preserve_gitlinks_without_opening_submodule_donors() {
    if !external_git() {
        return;
    }
    for algorithm in ["sha1", "sha256"] {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let submodule = source_with_algorithm(home, "submodule", algorithm);
        let pin = git(&submodule, &["rev-parse", "HEAD"]);
        let root = source_with_algorithm(home, "superproject", algorithm);
        let linked = home.join("linked");
        git(
            &root,
            &["worktree", "add", "-b", "pins", linked.to_str().unwrap()],
        );
        git(
            &linked,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("160000,{pin},modules/pin"),
            ],
        );
        git(
            &linked,
            &["commit", "-m", "pin independently stored module"],
        );
        let expected = git(&linked, &["rev-parse", "HEAD"]);
        let shallow = home.join("shallow");
        git(
            home,
            &[
                "clone",
                "--quiet",
                "--no-local",
                "--depth",
                "1",
                "--branch",
                "pins",
                root.to_str().unwrap(),
                shallow.to_str().unwrap(),
            ],
        );
        git(&root, &["gc", "--prune=now"]);
        fs::rename(&submodule, home.join("offline-module")).unwrap();
        let admissions = [(&linked, "--linked-common"), (&shallow, "--complete-donor")];
        let mut saved = Vec::new();
        for (i, (source, authority)) in admissions.into_iter().enumerate() {
            let native = home.join(format!("native-{i}"));
            let args = [
                "git",
                "import",
                source.to_str().unwrap(),
                authority,
                root.to_str().unwrap(),
                "--into",
                native.to_str().unwrap(),
            ];
            for refused_args in [["--strict-metadata"], ["--checkout"]] {
                let out = Command::new(env!("CARGO_BIN_EXE_ravel"))
                    .args(args)
                    .args(refused_args)
                    .output()
                    .unwrap();
                assert!(!out.status.success());
                assert!(!native.exists());
            }
            let report = cli(home, &args);
            assert_eq!(report["import"]["head"], "pins");
            assert_eq!(report["import"]["branches"], 1);
            assert_eq!(report["import"]["worktree_materialized"], false);
            saved.push(native);
        }
        fs::rename(&root, home.join("offline-superproject")).unwrap();
        fs::rename(&linked, home.join("offline-linked")).unwrap();
        fs::rename(&shallow, home.join("offline-shallow")).unwrap();
        for (i, native) in saved.iter().enumerate() {
            assert_eq!(
                cli(native, &["verify", "--deep"])["verification"]["objects"]["commits"],
                2
            );
            let pins = cli(native, &["git", "gitlinks"]);
            assert_eq!(pins["gitlinks"].as_array().unwrap().len(), 1);
            assert_eq!(pins["gitlinks"][0]["commit"], pin);
            assert_eq!(pins["gitlinks"][0]["algorithm"], algorithm);
            let returned = home.join(format!("returned-{i}"));
            cli(
                native,
                &[
                    "git",
                    "export",
                    "--into",
                    returned.to_str().unwrap(),
                    "--algorithm",
                    algorithm,
                ],
            );
            assert_eq!(git(&returned, &["rev-parse", "refs/heads/pins"]), expected);
            git(&returned, &["fsck", "--strict"]);
        }
    }
}

#[test]
fn direct_grouped_git_metadata_composes_with_blob_packs_and_falls_back_for_small_histories() {
    if !external_git() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let source = source(home, "source");
    let tiny = home.join("tiny");
    let receipt = cli(
        home,
        &[
            "git",
            "import",
            source.to_str().unwrap(),
            "--group-metadata",
            "--into",
            tiny.to_str().unwrap(),
        ],
    );
    assert!(receipt["import"]["grouped_metadata"].is_null());
    cli(&tiny, &["verify", "--deep"]);

    for i in 0..530 {
        let dir = source.join(format!("component-{i:04}"));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("file.txt"), format!("independent content {i}\n")).unwrap();
    }
    git(&source, &["add", "."]);
    git(&source, &["commit", "-m", "real unique trees"]);
    let tip = git(&source, &["rev-parse", "HEAD"]);
    let baseline = home.join("loose");
    ravel::git_exchange::import(&source, &baseline).unwrap();
    let grouped = home.join("grouped");
    let receipt = cli(
        home,
        &[
            "git",
            "import",
            source.to_str().unwrap(),
            "--compact-blobs",
            "--group-metadata",
            "--into",
            grouped.to_str().unwrap(),
        ],
    );
    assert_eq!(receipt["import"]["compact_packs"], 1);
    assert!(
        receipt["import"]["grouped_metadata"]["records"]
            .as_u64()
            .unwrap()
            >= 530
    );
    assert_eq!(
        cli(&grouped, &["git", "map", &tip]),
        cli(&baseline, &["git", "map", &tip])
    );
    assert_eq!(
        cli(&grouped, &["verify", "--deep"]),
        cli(&baseline, &["verify", "--deep"])
    );
    let metadata = rusqlite::Connection::open(grouped.join(".ravel/state.sqlite")).unwrap();
    let floor: u32 = metadata
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(floor, 18);
    let returned = home.join("returned.git");
    cli(
        &grouped,
        &["git", "export", "--into", returned.to_str().unwrap()],
    );
    assert_eq!(git(&returned, &["rev-parse", "HEAD"]), tip);
    git(&returned, &["fsck", "--strict"]);
}

#[test]
fn compact_git_import_packs_history_directly_and_preserves_exact_native_and_git_ids() {
    if !external_git() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    for algorithm in ["sha1", "sha256"] {
        let home = temp.path().join(algorithm);
        fs::create_dir(&home).unwrap();
        let source = source_with_algorithm(&home, "source", algorithm);
        let expected = b"compressed retained Git input\n".repeat(512);
        fs::write(source.join("content"), &expected).unwrap();
        git(&source, &["add", "content"]);
        git(&source, &["commit", "-m", "new content"]);
        let tip = git(&source, &["rev-parse", "HEAD"]);
        let blob = git(&source, &["rev-parse", "HEAD:content"]);
        let plain = home.join("plain");
        ravel::git_exchange::import(&source, &plain).unwrap();
        fs::write(source.join("content"), b"uncommitted source bytes").unwrap();
        let compact = home.join("compact");
        let report = cli(
            &home,
            &[
                "git",
                "import",
                source.to_str().unwrap(),
                "--compact-blobs",
                "--checkout",
                "--into",
                compact.to_str().unwrap(),
            ],
        );
        assert_eq!(report["import"]["compact_packs"], 1);
        assert_eq!(fs::read(compact.join("content")).unwrap(), expected);
        let native_tip = cli(&plain, &["git", "map", &tip])["native"].clone();
        assert_eq!(cli(&compact, &["git", "map", &tip])["native"], native_tip);
        let mapped = cli(&compact, &["git", "map", &blob]);
        let id = mapped["native"].as_str().unwrap();
        assert!(
            !compact
                .join(".ravel/pool/objects")
                .join(&id[..2])
                .join(&id[2..])
                .exists()
        );
        let metadata = rusqlite::Connection::open(compact.join(".ravel/state.sqlite")).unwrap();
        let floor: u32 = metadata
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(floor, 17);
        cli(&compact, &["verify", "--deep"]);
        let returned = home.join("returned.git");
        cli(
            &compact,
            &[
                "git",
                "export",
                "--algorithm",
                algorithm,
                "--into",
                returned.to_str().unwrap(),
            ],
        );
        assert_eq!(git(&returned, &["rev-parse", "HEAD"]), tip);
        assert_eq!(git(&returned, &["rev-parse", "HEAD:content"]), blob);
        git(&returned, &["fsck", "--strict"]);
    }
}

#[test]
fn case_distinct_historical_git_names_survive_without_aliasing_a_checkout() {
    use std::{io::Write, process::Stdio};
    if !external_git() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    for algorithm in ["sha1", "sha256"] {
        let home = temp.path().join(algorithm);
        fs::create_dir(&home).unwrap();
        let source = source_with_algorithm(&home, "source", algorithm);
        let base = git(&source, &["rev-parse", "HEAD"]);
        let plain = git(&source, &["rev-parse", "HEAD^{tree}"]);
        let first = git(&source, &["rev-parse", "HEAD:blob"]);
        let second_body = home.join("second-body");
        fs::write(&second_body, b"the second exact spelling").unwrap();
        let second = git(
            &source,
            &["hash-object", "-w", second_body.to_str().unwrap()],
        );
        assert_ne!(first, second);

        let mut maker = Command::new("git")
            .current_dir(&source)
            .arg("mktree")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        write!(
            maker.stdin.take().unwrap(),
            "100644 blob {first}\tNotes.txt\n100644 blob {second}\tnotes.txt\n"
        )
        .unwrap();
        let made = maker.wait_with_output().unwrap();
        assert!(made.status.success());
        let tree = String::from_utf8(made.stdout).unwrap();
        let alias = git(
            &source,
            &[
                "commit-tree",
                tree.trim(),
                "-p",
                &base,
                "-m",
                "both exact historical spellings",
            ],
        );
        let clean = git(
            &source,
            &[
                "commit-tree",
                &plain,
                "-p",
                &alias,
                "-m",
                "portable current tree",
            ],
        );
        git(&source, &["update-ref", "refs/heads/main", &clean, &base]);
        git(&source, &["update-ref", "refs/heads/case-history", &alias]);

        let refused = home.join("refused");
        let expect_denied = |at: &std::path::Path, words: &[&str]| {
            let response = Command::new(env!("CARGO_BIN_EXE_ravel"))
                .arg("--at")
                .arg(at)
                .args(words)
                .output()
                .unwrap();
            assert!(!response.status.success(), "{response:?}");
            let error = String::from_utf8_lossy(&response.stderr).to_lowercase();
            assert!(error.contains("case-alias"), "{response:?}");
        };
        expect_denied(
            &home,
            &[
                "git",
                "import",
                source.to_str().unwrap(),
                "--branch",
                "case-history",
                "--checkout",
                "--into",
                refused.to_str().unwrap(),
            ],
        );
        assert!(!refused.exists());

        let native = home.join("native");
        let imported = cli(
            &home,
            &[
                "git",
                "import",
                source.to_str().unwrap(),
                "--checkout",
                "--into",
                native.to_str().unwrap(),
            ],
        );
        assert_eq!(imported["import"]["preserved_case_aliases"], 1);
        assert!(native.join("blob").is_file());
        assert!(!native.join("Notes.txt").exists());
        cli(&native, &["verify", "--deep"]);
        let original = cli(&native, &["show", "@"])["id"].clone();
        expect_denied(&native, &["switch", "case-history"]);
        assert_eq!(cli(&native, &["show", "@"])["id"], original);
        assert!(!native.join("Notes.txt").exists());

        for (path, blob) in [("Notes.txt", &first), ("notes.txt", &second)] {
            let picked = home.join(format!("only-{blob}"));
            let export = cli(
                &native,
                &[
                    "materialize",
                    "case-history",
                    "--exact-case",
                    "--path",
                    path,
                    "--into",
                    picked.to_str().unwrap(),
                ],
            );
            assert_eq!(export["exact_case_export"]["files"], 1);
            assert_eq!(
                fs::read(picked.join(path)).unwrap(),
                Command::new("git")
                    .current_dir(&source)
                    .args(["cat-file", "blob", blob])
                    .output()
                    .unwrap()
                    .stdout,
            );
        }
        let probe = home.join("one-volume-case-probe");
        fs::create_dir(&probe).unwrap();
        fs::create_dir(probe.join("Upper")).unwrap();
        let supports_both = match fs::create_dir(probe.join("upper")) {
            Ok(()) => true,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => false,
            Err(error) => panic!("could not characterize the destination volume: {error}"),
        };
        let both = home.join("all-case-distinct");
        let response = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(&native)
            .args(["materialize", "case-history", "--exact-case", "--into"])
            .arg(&both)
            .output()
            .unwrap();
        if supports_both {
            assert!(response.status.success(), "{response:?}");
            assert_ne!(
                fs::read(both.join("Notes.txt")).unwrap(),
                fs::read(both.join("notes.txt")).unwrap(),
            );
        } else {
            assert!(!response.status.success(), "{response:?}");
            assert!(!both.exists());
        }

        fs::rename(&source, home.join("offline-source")).unwrap();
        let returned = home.join("returned.git");
        cli(
            &native,
            &[
                "git",
                "export",
                "--algorithm",
                algorithm,
                "--packed",
                "--into",
                returned.to_str().unwrap(),
            ],
        );
        assert_eq!(git(&returned, &["rev-parse", "HEAD"]), clean);
        assert_eq!(git(&returned, &["rev-parse", "case-history"]), alias);
        assert_eq!(
            git(&returned, &["rev-parse", "case-history:Notes.txt"]),
            first
        );
        assert_eq!(
            git(&returned, &["rev-parse", "case-history:notes.txt"]),
            second
        );
        git(&returned, &["fsck", "--full", "--strict"]);
    }
}

#[test]
fn reserved_windows_devices_can_roundtrip_only_as_bare_git_history() {
    use std::{io::Write, process::Stdio};
    if !external_git() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    for algorithm in ["sha1", "sha256"] {
        let home = temp.path().join(algorithm);
        fs::create_dir(&home).unwrap();
        let source = source_with_algorithm(&home, "source", algorithm);
        let old = git(&source, &["rev-parse", "HEAD"]);
        let blob = git(&source, &["rev-parse", "HEAD:blob"]);
        // Feed ordinary Git's tree writer. No filesystem device is accessed,
        // including when this fixture is executed on Windows.
        let mut command = Command::new("git")
            .current_dir(&source)
            .arg("mktree")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        write!(
            command.stdin.take().unwrap(),
            "100644 blob {blob}\taux.c\n100644 blob {blob}\tplain.txt\n"
        )
        .unwrap();
        let tree = command.wait_with_output().unwrap();
        assert!(tree.status.success());
        let tree = String::from_utf8(tree.stdout).unwrap();
        let tip = git(
            &source,
            &[
                "commit-tree",
                tree.trim(),
                "-p",
                &old,
                "-m",
                "retained names",
            ],
        );
        git(&source, &["update-ref", "refs/heads/main", &tip, &old]);
        let strict = home.join("strict");
        let refused = ravel::git_exchange::import(&source, &strict).unwrap_err();
        assert!(refused.to_string().contains("Windows device component"));
        assert!(Repository::open(&strict).is_err());
        let native = home.join("native");
        let report = cli(
            &home,
            &[
                "git",
                "import",
                source.to_str().unwrap(),
                "--preserve-device-names",
                "--into",
                native.to_str().unwrap(),
            ],
        );
        assert_eq!(report["import"]["preserved_device_names"], 1);
        cli(&native, &["verify", "--deep"]);
        let call = |args: &[&str]| {
            Command::new(env!("CARGO_BIN_EXE_ravel"))
                .arg("--at")
                .arg(&native)
                .args(args)
                .output()
                .unwrap()
        };
        let refused_tree = home.join("full-worktree");
        let failure = call(&["materialize", "--into", refused_tree.to_str().unwrap()]);
        assert!(!failure.status.success() && !refused_tree.exists());
        let allowed = home.join("selected-worktree");
        cli(
            &native,
            &[
                "materialize",
                "--path",
                "plain.txt",
                "--into",
                allowed.to_str().unwrap(),
            ],
        );
        assert_eq!(
            fs::read(allowed.join("plain.txt")).unwrap(),
            b"\0binary\r\n"
        );
        assert_eq!(fs::read_dir(&allowed).unwrap().count(), 1);
        let refused_export = home.join("strict-export.git");
        let failure = call(&[
            "git",
            "export",
            "--algorithm",
            algorithm,
            "--into",
            refused_export.to_str().unwrap(),
        ]);
        assert!(!failure.status.success() && !refused_export.exists());
        let returned = home.join("returned.git");
        cli(
            &native,
            &[
                "git",
                "export",
                "--preserve-device-names",
                "--algorithm",
                algorithm,
                "--into",
                returned.to_str().unwrap(),
            ],
        );
        assert_eq!(git(&returned, &["rev-parse", "HEAD"]), tip);
        assert_eq!(
            git(&returned, &["ls-tree", "HEAD"]),
            git(&source, &["ls-tree", "HEAD"])
        );
        git(&returned, &["fsck", "--strict"]);
        let bare = home.join("bridge.git");
        fs::create_dir(&bare).unwrap();
        git(
            &bare,
            &[
                "init",
                "--bare",
                "--object-format",
                algorithm,
                "--initial-branch",
                "main",
            ],
        );
        git(
            &bare,
            &[
                "fetch",
                "--no-tags",
                source.to_str().unwrap(),
                &format!("{old}:refs/heads/main"),
            ],
        );
        let native_id = cli(&native, &["show", "@"])["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let before = git(&bare, &["count-objects", "-v"]);
        let bridge = [
            "git",
            "bridge-push",
            bare.to_str().unwrap(),
            "--branch",
            "main",
            "--expect-native",
            &native_id,
            "--expect-git",
            &old,
        ];
        let mut refused = bridge.to_vec();
        refused.push("--plan");
        let strict = call(&refused);
        assert!(!strict.status.success());
        assert!(String::from_utf8_lossy(&strict.stderr).contains("Windows device"));
        refused.extend(["--preserve-device-names", "--object-budget", "1"]);
        let over = call(&refused);
        assert!(!over.status.success());
        assert!(String::from_utf8_lossy(&over.stderr).contains("budget"));
        let mut admitted = bridge.to_vec();
        admitted.extend(["--preserve-device-names", "--plan"]);
        let planned = cli(&native, &admitted);
        assert_eq!(planned["bridge"]["git_tip"], tip);
        assert_eq!(planned["bridge"]["published"], false);
        assert_eq!(git(&bare, &["count-objects", "-v"]), before);
        assert_eq!(git(&bare, &["rev-parse", "HEAD"]), old);
        #[cfg(unix)]
        {
            let count = planned["bridge"]["verified_objects"]
                .as_u64()
                .unwrap()
                .to_string();
            admitted.pop();
            admitted.extend(["--object-budget", &count]);
            let applied = cli(&native, &admitted);
            assert_eq!(applied["bridge"]["published"], true);
            assert_eq!(git(&bare, &["rev-parse", "HEAD"]), tip);
            git(&bare, &["fsck", "--strict"]);
        }
    }
}

#[test]
fn embedded_git_release_tag_keeps_exact_merge_ancestry_and_survives_native_backup() {
    if !external_git() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let key = temp.path().join("merge-fixture-key");
    let generated = Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-f"])
        .arg(&key)
        .output();
    if generated
        .as_ref()
        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
    {
        return;
    }
    assert!(generated.unwrap().status.success());
    let public = fs::read_to_string(temp.path().join("merge-fixture-key.pub")).unwrap();
    let allowed = temp.path().join("allowed-signers");
    fs::write(&allowed, format!("reviewer@example.test {public}")).unwrap();
    let key_format = format!("user.signingKey={}", key.display());
    let allowed_format = format!("gpg.ssh.allowedSignersFile={}", allowed.display());
    for algorithm in ["sha1", "sha256"] {
        let home = temp.path().join(algorithm);
        fs::create_dir(&home).unwrap();
        let source = source_with_algorithm(&home, "source", algorithm);
        git(&source, &["checkout", "-b", "contributor"]);
        fs::write(source.join("feature"), b"independently reviewed change\n").unwrap();
        git(&source, &["add", "feature"]);
        git(&source, &["commit", "-m", "feature"]);
        let reviewed = git(&source, &["rev-parse", "HEAD"]);
        git(
            &source,
            &[
                "-c",
                "gpg.format=ssh",
                "-c",
                &key_format,
                "tag",
                "-s",
                "-m",
                "reviewed feature",
                "reviewed",
            ],
        );
        git(&source, &["checkout", "main"]);
        fs::write(source.join("baseline"), b"independent main change\n").unwrap();
        git(&source, &["add", "baseline"]);
        git(&source, &["commit", "-m", "baseline"]);
        git(
            &source,
            &[
                "-c",
                "gpg.format=ssh",
                "-c",
                &key_format,
                "-c",
                &allowed_format,
                "merge",
                "--no-ff",
                "--no-edit",
                "-S",
                "reviewed",
            ],
        );
        let tip = git(&source, &["rev-parse", "HEAD"]);
        let raw = git(&source, &["cat-file", "commit", &tip]);
        assert!(raw.contains(&format!("mergetag object {reviewed}\n")));
        assert!(raw.contains("gpgsig"));
        let strict = ravel::git_exchange::import_branch(
            &source,
            &home.join("strict"),
            &"main".parse().unwrap(),
        )
        .unwrap_err();
        assert!(strict.to_string().contains("embedded merge tag"));
        let native = home.join("native");
        let report =
            ravel::git_exchange::import_preserving_signatures(&source, &native, None, false)
                .unwrap();
        assert_eq!(report.preserved_merge_tags, 1);
        assert_eq!(report.preserved_signed_commits, 1);
        let archive = home.join("archive");
        Repository::open(&native)
            .unwrap()
            .archive_refs(&archive)
            .unwrap();
        fs::rename(&source, home.join("offline-source")).unwrap();
        fs::rename(&native, home.join("offline-native")).unwrap();
        let recovered = home.join("recovered");
        cli(
            &home,
            &[
                "bundle",
                "restore-refs",
                archive.to_str().unwrap(),
                "--into",
                recovered.to_str().unwrap(),
            ],
        );
        let show = cli(&recovered, &["show", "branch:main"]);
        assert_eq!(show["git_merge_tags"][0]["name"], "reviewed");
        assert_eq!(show["git_merge_tags"][0]["git_target"], reviewed);
        assert_eq!(show["git_merge_tags"][0]["parent_number"], 2);
        assert_eq!(
            show["git_merge_tags"][0]["native_parent"],
            show["parents"][1]
        );
        let returned = home.join("returned.git");
        cli(&recovered, &["verify", "--deep"]);
        if let Some(previous) = std::env::var_os("RAVEL_PRE_MERGE_TAG_BINARY") {
            let old = Command::new(previous)
                .arg("--at")
                .arg(&recovered)
                .args(["verify", "--deep"])
                .output()
                .unwrap();
            assert!(!old.status.success());
            assert!(
                String::from_utf8_lossy(&old.stderr)
                    .contains("invalid Git commit witness extension")
            );
        }
        cli(
            &recovered,
            &[
                "git",
                "export",
                "--algorithm",
                algorithm,
                "--into",
                returned.to_str().unwrap(),
            ],
        );
        assert_eq!(git(&returned, &["rev-parse", "HEAD"]), tip);
        assert_eq!(git(&returned, &["cat-file", "commit", &tip]), raw);
        git(&returned, &["fsck", "--strict"]);
        git(
            &returned,
            &[
                "-c",
                "gpg.format=ssh",
                "-c",
                &allowed_format,
                "verify-commit",
                &tip,
            ],
        );
        git(
            &returned,
            &[
                "-c",
                "gpg.format=ssh",
                "-c",
                &allowed_format,
                "verify-tag",
                "reviewed",
            ],
        );
    }
}

#[test]
fn git_signed_release_tags_roundtrip_and_verify_independently_after_native_backup() {
    if !external_git() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let key = home.join("synthetic-key");
    let generated = Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-f"])
        .arg(&key)
        .output();
    if generated
        .as_ref()
        .is_err_and(|err| err.kind() == std::io::ErrorKind::NotFound)
    {
        eprintln!("ssh-keygen unavailable; independent signing fixture not exercised");
        return;
    }
    assert!(generated.unwrap().status.success());
    let public = fs::read_to_string(home.join("synthetic-key.pub")).unwrap();
    let allowed = home.join("allowed-signers");
    fs::write(&allowed, format!("reviewer@example.test {public}")).unwrap();

    for (algorithm, other) in [("sha1", "sha256"), ("sha256", "sha1")] {
        let source = source_with_algorithm(home, "source", algorithm);
        let key_format = format!("user.signingKey={}", key.display());
        let allowed_format = format!("gpg.ssh.allowedSignersFile={}", allowed.display());
        git(
            &source,
            &[
                "-c",
                "gpg.format=ssh",
                "-c",
                &key_format,
                "tag",
                "-s",
                "-m",
                "release text",
                "signed-release",
            ],
        );
        git(
            &source,
            &["tag", "-a", "-m", "ordinary annotation", "ordinary"],
        );
        git(
            &source,
            &[
                "-c",
                "gpg.format=ssh",
                "-c",
                &allowed_format,
                "verify-tag",
                "signed-release",
            ],
        );
        let id = git(&source, &["rev-parse", "refs/tags/signed-release"]);
        let tip = git(&source, &["rev-parse", "HEAD"]);
        let object = |root: &Path| {
            let o = Command::new("git")
                .current_dir(root)
                .args(["cat-file", "tag", &id])
                .output()
                .unwrap();
            assert!(o.status.success());
            o.stdout
        };
        let raw = object(&source);
        let native = home.join(format!("strict-{algorithm}"));
        let strict = ravel::git_exchange::import(&source, &native).unwrap_err();
        assert_eq!(strict.kind(), std::io::ErrorKind::Unsupported);
        assert!(Repository::open(&native).is_err());
        let admitted = home.join("admitted");
        let report =
            ravel::git_exchange::import_preserving_signatures(&source, &admitted, None, false)
                .unwrap();
        assert_eq!(report.preserved_signed_tags, 1);
        assert_eq!(report.preserved_signed_commits, 0);
        let repo = Repository::open(&admitted).unwrap();
        let archive = home.join("archive");
        repo.archive_refs(&archive).unwrap();
        drop(repo);
        fs::rename(&source, home.join(format!("offline-source-{algorithm}"))).unwrap();
        fs::rename(&admitted, home.join(format!("offline-native-{algorithm}"))).unwrap();

        let restored = home.join(format!("restored-{algorithm}"));
        cli(
            home,
            &[
                "bundle",
                "restore-refs",
                archive.to_str().unwrap(),
                "--into",
                restored.to_str().unwrap(),
            ],
        );
        cli(&restored, &["verify", "--deep"]);
        let listed = cli(&restored, &["tag", "--show", "signed-release"]);
        let annotation = &listed["tags"][0]["annotation"];
        assert_eq!(annotation["message"], "release text\n");
        assert_eq!(annotation["git_signature"]["source_object"], id);
        assert_eq!(annotation["git_signature"]["trust"], "not_evaluated");
        let wrong = home.join("wrong");
        let mismatched = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(&restored)
            .args(["git", "export", "--algorithm", other, "--into"])
            .arg(&wrong)
            .output()
            .unwrap();
        assert!(!mismatched.status.success() && !wrong.exists());

        let returned = home.join(format!("returned-{algorithm}"));
        cli(
            &restored,
            &[
                "git",
                "export",
                "--algorithm",
                algorithm,
                "--into",
                returned.to_str().unwrap(),
            ],
        );
        assert_eq!(
            git(&returned, &["rev-parse", "refs/tags/signed-release"]),
            id
        );
        assert_eq!(git(&returned, &["rev-parse", "HEAD"]), tip);
        assert_eq!(object(&returned), raw);
        git(
            &returned,
            &[
                "-c",
                "gpg.format=ssh",
                "-c",
                &allowed_format,
                "verify-tag",
                "signed-release",
            ],
        );
        git(&returned, &["fsck", "--strict"]);
        fs::remove_file(&archive).unwrap();
    }
}

#[test]
fn reftable_import_uses_exact_local_refs_without_rewriting_the_git_store() {
    if !external_git() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let home = d.path();
    for algorithm in ["sha1", "sha256"] {
        let source = home.join(format!("table-{algorithm}"));
        fs::create_dir(&source).unwrap();
        let initialized = Command::new("git")
            .current_dir(&source)
            .args([
                "init",
                "--ref-format=reftable",
                &format!("--object-format={algorithm}"),
                "--initial-branch=trunk",
                "-q",
            ])
            .output()
            .unwrap();
        if !initialized.status.success()
            && String::from_utf8_lossy(&initialized.stderr).contains("unknown option")
        {
            eprintln!("Installed Git does not provide native reftable authoring");
            return;
        }
        assert!(
            initialized.status.success(),
            "{}",
            String::from_utf8_lossy(&initialized.stderr)
        );
        fs::write(source.join("tracked"), b"first branch\n").unwrap();
        git(&source, &["add", "tracked"]);
        git(&source, &["commit", "-m", "trunk pinned"]);
        git(&source, &["tag", "-a", "-m", "tag annotation", "release"]);
        git(&source, &["branch", "other"]);
        git(&source, &["switch", "other"]);
        fs::write(source.join("tracked"), b"independent branch\n").unwrap();
        git(&source, &["commit", "-am", "other pinned"]);
        git(&source, &["switch", "trunk"]);
        let refs = git(&source, &["show-ref", "--heads", "--tags"]);
        let other = git(&source, &["rev-parse", "other"]);
        let before = fs::read(source.join(".git/reftable/tables.list")).unwrap();
        let ordinary = home.join(format!("strict-{algorithm}"));
        let assert_denied = |target: &Path, flags: &[&str]| {
            let result = Command::new(env!("CARGO_BIN_EXE_ravel"))
                .args(["git", "import"])
                .arg(&source)
                .arg("--into")
                .arg(target)
                .args(flags)
                .output()
                .unwrap();
            assert!(!result.status.success() && !target.join(".ravel/READY").exists());
            String::from_utf8_lossy(&result.stderr).into_owned()
        };
        assert!(assert_denied(&ordinary, &["--branch", "trunk"]).contains("reftable"));
        let scratch = tempfile::tempdir_in(home).unwrap();
        let check = cli(
            home,
            &[
                "git",
                "check",
                source.to_str().unwrap(),
                "--reftable",
                "--packed",
                "--scratch",
                scratch.path().to_str().unwrap(),
                "--ref-budget",
                "3",
            ],
        );
        assert_eq!(check["check"]["exact_ref_roundtrip"], true);
        assert_eq!(check["check"]["selection"]["algorithm"], algorithm);
        assert_eq!(check["check"]["selection"]["head"], "trunk");
        assert_eq!(check["check"]["selection"]["branches"], 2);
        assert_eq!(check["check"]["selection"]["tags"], 1);
        assert!(fs::read_dir(scratch.path()).unwrap().next().is_none());
        let imported = home.join(format!("imported-{algorithm}"));
        let input = [
            "git",
            "import",
            source.to_str().unwrap(),
            "--reftable",
            "--into",
            imported.to_str().unwrap(),
        ];
        let report = cli(home, &[input.as_slice(), &["--checkout"]].concat());
        assert_eq!(report["import"]["head"], "trunk");
        assert_eq!(report["import"]["branches"], 2);
        assert_eq!(report["import"]["tags"], 1);
        assert_eq!(
            fs::read(imported.join("tracked")).unwrap(),
            b"first branch\n"
        );
        assert_eq!(
            fs::read(source.join(".git/reftable/tables.list")).unwrap(),
            before
        );
        assert_eq!(git(&source, &["show-ref", "--heads", "--tags"]), refs);

        git(&source, &["checkout", "--detach", "trunk"]);
        let detached = home.join(format!("detached-{algorithm}"));
        assert_denied(&detached, &["--reftable"]);
        let exact = home.join(format!("selected-{algorithm}"));
        let selected = cli(
            home,
            &[
                "git",
                "import",
                source.to_str().unwrap(),
                "--reftable",
                "--branch",
                "other",
                "--into",
                exact.to_str().unwrap(),
            ],
        );
        assert_eq!(selected["import"]["head"], "other");
        assert_eq!(selected["import"]["excluded_local_refs"], 2);
        assert!(cli(&exact, &["git", "map", &other])["native"].is_string());

        git(
            &source,
            &["symbolic-ref", "refs/heads/alias", "refs/heads/trunk"],
        );
        assert!(
            assert_denied(&detached, &["--reftable", "--branch", "trunk"]).contains("symbolic")
        );
        let config = source.join(".git/config");
        let mut text = fs::read_to_string(&config).unwrap();
        text.push_str("\n[include]\n path = unused-private-config\n");
        fs::write(&config, text).unwrap();
        assert!(
            assert_denied(&detached, &["--reftable", "--branch", "trunk"]).contains("includes")
        );

        fs::rename(&source, home.join(format!("offline-{algorithm}"))).unwrap();
        let exported = home.join(format!("returned-{algorithm}"));
        cli(&imported, &["verify", "--deep"]);
        cli(
            &imported,
            &[
                "git",
                "export",
                "--algorithm",
                algorithm,
                "--into",
                exported.to_str().unwrap(),
            ],
        );
        assert_eq!(git(&exported, &["show-ref", "--heads", "--tags"]), refs);
        git(&exported, &["fsck", "--strict"]);
        let table = home.join(format!("returned-table-{algorithm}"));
        let table_report = cli(
            &imported,
            &[
                "git",
                "export",
                "--algorithm",
                algorithm,
                "--reftable",
                "--durable",
                "--into",
                table.to_str().unwrap(),
            ],
        );
        assert_eq!(table_report["export"]["ref_storage"], "reftable");
        assert_eq!(git(&table, &["rev-parse", "--show-ref-format"]), "reftable");
        assert_eq!(git(&table, &["show-ref", "--heads", "--tags"]), refs);
        git(&table, &["fsck", "--strict"]);
        let pinned = home.join(format!("returned-pin-{algorithm}"));
        cli(
            &exact,
            &[
                "git",
                "export",
                "--algorithm",
                algorithm,
                "--reftable",
                "--from",
                "@",
                "--branch",
                "pin",
                "--into",
                pinned.to_str().unwrap(),
            ],
        );
        assert_eq!(git(&pinned, &["rev-parse", "HEAD"]), other);
        assert_eq!(
            git(&pinned, &["show-ref", "--heads", "--tags"]),
            format!("{other} refs/heads/pin")
        );
    }
}

#[test]
fn annotated_object_tags_roundtrip_and_extract_after_offline_archive_restore() {
    if !external_git() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    for algorithm in ["sha1", "sha256"] {
        let home = temp.path().join(algorithm);
        fs::create_dir(&home).unwrap();
        let donor = source_with_algorithm(&home, "donor", algorithm);
        git(&donor, &["update-index", "--chmod=-x", "nested/core"]);
        git(&donor, &["commit", "-m", "portable tagged output"]);
        let payload = b"orphaned binary\0\xF8\r\n";
        fs::write(donor.join("untracked-payload"), payload).unwrap();
        let blob = git(&donor, &["hash-object", "-w", "untracked-payload"]);
        git(&donor, &["tag", "-a", "-m", "Exact bytes", "binary", &blob]);
        git(
            &donor,
            &["tag", "-a", "-m", "Directory", "tree", "HEAD^{tree}"],
        );
        git(&donor, &["tag", "-a", "-m", "Nested", "outer", "binary"]);
        git(&donor, &["tag", "-a", "-m", "Ordinary", "standard", "HEAD"]);
        git(&donor, &["pack-refs", "--all", "--prune"]);
        let refs = git(&donor, &["show-ref", "--heads", "--tags"]);
        let denied = home.join("default-refusal");
        let native = home.join("native");
        let import = |target: &Path| {
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_ravel"));
            cmd.args(["git", "import"])
                .arg(&donor)
                .arg("--into")
                .arg(target);
            cmd
        };
        let error = import(&denied).output().unwrap();
        assert!(!error.status.success());
        assert!(String::from_utf8_lossy(&error.stderr).contains("non-commit target"));
        assert!(Repository::open(&denied).is_err());
        let result = import(&native)
            .arg("--preserve-object-tags")
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let archive = home.join("archive");
        cli(
            &native,
            &["bundle", "write-refs", "--into", archive.to_str().unwrap()],
        );
        fs::rename(&donor, home.join("offline-git")).unwrap();
        fs::rename(&native, home.join("offline-native")).unwrap();
        let restored = home.join("restored");
        cli(
            &home,
            &[
                "bundle",
                "restore-refs",
                archive.to_str().unwrap(),
                "--into",
                restored.to_str().unwrap(),
            ],
        );
        cli(&restored, &["verify", "--deep"]);
        for (name, kind) in [("binary", "blob"), ("tree", "tree"), ("outer", "tag")] {
            let tag = cli(&restored, &["tag", "--show", name]);
            assert_eq!(tag["tags"][0]["target_kind"], kind);
            let revision: ravel::selector::Revision = format!("tag:{name}").parse().unwrap();
            let repo = Repository::open(&restored).unwrap();
            assert!(
                repo.inspect_revision(&revision)
                    .unwrap_err()
                    .to_string()
                    .contains("not a Commit")
            );
        }
        let ordinary = cli(&restored, &["tag", "--show", "standard"]);
        assert!(ordinary["tags"][0].get("target_kind").is_none());
        let binary_path = home.join("restored-bytes");
        let extracted = cli(
            &restored,
            &[
                "tag",
                "--extract",
                "outer",
                "--into",
                binary_path.to_str().unwrap(),
            ],
        );
        assert_eq!(extracted["extracted_tag"]["kind"], "blob");
        assert_eq!(fs::read(&binary_path).unwrap(), payload);
        let refused = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(&restored)
            .args(["tag", "--extract", "binary", "--into"])
            .arg(&binary_path)
            .output()
            .unwrap();
        assert!(!refused.status.success());
        assert_eq!(fs::read(&binary_path).unwrap(), payload);
        let tree_path = home.join("restored-tree");
        let extracted = cli(
            &restored,
            &[
                "tag",
                "--extract",
                "tree",
                "--into",
                tree_path.to_str().unwrap(),
            ],
        );
        assert_eq!(extracted["extracted_tag"]["kind"], "tree");
        assert_eq!(fs::read(tree_path.join("blob")).unwrap(), b"\0binary\r\n");
        assert!(tree_path.join("nested/core").is_file());
        assert!(!tree_path.join(".ravel").exists());
        let returned = home.join("returned");
        cli(
            &restored,
            &[
                "git",
                "export",
                "--algorithm",
                algorithm,
                "--into",
                returned.to_str().unwrap(),
            ],
        );
        assert_eq!(git(&returned, &["show-ref", "--heads", "--tags"]), refs);
        let actual = Command::new("git")
            .current_dir(&returned)
            .args(["cat-file", "blob", &blob])
            .output()
            .unwrap();
        assert!(actual.status.success());
        assert_eq!(actual.stdout, payload);
        git(&returned, &["fsck", "--strict"]);
    }
}

#[test]
fn shallow_partial_git_recovers_exact_parents_and_blobs_from_offline_stores() {
    if !external_git() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    for algorithm in ["sha1", "sha256"] {
        let home = temp.path().join(algorithm);
        fs::create_dir(&home).unwrap();
        let upstream = source_with_algorithm(&home, "upstream", algorithm);
        git(&upstream, &["config", "uploadpack.allowFilter", "true"]);
        let old = git(&upstream, &["rev-parse", "HEAD"]);
        fs::write(upstream.join("new"), b"shallow tip content\n").unwrap();
        git(&upstream, &["add", "new"]);
        git(&upstream, &["commit", "-m", "new tip"]);
        let tip = git(&upstream, &["rev-parse", "HEAD"]);
        let expected = git(&upstream, &["rev-list", "HEAD"]);
        for (filter, name) in [(true, "input"), (false, "tip-donor")] {
            let mut args = vec!["clone", "--no-local", "--no-checkout", "--depth=1"];
            if filter {
                args.push("--filter=blob:none");
            }
            args.extend([upstream.to_str().unwrap(), name]);
            git(&home, &args);
        }
        let source = home.join("input");
        let tip_donor = home.join("tip-donor");
        let before_boundary = fs::read(source.join(".git/shallow")).unwrap();
        assert_eq!(String::from_utf8_lossy(&before_boundary).trim(), tip);
        let before_config = fs::read(source.join(".git/config")).unwrap();
        let parent_donor = home.join("parent-donor");
        fs::rename(&upstream, &parent_donor).unwrap();
        git(&parent_donor, &["reset", "--hard", &old]);
        git(
            &parent_donor,
            &["reflog", "expire", "--expire=now", "--all"],
        );
        git(&parent_donor, &["gc", "--prune=now"]);
        assert!(
            !Command::new("git")
                .current_dir(&parent_donor)
                .args(["cat-file", "-e", &tip])
                .status()
                .unwrap()
                .success()
        );
        let import = |into: &Path, args: &[&str]| {
            Command::new(env!("CARGO_BIN_EXE_ravel"))
                .args(["--json", "git", "import"])
                .arg(&source)
                .arg("--into")
                .arg(into)
                .args(args)
                .output()
                .unwrap()
        };
        let rejected = home.join("rejected");
        assert!(!import(&rejected, &[]).status.success());
        for donor in [&tip_donor, &parent_donor] {
            let output = import(
                &rejected,
                &["--local-partial", "--missing-from", donor.to_str().unwrap()],
            );
            assert!(!output.status.success() && !rejected.exists());
            assert!(String::from_utf8_lossy(&output.stderr).contains("no promisor remote"));
        }
        let native = home.join("recovered");
        let result = import(
            &native,
            &[
                "--local-partial",
                "--missing-from",
                tip_donor.to_str().unwrap(),
                "--missing-from",
                parent_donor.to_str().unwrap(),
            ],
        );
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let json: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
        assert!(
            json["import"]["locally_recovered_objects"]
                .as_u64()
                .unwrap()
                >= 2
        );
        assert_eq!(
            fs::read(source.join(".git/shallow")).unwrap(),
            before_boundary
        );
        assert_eq!(fs::read(source.join(".git/config")).unwrap(), before_config);
        assert_eq!(git(&source, &["rev-parse", "HEAD"]), tip);
        let returned = home.join("returned.git");
        cli(&native, &["verify", "--deep"]);
        cli(
            &native,
            &[
                "git",
                "export",
                "--algorithm",
                algorithm,
                "--into",
                returned.to_str().unwrap(),
            ],
        );
        assert_eq!(git(&returned, &["rev-parse", "HEAD"]), tip);
        assert_eq!(git(&returned, &["rev-list", "HEAD"]), expected);
        assert_eq!(git(&returned, &["show", "HEAD:new"]), "shallow tip content");
        git(&returned, &["fsck", "--strict"]);

        let bridged = home.join("bridged");
        fs::create_dir(&bridged).unwrap();
        let repo = Repository::initialize(&bridged).unwrap();
        let incoming = "incoming".parse().unwrap();
        let bridge = |expected_git: &str, extra: &[&str]| {
            Command::new(env!("CARGO_BIN_EXE_ravel"))
                .arg("--json")
                .arg("--at")
                .arg(&bridged)
                .args(["git", "bridge-fetch"])
                .arg(&source)
                .args([
                    "--branch",
                    "main",
                    "--into",
                    "incoming",
                    "--expect-git",
                    expected_git,
                ])
                .args(extra)
                .output()
                .unwrap()
        };
        assert!(!bridge(&tip, &[]).status.success());
        for donor in [&tip_donor, &parent_donor] {
            let denied = bridge(&tip, &["--missing-from", donor.to_str().unwrap()]);
            assert!(!denied.status.success());
            assert!(String::from_utf8_lossy(&denied.stderr).contains("no promisor remote"));
            assert_eq!(repo.read_branch(&incoming).unwrap(), None);
        }
        let approved = [
            "--missing-from",
            tip_donor.to_str().unwrap(),
            "--missing-from",
            parent_donor.to_str().unwrap(),
        ];
        let first = bridge(&tip, &approved);
        assert!(first.status.success(), "{first:?}");
        let first: serde_json::Value = serde_json::from_slice(&first.stdout).unwrap();
        assert!(
            first["bridge"]["locally_recovered_objects"]
                .as_u64()
                .unwrap()
                >= 2
        );
        let previous = repo.read_branch(&incoming).unwrap().unwrap();
        assert_eq!(cli(&native, &["show", "@"])["id"], previous.to_string());
        repo.verify_commit_closure(previous).unwrap();

        // An exact metadata-only successor can be created without fetching
        // the deliberately absent checkout bodies. It still needs the
        // approved local donor for a full verified bridge.
        let tree = git(&source, &["rev-parse", "HEAD^{tree}"]);
        let next = git(
            &source,
            &["commit-tree", &tree, "-p", &tip, "-m", "offline successor"],
        );
        git(&source, &["update-ref", "refs/heads/main", &next, &tip]);
        let prior = previous.to_string();
        let advanced = bridge(
            &next,
            &[
                "--expect-local",
                &prior,
                "--reuse-boundary",
                "--missing-from",
                tip_donor.to_str().unwrap(),
                "--missing-from",
                parent_donor.to_str().unwrap(),
            ],
        );
        assert!(advanced.status.success(), "{advanced:?}");
        let next_value: serde_json::Value = serde_json::from_slice(&advanced.stdout).unwrap();
        assert_eq!(next_value["bridge"]["git_tip"], next);
        assert_eq!(next_value["bridge"]["reused_boundary"]["git_commit"], tip);
        repo.verify(true).unwrap();
        assert_eq!(fs::read(source.join(".git/config")).unwrap(), before_config);
        assert_eq!(
            fs::read(source.join(".git/shallow")).unwrap(),
            before_boundary
        );
        git(&source, &["update-ref", "refs/heads/main", &tip, &next]);

        // Now remove the only advertised local branch and recover two
        // explicit rooted histories together from those same offline stores.
        let ref_set = home.join("approved.json");
        fs::write(
            &ref_set,
            serde_json::json!({
                "schema": 1, "algorithm": algorithm, "head": "approved",
                "branches": [{"name": "approved", "oid": tip}, {"name": "before", "oid": old}]
            })
            .to_string(),
        )
        .unwrap();
        git(&source, &["update-ref", "-d", "refs/heads/main"]);
        assert!(git(&source, &["for-each-ref", "refs/heads"]).is_empty());
        let pinned = home.join("pinned");
        let output = import(
            &pinned,
            &[
                "--local-partial",
                "--ref-set",
                ref_set.to_str().unwrap(),
                "--missing-from",
                tip_donor.to_str().unwrap(),
                "--missing-from",
                parent_donor.to_str().unwrap(),
                "--compact-blobs",
                "--group-metadata",
            ],
        );
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result["import"]["branches"], 2);
        assert_eq!(result["import"]["head"], "approved");
        assert!(
            result["import"]["locally_recovered_objects"]
                .as_u64()
                .unwrap()
                >= 2
        );
        cli(&pinned, &["verify", "--deep"]);
        let reverse = home.join("pinned.git");
        cli(
            &pinned,
            &[
                "git",
                "export",
                "--algorithm",
                algorithm,
                "--into",
                reverse.to_str().unwrap(),
            ],
        );
        assert_eq!(git(&reverse, &["rev-parse", "HEAD"]), tip);
        assert_eq!(git(&reverse, &["rev-parse", "refs/heads/before"]), old);
        assert_eq!(git(&reverse, &["rev-list", "HEAD"]), expected);
        assert_eq!(
            fs::read(source.join(".git/shallow")).unwrap(),
            before_boundary
        );
        assert_eq!(fs::read(source.join(".git/config")).unwrap(), before_config);
        git(&reverse, &["fsck", "--strict"]);
    }
}

#[test]
fn literal_partial_git_clones_import_offline_and_recover_only_exact_missing_objects() {
    if !external_git() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    for algorithm in ["sha1", "sha256"] {
        let home = temp.path().join(algorithm);
        fs::create_dir(&home).unwrap();
        let donor = source_with_algorithm(&home, "donor", algorithm);
        git(&donor, &["config", "uploadpack.allowFilter", "true"]);
        git(&donor, &["checkout", "-b", "incomplete"]);
        fs::write(donor.join("missing-bytes"), b"only in secondary branch\n").unwrap();
        fs::write(
            donor.join("missing-too"),
            b"a distinct independently stored object\n",
        )
        .unwrap();
        git(&donor, &["add", "missing-bytes", "missing-too"]);
        git(&donor, &["commit", "-m", "independent work"]);
        let missing = git(&donor, &["rev-parse", "HEAD:missing-bytes"]);
        git(&donor, &["checkout", "main"]);
        git(&donor, &["tag", "-a", "-m", "stable", "stable", "main"]);
        let refs = git(&donor, &["show-ref", "--heads", "--tags"]);
        git(
            &home,
            &[
                "clone",
                "--no-local",
                "--no-checkout",
                "--filter=blob:none",
                donor.to_str().unwrap(),
                "partial",
            ],
        );
        let partial = home.join("partial");
        git(&partial, &["branch", "incomplete", "origin/incomplete"]);
        assert!(
            fs::read_dir(partial.join(".git/objects/pack"))
                .unwrap()
                .any(|row| {
                    row.unwrap()
                        .path()
                        .extension()
                        .is_some_and(|ext| ext == "promisor")
                })
        );
        // Supply only the healthy main branch's two Bodies, not any other ref's data.
        for (path, expected) in [
            ("blob", &b"\0binary\r\n"[..]),
            ("nested/core", &b"original text\n"[..]),
        ] {
            let staged = home.join("manual-hydration");
            fs::write(&staged, expected).unwrap();
            assert_eq!(
                git(&partial, &["hash-object", "-w", staged.to_str().unwrap()]),
                git(&donor, &["rev-parse", &format!("main:{path}")])
            );
        }
        let cache_names = ["approved-cache-a", "approved-cache-b"];
        for (name, path) in cache_names
            .into_iter()
            .zip(["missing-bytes", "missing-too"])
        {
            git(
                &home,
                &[
                    "clone",
                    "--no-local",
                    "--no-checkout",
                    "--filter=blob:none",
                    donor.to_str().unwrap(),
                    name,
                ],
            );
            let cache = home.join(name);
            let file = home.join("donated-object");
            let bytes = Command::new("git")
                .current_dir(&donor)
                .args(["show", &format!("incomplete:{path}")])
                .output()
                .unwrap();
            assert!(bytes.status.success());
            fs::write(&file, bytes.stdout).unwrap();
            assert_eq!(
                git(&cache, &["hash-object", "-w", file.to_str().unwrap()]),
                git(&donor, &["rev-parse", &format!("incomplete:{path}")])
            );
        }
        let remote = home.join("approved-donor");
        fs::rename(&donor, &remote).unwrap(); // Configured origin can no longer serve the clone.
        let pack_snapshot = |root: &Path| {
            let mut entries: Vec<_> = fs::read_dir(root.join(".git/objects/pack"))
                .unwrap()
                .map(|entry| {
                    let entry = entry.unwrap();
                    (entry.file_name(), fs::read(entry.path()).unwrap())
                })
                .collect();
            entries.sort();
            entries
        };
        let packs = pack_snapshot(&partial);
        let config = fs::read(partial.join(".git/config")).unwrap();
        let attempted = |target: &Path, extra: &[&str]| {
            Command::new(env!("CARGO_BIN_EXE_ravel"))
                .args(["--json", "git", "import"])
                .arg(&partial)
                .arg("--into")
                .arg(target)
                .args(extra)
                .output()
                .unwrap()
        };
        let strict = home.join("strict");
        let denied = attempted(&strict, &[]);
        assert!(!denied.status.success() && !strict.exists());
        let full = home.join("full");
        let incomplete = attempted(&full, &["--local-partial"]);
        assert!(!incomplete.status.success() && !full.exists());
        let error = String::from_utf8_lossy(&incomplete.stderr);
        assert!(
            error.contains(&missing) && error.contains("no promisor remote"),
            "{error}"
        );

        let scoped = home.join("scoped");
        let local = attempted(&scoped, &["--local-partial", "--branch", "main"]);
        assert!(
            local.status.success(),
            "{}",
            String::from_utf8_lossy(&local.stderr)
        );
        let report: serde_json::Value = serde_json::from_slice(&local.stdout).unwrap();
        assert_eq!(report["import"]["branches"], 1);
        assert_eq!(report["import"]["excluded_local_refs"], 2);
        assert!(report["import"].get("locally_recovered_objects").is_none());
        cli(&scoped, &["verify", "--deep"]);

        let empty = home.join("empty.git");
        git(
            &home,
            &[
                "init",
                "--bare",
                &format!("--object-format={algorithm}"),
                empty.to_str().unwrap(),
            ],
        );
        let insufficient = attempted(
            &full,
            &["--local-partial", "--missing-from", empty.to_str().unwrap()],
        );
        assert!(!insufficient.status.success() && !full.exists());
        let recovered = attempted(
            &full,
            &[
                "--local-partial",
                "--missing-from",
                remote.to_str().unwrap(),
            ],
        );
        assert!(
            recovered.status.success(),
            "{}",
            String::from_utf8_lossy(&recovered.stderr)
        );
        let report: serde_json::Value = serde_json::from_slice(&recovered.stdout).unwrap();
        assert_eq!(report["import"]["locally_recovered_objects"], 2);
        assert_eq!(report["import"]["branches"], 2);
        assert_eq!(report["import"]["tags"], 1);
        assert_eq!(pack_snapshot(&partial), packs);
        assert_eq!(fs::read(partial.join(".git/config")).unwrap(), config);
        assert!(!donor.exists());
        let caches = cache_names.map(|name| home.join(name));
        let cache_bytes = caches.each_ref().map(|cache| {
            (
                pack_snapshot(cache),
                fs::read(cache.join(".git/config")).unwrap(),
            )
        });
        let stitched = home.join("stitched");
        let first = caches[0].to_str().unwrap();
        let second = caches[1].to_str().unwrap();
        assert!(
            !attempted(&stitched, &["--local-partial", "--missing-from", first])
                .status
                .success()
        );
        assert!(!stitched.exists());
        assert!(
            !attempted(
                &stitched,
                &[
                    "--local-partial",
                    "--missing-from",
                    first,
                    "--missing-from",
                    first
                ]
            )
            .status
            .success()
        );
        assert!(!stitched.exists());
        let scratch = tempfile::tempdir_in(&home).unwrap();
        let rehearsal = |donors: &[&str], budget: &str| {
            let mut command = Command::new(env!("CARGO_BIN_EXE_ravel"));
            command
                .args(["--json", "git", "check"])
                .arg(&partial)
                .arg("--scratch")
                .arg(scratch.path())
                .args([
                    "--local-partial",
                    "--packed",
                    "--decoded-byte-budget",
                    budget,
                ]);
            for donor in donors {
                command.args(["--missing-from", donor]);
            }
            let output = command.output().unwrap();
            assert!(fs::read_dir(scratch.path()).unwrap().next().is_none());
            output
        };
        let denied = rehearsal(&[first], "65536");
        assert!(!denied.status.success());
        assert!(String::from_utf8_lossy(&denied.stderr).contains("no promisor remote"));
        let denied = rehearsal(&[first, second], "1");
        assert!(!denied.status.success());
        assert!(String::from_utf8_lossy(&denied.stderr).contains("decoded input budget"));
        let exact = rehearsal(&[first, second], "65536");
        assert!(
            exact.status.success(),
            "{}",
            String::from_utf8_lossy(&exact.stderr)
        );
        let exact: serde_json::Value = serde_json::from_slice(&exact.stdout).unwrap();
        assert_eq!(exact["check"]["exact_ref_roundtrip"], true);
        assert_eq!(exact["check"]["selection"]["locally_recovered_objects"], 2);
        assert_eq!(exact["check"]["selection"]["branches"], 2);
        assert_eq!(exact["check"]["selection"]["tags"], 1);

        let combined = attempted(
            &stitched,
            &[
                "--local-partial",
                "--missing-from",
                first,
                "--missing-from",
                second,
            ],
        );
        assert!(
            combined.status.success(),
            "{}",
            String::from_utf8_lossy(&combined.stderr)
        );
        let combined: serde_json::Value = serde_json::from_slice(&combined.stdout).unwrap();
        assert_eq!(combined["import"]["locally_recovered_objects"], 2);
        for (index, cache) in caches.iter().enumerate() {
            assert_eq!(pack_snapshot(cache), cache_bytes[index].0);
            assert_eq!(
                fs::read(cache.join(".git/config")).unwrap(),
                cache_bytes[index].1
            );
            fs::rename(cache, home.join(format!("cache-{index}-offline"))).unwrap();
        }
        cli(&stitched, &["verify", "--deep"]);
        let combined_return = home.join("combined-return");
        cli(
            &stitched,
            &[
                "git",
                "export",
                "--algorithm",
                algorithm,
                "--into",
                combined_return.to_str().unwrap(),
            ],
        );
        assert_eq!(
            git(&combined_return, &["show-ref", "--heads", "--tags"]),
            refs
        );
        git(&combined_return, &["fsck", "--strict"]);
        fs::rename(&partial, home.join("offline-partial")).unwrap();
        fs::rename(&remote, home.join("offline-donor")).unwrap();
        cli(&full, &["verify", "--deep"]);
        let returned = home.join("returned");
        cli(
            &full,
            &[
                "git",
                "export",
                "--algorithm",
                algorithm,
                "--into",
                returned.to_str().unwrap(),
            ],
        );
        assert_eq!(git(&returned, &["show-ref", "--heads", "--tags"]), refs);
        git(&returned, &["fsck", "--strict"]);
    }
}

#[test]
fn git_legacy_message_encoding_and_exact_bytes_survive_native_archive_roundtrip() {
    if !external_git() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    for algorithm in ["sha1", "sha256"] {
        let home = temp.path().join(algorithm);
        fs::create_dir(&home).unwrap();
        let donor = source_with_algorithm(&home, "donor", algorithm);
        let message = b"Caf\xE9: ao\xFBt\n\nExact original bytes.\n";
        let message_path = home.join("message.txt");
        fs::write(&message_path, message).unwrap();
        let command = Command::new("git")
            .current_dir(&donor)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", home.join("no-global"))
            .env("GIT_AUTHOR_NAME", "Writer")
            .env("GIT_AUTHOR_EMAIL", "writer@example.test")
            .env("GIT_COMMITTER_NAME", "Reviewer")
            .env("GIT_COMMITTER_EMAIL", "reviewer@example.test")
            .env("GIT_AUTHOR_DATE", "1760000000 +0530")
            .env("GIT_COMMITTER_DATE", "1760000001 -0400")
            .args([
                "-c",
                "i18n.commitEncoding=ISO-8859-1",
                "-c",
                "commit.gpgSign=false",
                "commit",
                "--allow-empty",
                "--file",
            ])
            .arg(&message_path)
            .output()
            .unwrap();
        assert!(
            command.status.success(),
            "{}",
            String::from_utf8_lossy(&command.stderr)
        );
        let tip = git(&donor, &["rev-parse", "HEAD"]);
        let raw_commit = |root: &Path| {
            let result = Command::new("git")
                .current_dir(root)
                .args(["cat-file", "commit", &tip])
                .output()
                .unwrap();
            assert!(result.status.success());
            result.stdout
        };
        let exact = raw_commit(&donor);
        assert!(
            exact
                .windows(b"encoding ISO-8859-1\n".len())
                .any(|row| row == b"encoding ISO-8859-1\n")
        );
        assert!(exact.ends_with(message));
        let strict = home.join("strict");
        let error = ravel::git_exchange::import(&donor, &strict).unwrap_err();
        assert!(error.to_string().contains("encoding"));
        assert!(Repository::open(&strict).is_err());
        let native = home.join("native");
        let mut args = vec![
            "git",
            "import",
            donor.to_str().unwrap(),
            "--into",
            native.to_str().unwrap(),
        ];
        if !cfg!(any(target_os = "linux", target_os = "macos", windows)) {
            args.push("--preserve-encoding");
        }
        let report = cli(&home, &args);
        assert_eq!(report["import"]["preserved_encoded_commits"], 1);
        assert!(report["import"].get("preserved_signed_commits").is_none());
        let archive = home.join("archive");
        cli(
            &native,
            &["bundle", "write-refs", "--into", archive.to_str().unwrap()],
        );
        fs::rename(&donor, home.join("offline-donor")).unwrap();
        fs::rename(&native, home.join("offline-native")).unwrap();
        let restored = home.join("restored");
        cli(
            &home,
            &[
                "bundle",
                "restore-refs",
                archive.to_str().unwrap(),
                "--into",
                restored.to_str().unwrap(),
            ],
        );
        cli(&restored, &["verify", "--deep"]);
        let show = cli(&restored, &["show", "@"]);
        assert_eq!(show["source_encoding"], "ISO-8859-1");
        assert_eq!(show["message_bytes"], serde_json::json!(&message[..]));
        assert!(show["message"].as_str().unwrap().starts_with("Café: août"));
        let returned = home.join("returned");
        cli(
            &restored,
            &[
                "git",
                "export",
                "--algorithm",
                algorithm,
                "--into",
                returned.to_str().unwrap(),
            ],
        );
        assert_eq!(git(&returned, &["rev-parse", "HEAD"]), tip);
        assert_eq!(raw_commit(&returned), exact);
        assert!(
            git(&returned, &["log", "-1", "--encoding=UTF-8", "--format=%s"])
                .starts_with("Café: août")
        );
        git(&returned, &["fsck", "--strict"]);
    }
}

#[test]
fn pinned_ref_set_preserves_selected_divergent_branches_and_release_tag_after_refs_move() {
    if !external_git() {
        return;
    }
    for algorithm in ["sha1", "sha256"] {
        let temp = tempfile::tempdir().unwrap();
        let from = source_with_algorithm(temp.path(), "source", algorithm);
        let ancestor = git(&from, &["rev-parse", "HEAD"]);
        git(&from, &["branch", "topic"]);
        git(&from, &["commit", "--allow-empty", "-m", "release"]);
        let stable = git(&from, &["rev-parse", "HEAD"]);
        git(&from, &["tag", "-a", "release", "-m", "reviewed"]);
        let tag = git(&from, &["rev-parse", "refs/tags/release"]);
        git(&from, &["switch", "topic"]);
        git(&from, &["commit", "--allow-empty", "-m", "topic"]);
        let topic = git(&from, &["rev-parse", "HEAD"]);
        git(&from, &["pack-refs", "--all"]);
        let capture = cli(
            temp.path(),
            &[
                "git",
                "capture-ref-set",
                from.to_str().unwrap(),
                "--head",
                "main",
                "--branch",
                "topic",
                "--tag",
                "release",
            ],
        );
        assert_eq!(
            capture,
            serde_json::json!({
                "schema": 1, "algorithm": algorithm, "head": "main",
                "branches": [{"name": "main", "oid": stable}, {"name": "topic", "oid": topic}],
                "tags": [{"name": "release", "oid": tag}],
            })
        );
        let missing = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .args(["git", "capture-ref-set"])
            .arg(&from)
            .args(["--head", "main", "--tag", "no-local-tag"])
            .output()
            .unwrap();
        assert!(!missing.status.success());
        assert!(missing.stdout.is_empty());
        git(&from, &["switch", "--detach", &ancestor]);
        git(&from, &["branch", "-f", "main", &ancestor]);
        git(&from, &["branch", "-D", "topic"]);
        git(&from, &["tag", "-d", "release"]);
        git(&from, &["repack", "-a", "-d"]);
        let mut pins = capture;
        pins["head"] = "release/general".into();
        pins["branches"][0]["name"] = "release/general".into();
        pins["branches"][1]["name"] = "review/topic".into();
        let manifest = temp.path().join("refs.json");
        fs::write(&manifest, pins.to_string()).unwrap();
        let scratch = tempfile::tempdir_in(temp.path()).unwrap();
        let check = |budget: &str| {
            let output = Command::new(env!("CARGO_BIN_EXE_ravel"))
                .args(["--json", "git", "check"])
                .arg(&from)
                .arg("--ref-set")
                .arg(&manifest)
                .arg("--scratch")
                .arg(scratch.path())
                .args(["--packed", "--ref-budget", budget])
                .output()
                .unwrap();
            assert!(fs::read_dir(scratch.path()).unwrap().next().is_none());
            output
        };
        let denied = check("2");
        assert!(!denied.status.success());
        assert!(String::from_utf8_lossy(&denied.stderr).contains("ref"));
        let checked = check("3");
        assert!(
            checked.status.success(),
            "{}",
            String::from_utf8_lossy(&checked.stderr)
        );
        let checked: serde_json::Value = serde_json::from_slice(&checked.stdout).unwrap();
        assert_eq!(checked["check"]["exact_ref_roundtrip"], true);
        assert_eq!(checked["check"]["selection"]["head"], "release/general");
        assert_eq!(checked["check"]["selection"]["branches"], 2);
        assert_eq!(checked["check"]["selection"]["tags"], 1);
        let native = temp.path().join("native");
        let import = cli(
            temp.path(),
            &[
                "git",
                "import",
                from.to_str().unwrap(),
                "--ref-set",
                manifest.to_str().unwrap(),
                "--compact-blobs",
                "--into",
                native.to_str().unwrap(),
            ],
        );
        assert_eq!(import["import"]["branches"], 2);
        assert_eq!(import["import"]["tags"], 1);
        assert_eq!(import["import"]["head"], "release/general");
        Repository::open(&native).unwrap().verify(true).unwrap();
        let target = temp.path().join("back.git");
        cli(
            &native,
            &[
                "git",
                "export",
                "--algorithm",
                algorithm,
                "--into",
                target.to_str().unwrap(),
            ],
        );
        assert_eq!(
            git(&target, &["symbolic-ref", "HEAD"]),
            "refs/heads/release/general"
        );
        assert_eq!(
            git(&target, &["rev-parse", "refs/heads/release/general"]),
            stable
        );
        assert_eq!(
            git(&target, &["rev-parse", "refs/heads/review/topic"]),
            topic
        );
        assert_eq!(git(&target, &["rev-parse", "refs/tags/release"]), tag);
        git(&target, &["fsck", "--strict"]);

        let original = pins.clone();
        for bad in [
            "missing-head",
            "duplicate",
            "prefix",
            "case",
            "absent-id",
            "tag-as-branch",
        ] {
            pins = original.clone();
            match bad {
                "missing-head" => pins["head"] = "not-selected".into(),
                "duplicate" => pins["branches"][1]["name"] = "release/general".into(),
                "prefix" => pins["branches"][1]["name"] = "release".into(),
                "case" => pins["branches"][1]["name"] = "Release/other".into(),
                "absent-id" => pins["branches"][1]["oid"] = "1".repeat(topic.len()).into(),
                "tag-as-branch" => pins["branches"][1]["oid"] = tag.clone().into(),
                _ => unreachable!(),
            }
            fs::write(&manifest, pins.to_string()).unwrap();
            let blocked = temp.path().join(format!("refused-{bad}"));
            let result = ravel::git_exchange::import_pinned_ref_set(
                &from,
                &blocked,
                &manifest,
                Default::default(),
            );
            assert!(result.is_err(), "unexpected success for {bad}");
            assert!(!blocked.exists(), "unexpected publication for {bad}");
        }
    }
}

#[cfg(unix)]
#[test]
fn outbound_git_bridge_streams_exact_large_blobs_under_a_separate_budget() {
    use std::io::{Seek, SeekFrom, Write};
    if !external_git() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let source = source_with_algorithm(temp.path(), "origin", "sha256");
    let path = source.join("large.bin");
    let mut body = fs::File::create(&path).unwrap();
    const SIZE: u64 = (65 << 20) + 73;
    body.set_len(SIZE).unwrap();
    body.seek(SeekFrom::Start(SIZE - 4)).unwrap();
    body.write_all(b"tail").unwrap();
    drop(body);
    git(&source, &["add", "large.bin"]);
    git(&source, &["commit", "-m", "large"]);
    let tip = git(&source, &["rev-parse", "HEAD"]);
    let native = temp.path().join("native");
    cli(
        temp.path(),
        &[
            "git",
            "import",
            source.to_str().unwrap(),
            "--from-commit",
            &tip,
            "--large-blob-budget",
            &SIZE.to_string(),
            "--into",
            native.to_str().unwrap(),
        ],
    );
    let native_id = Repository::open(&native)
        .unwrap()
        .inspect_revision(&ravel::selector::Revision::Current)
        .unwrap()
        .id
        .to_string();
    let receiver = temp.path().join("receiver.git");
    fs::create_dir(&receiver).unwrap();
    git(
        &receiver,
        &[
            "init",
            "--bare",
            "--object-format=sha256",
            "--initial-branch=main",
        ],
    );
    let run = |expected: &[&str], budget: Option<u64>, plan: bool| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ravel"));
        cmd.args(["--json", "--at"])
            .arg(&native)
            .args(["git", "bridge-push"])
            .arg(&receiver)
            .args(["--branch", "main", "--expect-native", &native_id])
            .args(expected);
        if let Some(n) = budget {
            cmd.args(["--large-blob-budget", &n.to_string()]);
        }
        if plan {
            cmd.arg("--plan");
        }
        cmd.output().unwrap()
    };
    let error = |output: std::process::Output| {
        assert!(!output.status.success());
        String::from_utf8(output.stderr).unwrap()
    };
    assert!(error(run(&["--expect-absent"], None, false)).contains("export size bound"));
    assert!(
        error(run(&["--expect-absent"], Some(SIZE - 1), false)).contains("approved byte budget")
    );
    assert_eq!(
        git(&receiver, &["count-objects", "-v"])
            .lines()
            .next()
            .unwrap(),
        "count: 0"
    );
    let plan = run(&["--expect-absent"], Some(SIZE), true);
    assert!(
        plan.status.success(),
        "{}",
        String::from_utf8_lossy(&plan.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&plan.stdout).unwrap()["bridge"]["git_tip"],
        tip
    );
    assert!(git(&receiver, &["for-each-ref"]).is_empty());
    assert_eq!(
        git(&receiver, &["count-objects", "-v"])
            .lines()
            .next()
            .unwrap(),
        "count: 0"
    );
    let actual = run(&["--expect-absent"], Some(SIZE), false);
    assert!(
        actual.status.success(),
        "{}",
        String::from_utf8_lossy(&actual.stderr)
    );
    assert_eq!(git(&receiver, &["rev-parse", "HEAD"]), tip);
    let object = git(&source, &["rev-parse", "HEAD:large.bin"]);
    assert_eq!(git(&receiver, &["rev-parse", "HEAD:large.bin"]), object);
    git(&receiver, &["repack", "-a", "-d"]);
    let same = run(&["--expect-git", &tip], Some(SIZE), false);
    assert!(
        same.status.success(),
        "{}",
        String::from_utf8_lossy(&same.stderr)
    );
    let same: serde_json::Value = serde_json::from_slice(&same.stdout).unwrap();
    assert_eq!(same["bridge"]["action"], "unchanged");
    assert_eq!(same["bridge"]["installed_objects"], 0);
    git(&receiver, &["fsck", "--strict"]);
}

#[test]
fn materializes_nested_gitlink_pins_with_only_explicit_offline_donors() {
    if !external_git() {
        eprintln!("Git unavailable: nested submodule integration was not exercised.");
        return;
    }
    for algorithm in ["sha1", "sha256"] {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let leaf = source_with_algorithm(home, "leaf", algorithm);
        let leaf_pin = git(&leaf, &["rev-parse", "HEAD"]);
        let inner = source_with_algorithm(home, "inner", algorithm);
        git(
            &inner,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("160000,{leaf_pin},tools/leaf"),
            ],
        );
        git(&inner, &["commit", "-m", "pin independent leaf"]);
        let inner_pin = git(&inner, &["rev-parse", "HEAD"]);
        let root = source_with_algorithm(home, "root", algorithm);
        git(
            &root,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("160000,{inner_pin},vendored/inner"),
            ],
        );
        git(&root, &["commit", "-m", "pin independent middle component"]);
        let native = home.join("native");
        cli(
            home,
            &[
                "git",
                "import",
                root.to_str().unwrap(),
                "--preserve-gitlinks",
                "--into",
                native.to_str().unwrap(),
            ],
        );
        fs::rename(&root, home.join("offline-parent")).unwrap();
        // A dirty leaf and a later inner ref must not affect the pinned result.
        let original = fs::read(leaf.join("nested/core")).unwrap();
        fs::write(leaf.join("nested/core"), b"working bytes not in the pin").unwrap();
        git(
            &inner,
            &["commit", "--allow-empty", "-m", "later unrelated HEAD"],
        );
        let first = format!("vendored/inner={}", inner.display());
        let second = format!("vendored/inner/tools/leaf={}", leaf.display());
        let extra = format!("vendored/inner/tools/other={}", leaf.display());
        let rejected = home.join("not-published");
        for fields in [
            vec!["--bind", first.as_str()],
            vec![
                "--bind",
                first.as_str(),
                "--bind",
                second.as_str(),
                "--bind",
                extra.as_str(),
            ],
            vec![
                "--bind",
                first.as_str(),
                "--bind",
                second.as_str(),
                "--bind",
                second.as_str(),
            ],
            vec![
                "--bind",
                second.as_str(),
                "--bind",
                first.as_str(),
                "--donor-budget",
                "1",
            ],
        ] {
            let refusal = Command::new(env!("CARGO_BIN_EXE_ravel"))
                .arg("--at")
                .arg(&native)
                .args(["git", "materialize", "--into"])
                .arg(&rejected)
                .args(fields)
                .output()
                .unwrap();
            assert!(!refusal.status.success());
            assert!(!rejected.exists());
        }
        let target = home.join("verified");
        let report = cli(
            &native,
            &[
                "git",
                "materialize",
                "--bind",
                &second,
                "--bind",
                &first,
                "--into",
                target.to_str().unwrap(),
            ],
        );
        let result = &report["materialized"];
        assert_eq!(result["bindings"][0]["git_commit"], inner_pin);
        assert_eq!(result["bindings"][1]["git_commit"], leaf_pin);
        assert_eq!(result["bindings"][1]["path"], "vendored/inner/tools/leaf");
        assert_eq!(
            fs::read(target.join("vendored/inner/tools/leaf/nested/core")).unwrap(),
            original
        );
        assert!(!target.join(".git").exists() && !target.join(".ravel").exists());
    }
}

#[test]
fn native_gitlink_repin_advances_only_one_inactive_ref_and_roundtrips_both_formats() {
    if !external_git() {
        eprintln!("Git executable unavailable: native Gitlink repinning not exercised.");
        return;
    }
    for algorithm in ["sha1", "sha256"] {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let donor = source_with_algorithm(home, "donor", algorithm);
        let old_git = git(&donor, &["rev-parse", "HEAD"]);
        fs::write(
            donor.join("nested/core"),
            b"replacement committed donor bytes",
        )
        .unwrap();
        git(&donor, &["add", "nested/core"]);
        git(&donor, &["commit", "-m", "advance exact donor input"]);
        let new_git = git(&donor, &["rev-parse", "HEAD"]);
        let donor_blob = git(&donor, &["rev-parse", "HEAD:nested/core"]);
        git(
            &donor,
            &["commit", "--allow-empty", "-m", "isolated later donor tip"],
        );
        fs::write(donor.join("nested/core"), b"dirty donor").unwrap();

        let origin = source_with_algorithm(home, "parent", algorithm);
        git(
            &origin,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("160000,{old_git},inside/link"),
            ],
        );
        git(&origin, &["commit", "-m", "frozen independent Gitlink"]);
        let old_parent = git(&origin, &["rev-parse", "HEAD"]);
        let native = home.join("native");
        cli(
            home,
            &[
                "git",
                "import",
                origin.to_str().unwrap(),
                "--preserve-gitlinks",
                "--into",
                native.to_str().unwrap(),
            ],
        );
        fs::rename(&origin, home.join("offline-origin")).unwrap();
        let repo = Repository::open(&native).unwrap();
        let main = "main".parse().unwrap();
        let work = "review".parse().unwrap();
        let start = repo.read_branch(&main).unwrap().unwrap();
        repo.compare_and_set_branch(&work, None, start).unwrap();
        fs::write(native.join("only-local"), b"staged bytes").unwrap();
        repo.stage_files(vec!["only-local".parse().unwrap()])
            .unwrap();
        fs::write(native.join("only-local"), b"later dirty bytes").unwrap();
        let stage = repo.staged_entries().unwrap();
        let start_name = start.to_string();
        let attempt = |path: &str, branch: &str, expected: &str, new: &str, success: bool| {
            let response = Command::new(env!("CARGO_BIN_EXE_ravel"))
                .arg("--json")
                .arg("--at")
                .arg(&native)
                .args([
                    "git",
                    "repin-link",
                    path,
                    "--branch",
                    branch,
                    "--expect-native",
                    &start_name,
                    "--expect-link",
                    expected,
                    "--donor",
                    donor.to_str().unwrap(),
                    "--commit",
                    new,
                    "--message",
                    "Review dependency update",
                    "--author-name",
                    "Fixture",
                    "--author-email",
                    "fixture@example.test",
                ])
                .output()
                .unwrap();
            assert_eq!(
                response.status.success(),
                success,
                "{}",
                String::from_utf8_lossy(&response.stderr)
            );
            if success {
                serde_json::from_slice(&response.stdout).unwrap()
            } else {
                serde_json::Value::Null
            }
        };
        attempt("inside/link", "main", &old_git, &new_git, false);
        attempt("inside/link", "review", &new_git, &new_git, false);
        attempt("inside/link", "review", &old_git, &donor_blob, false);
        attempt("blob", "review", &old_git, &new_git, false);
        assert_eq!(repo.read_branch(&work).unwrap(), Some(start));
        let checked = attempt("inside/link", "review", &old_git, &new_git, true);
        let row = &checked["gitlink_update"];
        assert_eq!(row["algorithm"], algorithm);
        assert_eq!(row["previous_git"], old_git);
        assert_eq!(row["next_git"], new_git);
        assert_eq!(row["previous_native"], start_name);
        let changed = repo.read_branch(&work).unwrap().unwrap();
        assert_eq!(row["native_commit"], changed.to_string());
        assert_eq!(repo.read_branch(&main).unwrap(), Some(start));
        assert_eq!(repo.current_branch().unwrap(), main);
        assert_eq!(repo.staged_entries().unwrap(), stage);
        assert_eq!(
            fs::read(native.join("only-local")).unwrap(),
            b"later dirty bytes"
        );
        assert!(!native.join("inside/link").exists());
        attempt("inside/link", "review", &old_git, &new_git, false);
        let projected = home.join("exact-new-tree");
        cli(
            &native,
            &[
                "git",
                "materialize",
                "branch:review",
                "--bind",
                &format!("inside/link={}", donor.display()),
                "--into",
                projected.to_str().unwrap(),
            ],
        );
        assert_eq!(
            fs::read(projected.join("inside/link/nested/core")).unwrap(),
            b"replacement committed donor bytes"
        );
        fs::rename(&donor, home.join("offline-donor")).unwrap();
        cli(&native, &["verify", "--deep"]);
        let export = home.join("reverse-git");
        cli(
            &native,
            &[
                "git",
                "export",
                "--algorithm",
                algorithm,
                "--into",
                export.to_str().unwrap(),
            ],
        );
        assert_eq!(git(&export, &["rev-parse", "refs/heads/main"]), old_parent);
        assert_eq!(
            git(&export, &["rev-parse", "refs/heads/review^"]),
            old_parent
        );
        assert!(
            git(&export, &["ls-tree", "refs/heads/review", "inside/link"])
                .contains(&format!("160000 commit {new_git}"))
        );
        assert_eq!(
            git(
                &export,
                &[
                    "diff-tree",
                    "--no-commit-id",
                    "--name-only",
                    "-r",
                    "refs/heads/review"
                ]
            ),
            "inside/link"
        );
        git(&export, &["fsck", "--full", "--strict"]);
    }
}

#[test]
fn exact_git_migration_and_native_verification_share_explicit_object_admission() {
    if !external_git() {
        eprintln!("Git executable unavailable: explicit object-budget migration not exercised.");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let git = source(home, "object-budget-source");
    let head = self::git(&git, &["rev-parse", "HEAD"]);
    let native = home.join("native");
    let exported = home.join("reverse");
    let imported = |budget| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .args(["--json", "git", "import"])
            .arg(&git)
            .args(["--object-budget", budget, "--into"])
            .arg(&native)
            .output()
            .unwrap()
    };
    for budget in ["0", "4"] {
        assert!(!imported(budget).status.success());
        assert!(!native.exists());
    }
    let success = imported("5");
    assert!(
        success.status.success(),
        "{}",
        String::from_utf8_lossy(&success.stderr)
    );
    let import: serde_json::Value = serde_json::from_slice(&success.stdout).unwrap();
    assert_eq!(import["import"]["mapped_objects"], 5);
    let verified = cli(&native, &["verify", "--deep", "--object-budget", "5"]);
    assert_eq!(verified["verification"]["objects"]["blobs"], 2);
    let tree = cli(
        &native,
        &[
            "verify",
            "--revision",
            "@",
            "--tree-only",
            "--deep",
            "--object-budget",
            "4",
        ],
    );
    assert_eq!(tree["revision_verification"]["objects"]["commits"], 0);
    let verification = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(&native)
        .args(["verify", "--deep", "--object-budget", "4"])
        .output()
        .unwrap();
    assert!(!verification.status.success());
    let export = |budget| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(&native)
            .args(["git", "export", "--object-budget", budget, "--into"])
            .arg(&exported)
            .output()
            .unwrap()
    };
    assert!(!export("4").status.success());
    assert!(!exported.exists());
    let success = export("5");
    assert!(
        success.status.success(),
        "{}",
        String::from_utf8_lossy(&success.stderr)
    );
    assert_eq!(self::git(&exported, &["rev-parse", "HEAD"]), head);
    self::git(&exported, &["fsck", "--full", "--strict"]);
}

#[test]
fn git_migration_progress_keeps_receipt_separate_and_reports_publication_only_when_visible() {
    if !external_git() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let src = source(home, "progress-source");
    let dest = home.join("materialized");
    let run = |limit: &str| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .args(["--json", "git", "import"])
            .arg(&src)
            .args([
                "--checkout",
                "--progress",
                "--object-budget",
                limit,
                "--into",
            ])
            .arg(&dest)
            .output()
            .unwrap()
    };
    let refused = run("4");
    assert!(!refused.status.success());
    assert!(!String::from_utf8_lossy(&refused.stderr).contains("published"));
    assert!(!dest.exists());
    let accepted = run("5");
    assert!(
        accepted.status.success(),
        "{}",
        String::from_utf8_lossy(&accepted.stderr)
    );
    let receipt: serde_json::Value = serde_json::from_slice(&accepted.stdout).unwrap();
    let events: Vec<serde_json::Value> = String::from_utf8_lossy(&accepted.stderr)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let phases: Vec<_> = events
        .iter()
        .map(|event| event["phase"].as_str().unwrap())
        .collect();
    assert_eq!(
        phases,
        [
            "translating",
            "sealing_storage",
            "verifying_native_graph",
            "materializing_checkout",
            "published"
        ]
    );
    assert_eq!(events[0]["mapped_objects"], 0);
    assert_eq!(
        events[4]["mapped_objects"],
        receipt["import"]["mapped_objects"]
    );
    assert_eq!(
        fs::read(dest.join("nested/core")).unwrap(),
        b"original text\n"
    );
    let reverse = home.join("progress-reverse");
    let export = |budget| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--json")
            .arg("--at")
            .arg(&dest)
            .args([
                "git",
                "export",
                "--progress",
                "--packed",
                "--object-budget",
                budget,
                "--into",
            ])
            .arg(&reverse)
            .output()
            .unwrap()
    };
    let refused = export("4");
    assert!(!refused.status.success());
    assert!(!String::from_utf8_lossy(&refused.stderr).contains("published"));
    assert!(!reverse.exists());
    let accepted = export("5");
    assert!(
        accepted.status.success(),
        "{}",
        String::from_utf8_lossy(&accepted.stderr)
    );
    let receipt: serde_json::Value = serde_json::from_slice(&accepted.stdout).unwrap();
    let events: Vec<serde_json::Value> = String::from_utf8_lossy(&accepted.stderr)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let phases: Vec<_> = events
        .iter()
        .map(|event| event["phase"].as_str().unwrap())
        .collect();
    assert_eq!(
        phases,
        [
            "verifying_native_graph",
            "translating",
            "sealing_storage",
            "published"
        ]
    );
    assert_eq!(events[3]["mapped_objects"], receipt["export"]["objects"]);
    assert_eq!(
        git(&reverse, &["rev-parse", "HEAD"]),
        git(&src, &["rev-parse", "HEAD"])
    );
}

#[test]
fn disposable_packed_git_check_keeps_budgets_and_extended_git_semantics_independent() {
    if !external_git() {
        return;
    }
    for algorithm in ["sha1", "sha256"] {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let source = source_with_algorithm(home, "portable-source", algorithm);
        let donor = source_with_algorithm(home, "independent", algorithm);
        let external = git(&donor, &["rev-parse", "HEAD"]);
        git(
            &source,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("160000,{external},deps/library"),
            ],
        );
        git(
            &source,
            &["commit", "-m", "archive independent native dependency"],
        );
        let blob = git(&source, &["rev-parse", "HEAD:blob"]);
        git(
            &source,
            &["tag", "-a", "blob-witness", "-m", "exact object", &blob],
        );
        let prior = git(&source, &["rev-parse", "HEAD"]);
        fs::rename(&donor, home.join("offline-independent")).unwrap();
        let scratch = home.join("approved-scratch");
        fs::create_dir(&scratch).unwrap();
        let invoke = |extended: bool, byte_budget: &str| {
            let mut command = Command::new(env!("CARGO_BIN_EXE_ravel"));
            command
                .args(["--json", "git", "check"])
                .arg(&source)
                .arg("--scratch")
                .arg(&scratch)
                .args([
                    "--packed",
                    "--object-budget",
                    "64",
                    "--decoded-byte-budget",
                    byte_budget,
                ]);
            if extended {
                command.args(["--preserve-gitlinks", "--preserve-object-tags"]);
            }
            let output = command.output().unwrap();
            assert!(fs::read_dir(&scratch).unwrap().next().is_none());
            output
        };
        assert!(!invoke(false, "65536").status.success());
        assert!(!invoke(true, "1").status.success());
        let checked = invoke(true, "65536");
        assert!(
            checked.status.success(),
            "{}",
            String::from_utf8_lossy(&checked.stderr)
        );
        let result: serde_json::Value = serde_json::from_slice(&checked.stdout).unwrap();
        assert_eq!(result["check"]["exact_ref_roundtrip"], true);
        assert_eq!(result["check"]["selection"]["algorithm"], algorithm);
        assert_eq!(result["check"]["selection"]["compact_packs"], 1);
        assert_eq!(result["check"]["verified_native_objects"]["tags"], 1);
        assert_eq!(git(&source, &["rev-parse", "HEAD"]), prior);
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
#[test]
fn inbound_git_bridge_streams_wide_history_and_charges_a_reused_boundary() {
    use std::io::{Read, Seek, SeekFrom, Write};
    if !external_git() {
        return;
    }
    const BYTES: u64 = (64 << 20) + 17;
    let temp = tempfile::tempdir().unwrap();
    let source = source_with_algorithm(temp.path(), "wide-sender", "sha256");
    let mut file = fs::File::create(source.join("payload.bin")).unwrap();
    file.set_len(BYTES).unwrap();
    file.seek(SeekFrom::End(-5)).unwrap();
    file.write_all(b"exact").unwrap();
    drop(file);
    git(&source, &["add", "payload.bin"]);
    git(&source, &["commit", "-m", "retain a wide input"]);
    let first = git(&source, &["rev-parse", "HEAD"]);
    let target = temp.path().join("wide-receiver");
    fs::create_dir(&target).unwrap();
    let repo = Repository::initialize(&target).unwrap();
    fs::write(target.join("untouched"), b"local working bytes").unwrap();
    let branch = "incoming".parse().unwrap();
    let attempt = |tip: &str, extra: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--json")
            .arg("--at")
            .arg(&target)
            .args(["git", "bridge-fetch"])
            .arg(&source)
            .args([
                "--branch",
                "main",
                "--expect-git",
                tip,
                "--into",
                "incoming",
            ])
            .args(extra)
            .output()
            .unwrap()
    };
    let accept = |out: std::process::Output| -> serde_json::Value {
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()["bridge"].clone()
    };
    assert!(!attempt(&first, &["--plan"]).status.success());
    let exact = BYTES.to_string();
    let low = (BYTES - 1).to_string();
    let refused = attempt(&first, &["--large-blob-budget", &low]);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("budget"));
    let plan = accept(attempt(&first, &["--plan", "--large-blob-budget", &exact]));
    assert_eq!(plan["published"], false);
    assert_eq!(repo.read_branch(&branch).unwrap(), None);
    let denied_decoded = attempt(
        &first,
        &["--large-blob-budget", &exact, "--decoded-byte-budget", &low],
    );
    assert!(!denied_decoded.status.success());
    assert!(String::from_utf8_lossy(&denied_decoded.stderr).contains("decoded input budget"));
    assert_eq!(repo.read_branch(&branch).unwrap(), None);
    let transfer_budget = (BYTES + (1 << 20)).to_string();
    let initial = accept(attempt(
        &first,
        &[
            "--large-blob-budget",
            &exact,
            "--decoded-byte-budget",
            &transfer_budget,
        ],
    ));

    assert_eq!(initial["native_tip"], plan["native_tip"]);
    assert_eq!(initial["published"], true);
    let previous = initial["native_tip"].as_str().unwrap();
    git(&source, &["rm", "payload.bin"]);
    git(
        &source,
        &["commit", "-m", "remove the wide file from the current tree"],
    );
    let second = git(&source, &["rev-parse", "HEAD"]);
    let with_boundary = |budget: &str| {
        attempt(
            &second,
            &[
                "--expect-local",
                previous,
                "--reuse-boundary",
                "--large-blob-budget",
                budget,
            ],
        )
    };
    let denied = with_boundary(&low);
    assert!(!denied.status.success());
    assert!(String::from_utf8_lossy(&denied.stderr).contains("verified Git bridge closure"));
    assert_eq!(
        repo.read_branch(&branch).unwrap(),
        Some(previous.parse().unwrap())
    );
    let advanced = accept(with_boundary(&exact));
    assert_eq!(advanced["published"], true);
    assert_eq!(advanced["reused_boundary"]["git_commit"], first);
    assert_eq!(advanced["git_tip"], second);
    fs::rename(&source, temp.path().join("sender-offline")).unwrap();
    let exported = temp.path().join("old-input");
    repo.materialize_paths(
        &ravel::selector::Revision::Commit(previous.parse().unwrap()),
        &exported,
        &["payload.bin".parse().unwrap()],
    )
    .unwrap();
    let mut retained = fs::File::open(exported.join("payload.bin")).unwrap();
    assert_eq!(retained.metadata().unwrap().len(), BYTES);
    retained.seek(SeekFrom::End(-5)).unwrap();
    let mut tail = [0; 5];
    retained.read_exact(&mut tail).unwrap();
    assert_eq!(&tail, b"exact");
    assert_eq!(repo.current_branch().unwrap().as_str(), "main");
    assert_eq!(
        fs::read(target.join("untouched")).unwrap(),
        b"local working bytes"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn safe_symbolic_links_compose_with_gitlinks_without_crossing_owner_mounts() {
    use std::os::unix::fs::symlink;
    if !external_git() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let donor = source_with_algorithm(home, "donor", "sha1");
    let source = source_with_algorithm(home, "superproject", "sha1");
    fs::create_dir(donor.join("aliases")).unwrap();
    symlink("../nested/core", donor.join("aliases/local")).unwrap();
    git(&donor, &["add", "aliases/local"]);
    git(&donor, &["commit", "-m", "keep a relative donor link"]);
    let safe_pin = git(&donor, &["rev-parse", "HEAD"]);
    let pin_donor = |pin: &str| {
        git(
            &source,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("160000,{pin},deps/tool"),
            ],
        );
    };
    pin_donor(&safe_pin);
    symlink("blob", source.join("own-link")).unwrap();
    git(&source, &["add", "own-link"]);
    git(
        &source,
        &["commit", "-m", "compose a local link and an exact Gitlink"],
    );
    let store = |name: &str| {
        let into = home.join(name);
        cli(
            home,
            &[
                "git",
                "import",
                source.to_str().unwrap(),
                "--preserve-gitlinks",
                "--into",
                into.to_str().unwrap(),
            ],
        );
        into
    };
    let binding = format!("deps/tool={}", donor.display());
    let render = |native: &Path, target: &Path, with_links: bool| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ravel"));
        cmd.arg("--json")
            .arg("--at")
            .arg(native)
            .args(["git", "materialize", "--bind", &binding, "--into"])
            .arg(target);
        if with_links {
            cmd.arg("--safe-links");
        }
        cmd.output().unwrap()
    };
    let first = store("safe-native");
    let old = home.join("default-refusal");
    assert!(!render(&first, &old, false).status.success() && !old.exists());
    let out = home.join("composed");
    let answer = render(&first, &out, true);
    assert!(answer.status.success(), "{answer:?}");
    let report: serde_json::Value = serde_json::from_slice(&answer.stdout).unwrap();
    assert_eq!(report["materialized"]["links"], 2);
    assert_eq!(
        fs::read_link(out.join("own-link")).unwrap(),
        Path::new("blob")
    );
    assert_eq!(
        fs::read_link(out.join("deps/tool/aliases/local")).unwrap(),
        Path::new("../nested/core")
    );
    assert_eq!(
        fs::read(out.join("own-link")).unwrap(),
        fs::read(source.join("blob")).unwrap()
    );
    assert_eq!(
        fs::read(out.join("deps/tool/aliases/local")).unwrap(),
        fs::read(donor.join("nested/core")).unwrap()
    );

    // A parent alias must not tunnel through a directory into the bound donor.
    symlink("deps", source.join("directory-alias")).unwrap();
    git(&source, &["add", "directory-alias"]);
    git(
        &source,
        &[
            "commit",
            "-m",
            "directory alias would cover an independent repo",
        ],
    );
    let parent_alias = store("parent-alias-native");
    let absent = home.join("unsafe-parent-alias");
    let failure = render(&parent_alias, &absent, true);
    assert!(!failure.status.success() && !absent.exists());
    assert!(String::from_utf8_lossy(&failure.stderr).contains("independent Gitlink mount"));

    git(&source, &["rm", "directory-alias"]);
    symlink("../../../blob", donor.join("aliases/cross")).unwrap();
    git(&donor, &["add", "aliases/cross"]);
    git(
        &donor,
        &["commit", "-m", "refuse leaving the independent donor mount"],
    );
    let crossing_pin = git(&donor, &["rev-parse", "HEAD"]);
    pin_donor(&crossing_pin);
    git(&source, &["commit", "-m", "pin the second donor tree"]);
    let crossed = store("crossed-native");
    let absent = home.join("unsafe-donor-alias");
    let failure = render(&crossed, &absent, true);
    assert!(!failure.status.success() && !absent.exists());
    assert!(
        String::from_utf8_lossy(&failure.stderr)
            .contains("crosses an independent Gitlink boundary")
    );
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
#[test]
fn literal_git_links_match_git_without_symlink_privilege_or_dereferencing() {
    if !external_git() {
        return;
    }
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let add_link = |repo: &Path, name: &str, body: &[u8]| {
        fs::write(repo.join("untracked-link-data"), body).unwrap();
        let id = git(repo, &["hash-object", "-w", "untracked-link-data"]);
        git(
            repo,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("120000,{id},{name}"),
            ],
        );
        fs::remove_file(repo.join("untracked-link-data")).unwrap();
    };
    let donor = source(root, "component");
    add_link(&donor, "nested/alias", b"../blob");
    git(&donor, &["commit", "-m", "native independent link"]);
    let donor_pin = git(&donor, &["rev-parse", "HEAD"]);

    let src = source(root, "super");
    add_link(&src, "relative", b"nested/core");
    add_link(&src, "missing-target", b"not-present");
    git(&src, &["commit", "-m", "link metadata on both platforms"]);
    let first = git(&src, &["rev-parse", "HEAD"]);
    let native = root.join("native-ordinary");
    cli(
        root,
        &[
            "git",
            "import",
            src.to_str().unwrap(),
            "--from-commit",
            &first,
            "--into",
            native.to_str().unwrap(),
        ],
    );
    let git_reference = root.join("git-reference");
    fs::create_dir(&git_reference).unwrap();
    let prefix = format!("{}/", git_reference.to_string_lossy().replace('\\', "/"));
    git(
        &src,
        &[
            "-c",
            "core.symlinks=false",
            "checkout-index",
            "--all",
            &format!("--prefix={prefix}"),
        ],
    );
    let output = root.join("literal");
    let repo = Repository::open(&native).unwrap();
    let head = repo.read_branch(&"main".parse().unwrap()).unwrap().unwrap();
    let result = cli(
        &native,
        &[
            "materialize",
            "@",
            "--into",
            output.to_str().unwrap(),
            "--literal-links",
        ],
    );
    assert_eq!(result["literal_link_export"]["literal_links"], 2);
    for name in ["relative", "missing-target", "nested/core", "blob"] {
        assert!(
            fs::symlink_metadata(output.join(name)).unwrap().is_file(),
            "{name}"
        );
        assert_eq!(
            fs::read(output.join(name)).unwrap(),
            fs::read(git_reference.join(name)).unwrap()
        );
    }
    let path = root.join("selected");
    let thin = cli(
        &native,
        &[
            "materialize",
            "@",
            "--into",
            path.to_str().unwrap(),
            "--path",
            "relative",
            "--literal-links",
        ],
    );
    assert_eq!(thin["literal_link_export"]["literal_links"], 1);
    assert_eq!(fs::read(path.join("relative")).unwrap(), b"nested/core");
    assert!(!path.join("nested").exists());
    assert_eq!(
        repo.read_branch(&"main".parse().unwrap()).unwrap(),
        Some(head)
    );
    assert!(repo.staged_entries().unwrap().is_empty());
    assert!(!native.join("relative").exists());

    git(
        &src,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{donor_pin},vendor"),
        ],
    );
    git(&src, &["commit", "-m", "independent donor pin"]);
    let with_donor = root.join("native-bound");
    cli(
        root,
        &[
            "git",
            "import",
            src.to_str().unwrap(),
            "--preserve-gitlinks",
            "--into",
            with_donor.to_str().unwrap(),
        ],
    );
    let combined = root.join("with-donor");
    let flags = format!("vendor={}", donor.display());
    let both = cli(
        &with_donor,
        &[
            "git",
            "materialize",
            "@",
            "--into",
            combined.to_str().unwrap(),
            "--bind",
            &flags,
            "--literal-links",
        ],
    );
    assert_eq!(both["materialized"]["literal_links"], 3);
    assert_eq!(both["materialized"]["bindings"][0]["git_commit"], donor_pin);
    assert!(
        fs::symlink_metadata(combined.join("vendor/nested/alias"))
            .unwrap()
            .is_file()
    );
    assert_eq!(
        fs::read(combined.join("vendor/nested/alias")).unwrap(),
        b"../blob"
    );
    assert_eq!(
        fs::read(combined.join("vendor/blob")).unwrap(),
        b"\0binary\r\n"
    );
    assert_eq!(
        fs::read(combined.join("missing-target")).unwrap(),
        b"not-present"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
#[test]
fn literal_path_through_nested_gitlinks_skips_sibling_donors_and_unselected_bodies() {
    if !external_git() {
        return;
    }
    let family = tempfile::tempdir().unwrap();
    let root = family.path();
    let add_module = |work: &Path, path: &str, pin: &str| {
        git(
            work,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("160000,{pin},{path}"),
            ],
        );
    };
    let child = source(root, "inner");
    fs::write(child.join("huge-unselected"), vec![1; 8 << 20]).unwrap();
    git(&child, &["add", "huge-unselected"]);
    git(&child, &["commit", "-m", "add a large unaffected file"]);
    let child_pin = git(&child, &["rev-parse", "HEAD"]);
    let child_tip = git(&child, &["show", "HEAD:nested/core"]);
    let middle = source(root, "middle");
    add_module(&middle, "inner", &child_pin);
    git(&middle, &["commit", "-m", "independent nested Gitlink"]);
    let mid_pin = git(&middle, &["rev-parse", "HEAD"]);
    let source = source(root, "top");
    add_module(&source, "module", &mid_pin);
    add_module(&source, "other-unavailable", &child_pin);
    git(&source, &["commit", "-m", "two independent Gitlink roots"]);
    let native = root.join("native");
    cli(
        root,
        &[
            "git",
            "import",
            source.to_str().unwrap(),
            "--preserve-gitlinks",
            "--into",
            native.to_str().unwrap(),
        ],
    );
    fs::rename(&source, root.join("offline-top")).unwrap();
    let dst = root.join("scoped");
    let args = [
        format!("module={}", middle.display()),
        format!("module/inner={}", child.display()),
    ];
    let command = |path: &str, budget: &str, output: &Path| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(&native)
            .arg("--json")
            .args([
                "git",
                "materialize",
                "@",
                "--path",
                path,
                "--path",
                "blob",
                "--bind",
                &args[0],
                "--bind",
                &args[1],
                "--donor-budget",
                budget,
                "--into",
            ])
            .arg(output)
            .output()
            .unwrap()
    };
    let refused = root.join("refused");
    let absent = command("module/inner/nested/unknown", "8192", &refused);
    assert!(!absent.status.success() && !refused.exists());
    assert!(
        !command("module/inner/nested/core", "1", &refused)
            .status
            .success()
            && !refused.exists()
    );
    let success = command("module/inner/nested/core", "8192", &dst);
    assert!(success.status.success(), "{success:?}");
    let report: serde_json::Value = serde_json::from_slice(&success.stdout).unwrap();
    let modules = report["materialized"]["bindings"].as_array().unwrap();
    assert_eq!(modules.len(), 2);
    assert!(modules.iter().all(|row| row["projected"] == true));
    assert_eq!(modules[0]["git_commit"], mid_pin);
    assert_eq!(modules[1]["git_commit"], child_pin);
    assert!(
        report["materialized"]["decoded_donor_bytes"]
            .as_u64()
            .unwrap()
            < 8192
    );
    assert_eq!(
        fs::read(dst.join("module/inner/nested/core")).unwrap(),
        format!("{child_tip}\n").into_bytes()
    );
    assert_eq!(fs::read(dst.join("blob")).unwrap(), b"\0binary\r\n");
    for missing in [
        "other-unavailable",
        "module/blob",
        "module/inner/huge-unselected",
        "module/inner/blob",
    ] {
        assert!(!dst.join(missing).exists(), "{missing}");
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
#[test]
fn bound_gitlink_hydrates_only_the_explicit_duplicate_lfs_path() {
    if !external_git() {
        return;
    }
    const OID: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    let root = tempfile::tempdir().unwrap();
    let source_path = root.path();
    let component = source(source_path, "assets");
    let pointer = format!("version https://git-lfs.github.com/spec/v1\noid sha256:{OID}\nsize 3\n");
    for file in ["payload", "keep-pointer"] {
        fs::write(component.join("nested").join(file), &pointer).unwrap();
    }
    fs::write(component.join("nested/empty"), b"").unwrap();
    git(&component, &["add", "nested/empty"]);
    git(
        &component,
        &["add", "nested/payload", "nested/keep-pointer"],
    );
    git(&component, &["commit", "-m", "two uses of one LFS pointer"]);
    let pin = git(&component, &["rev-parse", "HEAD"]);
    let top = source(source_path, "top");
    git(
        &top,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{pin},vendor"),
        ],
    );
    git(&top, &["commit", "-m", "approved pinned assets"]);
    let native = source_path.join("native");
    cli(
        source_path,
        &[
            "git",
            "import",
            top.to_str().unwrap(),
            "--preserve-gitlinks",
            "--into",
            native.to_str().unwrap(),
        ],
    );
    let store = source_path.join("lfs-store");
    let shard = store.join(&OID[..2]).join(&OID[2..4]);
    fs::create_dir_all(&shard).unwrap();
    fs::write(shard.join(OID), b"abc").unwrap();
    let export = |output: &Path, lfs_path: &str, budget: &str| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(&native)
            .arg("--json")
            .args([
                "git",
                "materialize",
                "@",
                "--path",
                "vendor/nested/payload",
                "--path",
                "vendor/nested/keep-pointer",
                "--path",
                "blob",
                "--literal-links",
                "--bind",
            ])
            .arg(format!("vendor={}", component.display()))
            .arg("--lfs")
            .arg(format!("{lfs_path}={}", store.display()))
            .args(["--lfs-byte-budget", budget, "--into"])
            .arg(output)
            .output()
            .unwrap()
    };
    let failed = source_path.join("refused");
    assert!(
        !export(&failed, "vendor/nested/payload", "2")
            .status
            .success()
            && !failed.exists()
    );
    assert!(!export(&failed, "vendor/nested/core", "3").status.success() && !failed.exists());
    fs::write(shard.join(OID), b"xyz").unwrap();
    assert!(
        !export(&failed, "vendor/nested/payload", "3")
            .status
            .success()
            && !failed.exists()
    );
    fs::write(shard.join(OID), b"abc").unwrap();
    let output = source_path.join("selected");
    let success = export(&output, "vendor/nested/payload", "3");
    assert!(success.status.success(), "{success:?}");
    let report: serde_json::Value = serde_json::from_slice(&success.stdout).unwrap();
    assert_eq!(report["materialized"]["lfs_payload_bytes"], 3);
    assert_eq!(report["materialized"]["bindings"][0]["git_commit"], pin);
    assert_eq!(report["materialized"]["bindings"][0]["projected"], true);
    assert_eq!(
        fs::read(output.join("vendor/nested/payload")).unwrap(),
        b"abc"
    );
    assert_eq!(
        fs::read(output.join("vendor/nested/keep-pointer")).unwrap(),
        pointer.as_bytes()
    );
    assert_eq!(fs::read(output.join("blob")).unwrap(), b"\0binary\r\n");
    assert!(!output.join("vendor/nested/core").exists());
    let empty = source_path.join("empty-result");
    let empty_store = source_path.join("no-store-needed");
    let no_payload = cli(
        &native,
        &[
            "git",
            "materialize",
            "@",
            "--path",
            "vendor/nested/empty",
            "--bind",
            &format!("vendor={}", component.display()),
            "--lfs",
            &format!("vendor/nested/empty={}", empty_store.display()),
            "--lfs-byte-budget",
            "0",
            "--into",
            empty.to_str().unwrap(),
        ],
    );
    assert_eq!(no_payload["materialized"]["lfs_payload_bytes"], 0);
    assert!(
        fs::read(empty.join("vendor/nested/empty"))
            .unwrap()
            .is_empty()
    );
    assert!(!empty_store.exists());
    assert_eq!(git(&component, &["rev-parse", "HEAD"]), pin);
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
#[test]
fn borrowed_git_clones_import_unique_and_donor_objects_without_using_the_hint() {
    if !external_git() {
        return;
    }
    let family = tempfile::tempdir().unwrap();
    for algorithm in ["sha1", "sha256"] {
        let root = family.path().join(algorithm);
        fs::create_dir(&root).unwrap();
        let donor = source_with_algorithm(&root, "approved-independent", algorithm);
        let old = git(&donor, &["rev-parse", "HEAD"]);
        let shared = root.join("borrowed");
        git(
            &root,
            &[
                "clone",
                "--shared",
                donor.to_str().unwrap(),
                shared.to_str().unwrap(),
            ],
        );
        fs::write(
            shared.join("new"),
            b"only the borrowed clone owns this Blob",
        )
        .unwrap();
        git(&shared, &["add", "new"]);
        git(&shared, &["commit", "-m", "unique borrowed clone history"]);
        let expected = git(&shared, &["rev-parse", "HEAD"]);
        let output = root.join("native");
        let marker = shared.join(".git/objects/info/alternates");
        assert!(marker.is_file());
        let obsolete = root.join("not-used-as-a-donor");
        let literal = format!("{}\n", obsolete.display());
        fs::write(&marker, &literal).unwrap();
        let attempt = |budget: &str, decoded: &str| {
            Command::new(env!("CARGO_BIN_EXE_ravel"))
                .arg("--at")
                .arg(&root)
                .arg("--json")
                .args([
                    "git",
                    "import-borrowed",
                    shared.to_str().unwrap(),
                    "--from-commit",
                    &expected,
                    "--donor",
                    donor.to_str().unwrap(),
                    "--into",
                    output.to_str().unwrap(),
                    "--primary-copy-budget",
                    budget,
                    "--decoded-byte-budget",
                    decoded,
                    "--checkout",
                ])
                .output()
                .unwrap()
        };
        assert!(!attempt("1", "1048576").status.success() && !output.exists());
        assert!(!attempt("1048576", "1").status.success() && !output.exists());
        let okay = attempt("1048576", "1048576");
        assert!(okay.status.success(), "{okay:?}");
        let report: serde_json::Value = serde_json::from_slice(&okay.stdout).unwrap();
        assert!(
            report["borrowed_git_import"]["primary_bytes"]
                .as_u64()
                .unwrap()
                < 1 << 20
        );
        assert!(
            report["borrowed_git_import"]["translated"]["locally_recovered_objects"]
                .as_u64()
                .unwrap()
                > 0
        );
        assert_eq!(
            report["borrowed_git_import"]["translated"]["algorithm"],
            algorithm
        );
        assert_eq!(fs::read_to_string(&marker).unwrap(), literal);
        assert_eq!(report["borrowed_git_import"]["exact_git_commit"], expected);
        let scratch = root.join("rehearsal");
        fs::create_dir(&scratch).unwrap();
        let rehearsal = cli(
            &root,
            &[
                "git",
                "check",
                shared.to_str().unwrap(),
                "--from-commit",
                &expected,
                "--borrowed-donor",
                donor.to_str().unwrap(),
                "--scratch",
                scratch.to_str().unwrap(),
                "--packed",
                "--preserve-signed",
                "--preserve-encoding",
            ],
        );
        assert_eq!(rehearsal["check"]["exact_input_commit"], expected);
        assert_eq!(rehearsal["check"]["exact_ref_roundtrip"], true);
        assert_eq!(
            rehearsal["check"]["borrowed_primary_copy_bytes"],
            report["borrowed_git_import"]["primary_bytes"]
        );
        assert!(fs::read_dir(&scratch).unwrap().next().is_none());
        fs::rename(&shared, root.join("borrowed-unavailable")).unwrap();
        fs::rename(&donor, root.join("approved-unavailable")).unwrap();
        assert_eq!(
            fs::read(output.join("new")).unwrap(),
            b"only the borrowed clone owns this Blob"
        );
        assert_eq!(
            fs::read(output.join("nested/core")).unwrap(),
            b"original text\n"
        );
        assert_eq!(
            cli(&output, &["git", "map", &expected])["native"],
            cli(&output, &["show", "@"])["id"]
        );
        assert!(
            cli(&output, &["git", "map", &old])["native"]
                .as_str()
                .is_some()
        );
        let back = root.join("git-restored");
        cli(
            &output,
            &[
                "git",
                "export",
                "--into",
                back.to_str().unwrap(),
                "--algorithm",
                algorithm,
            ],
        );
        assert_eq!(git(&back, &["rev-parse", "refs/heads/main"]), expected);
        git(&back, &["fsck", "--strict"]);
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
#[test]
fn shared_clone_can_restore_from_two_independently_insufficient_git_stores() {
    if !external_git() {
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let root = home.path();
    let first = source_with_algorithm(root, "history-owner", "sha1");
    let exact_blob = git(&first, &["rev-parse", "HEAD:nested/core"]);
    let shared = root.join("borrowed");
    git(
        root,
        &[
            "clone",
            "--shared",
            first.to_str().unwrap(),
            shared.to_str().unwrap(),
        ],
    );
    fs::write(shared.join("unique"), b"from borrowing repository").unwrap();
    git(&shared, &["add", "unique"]);
    git(&shared, &["commit", "-m", "only local successor"]);
    let expected = git(&shared, &["rev-parse", "HEAD"]);

    let second = root.join("body-owner");
    git(
        root,
        &[
            "init",
            "--bare",
            "--object-format=sha1",
            second.to_str().unwrap(),
        ],
    );
    let relative = format!("{}/{}", &exact_blob[..2], &exact_blob[2..]);
    let source = first.join(".git/objects").join(&relative);
    let target = second.join("objects").join(relative);
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::rename(source, &target).unwrap();
    let original_marker = shared.join(".git/objects/info/alternates");
    fs::write(&original_marker, "not-approved-and-never-read\n").unwrap();

    let into = root.join("independent");
    let run = |donors: &[&Path]| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ravel"));
        cmd.arg("--json")
            .args(["git", "import-borrowed"])
            .arg(&shared)
            .args(["--from-commit", &expected, "--checkout", "--into"])
            .arg(&into);
        for donor in donors {
            cmd.arg("--donor").arg(donor);
        }
        cmd.output().unwrap()
    };
    for wrong in [
        &[first.as_path()][..],
        &[second.as_path()][..],
        &[first.as_path(), first.as_path()][..],
    ] {
        assert!(!run(wrong).status.success());
        assert!(!into.exists());
    }
    let result = run(&[&second, &first]);
    assert!(result.status.success(), "{result:?}");
    let scratch = root.join("scratch");
    fs::create_dir(&scratch).unwrap();
    let check = cli(
        root,
        &[
            "git",
            "check",
            shared.to_str().unwrap(),
            "--from-commit",
            &expected,
            "--borrowed-donor",
            first.to_str().unwrap(),
            "--borrowed-donor",
            second.to_str().unwrap(),
            "--packed",
            "--scratch",
            scratch.to_str().unwrap(),
        ],
    );
    assert_eq!(check["check"]["exact_ref_roundtrip"], true);
    assert!(fs::read_dir(scratch).unwrap().next().is_none());
    assert_eq!(
        fs::read_to_string(original_marker).unwrap(),
        "not-approved-and-never-read\n"
    );
    for path in [&shared, &first, &second] {
        fs::rename(path, path.with_extension("offline")).unwrap();
    }
    assert_eq!(
        fs::read(into.join("nested/core")).unwrap(),
        b"original text\n"
    );
    assert_eq!(
        fs::read(into.join("unique")).unwrap(),
        b"from borrowing repository"
    );
    let back = root.join("returned");
    cli(
        &into,
        &[
            "git",
            "export",
            "--packed",
            "--into",
            back.to_str().unwrap(),
        ],
    );
    assert_eq!(git(&back, &["rev-parse", "refs/heads/main"]), expected);
    git(&back, &["fsck", "--strict"]);
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn fresh_git_checkout_materializes_only_checked_native_links() {
    use std::os::unix::fs::symlink;
    if !external_git() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let shared = source_with_algorithm(root, "link-source", "sha1");
    fs::write(shared.join("nested/other"), b"alternative target").unwrap();
    symlink("./nested", shared.join("directory-link")).unwrap();
    symlink("nested/core", shared.join("file-link")).unwrap();
    git(&shared, &["-c", "core.symlinks=true", "add", "."]);
    git(&shared, &["commit", "-m", "checked local links"]);
    let head = git(&shared, &["rev-parse", "HEAD"]);
    for (label, extra) in [
        ("plain", vec![]),
        ("metadata", vec!["--preserve-signed"]),
        ("stream", vec!["--large-blob-budget", "1048576"]),
    ] {
        let destination = root.join(label);
        let result = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .args(["git", "import"])
            .arg(&shared)
            .args(["--checkout", "--checkout-safe-links", "--into"])
            .arg(&destination)
            .args(extra)
            .output()
            .unwrap();
        assert!(result.status.success(), "{label}: {result:?}");
        assert_eq!(
            fs::read_link(destination.join("directory-link")).unwrap(),
            Path::new("./nested")
        );
        assert_eq!(
            fs::read(destination.join("file-link")).unwrap(),
            b"original text\n"
        );
    }
    let into = root.join("native");
    let run = |head: &str, safe: bool, into: &Path| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ravel"));
        cmd.args(["--json", "git", "import"])
            .arg(&shared)
            .args(["--from-commit", head, "--checkout", "--into"])
            .arg(into);
        if safe {
            cmd.arg("--checkout-safe-links");
        }
        cmd.output().unwrap()
    };
    assert!(!run(&head, false, &into).status.success());
    assert!(!into.exists());
    let good = run(&head, true, &into);
    assert!(good.status.success(), "{good:?}");
    assert_eq!(
        fs::read_link(into.join("directory-link")).unwrap(),
        Path::new("./nested")
    );
    assert_eq!(
        fs::read(into.join("directory-link/core")).unwrap(),
        b"original text\n"
    );
    assert!(
        cli(&into, &["status"])["paths"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(
        cli(&into, &["diff", "--path", "file-link"])["paths"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    fs::remove_file(into.join("file-link")).unwrap();
    symlink("nested/other", into.join("file-link")).unwrap();
    let changed = cli(&into, &["status", "--tracked-only", "--path", "file-link"]);
    assert_eq!(changed["paths"][0]["working"], "modified");
    let diff = cli(&into, &["diff", "--path", "file-link"]);
    assert_eq!(diff["paths"][0]["kind"], "modify");
    assert_eq!(diff["paths"][0]["old_mode"], diff["paths"][0]["new_mode"]);
    assert_ne!(diff["paths"][0]["before"], diff["paths"][0]["after"]);
    fs::remove_file(into.join("file-link")).unwrap();
    fs::write(into.join("file-link"), b"nested/core").unwrap();
    let changed = cli(&into, &["status", "--path", "file-link"]);
    assert_eq!(changed["paths"][0]["working"], "type_changed");
    let exported = root.join("exported");
    cli(
        &into,
        &[
            "git",
            "export",
            "--packed",
            "--into",
            exported.to_str().unwrap(),
        ],
    );
    assert_eq!(git(&exported, &["rev-parse", "refs/heads/main"]), head);
    git(&exported, &["fsck", "--strict"]);
    symlink("missing-target", shared.join("not-present")).unwrap();
    git(&shared, &["-c", "core.symlinks=true", "add", "not-present"]);
    git(&shared, &["commit", "-m", "dangling is not admitted"]);
    let dangling = git(&shared, &["rev-parse", "HEAD"]);
    let refused = root.join("refused");
    assert!(!run(&dangling, true, &refused).status.success());
    assert!(!refused.exists());
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
#[test]
fn borrowed_git_ref_manifest_restores_exact_branches_and_tag_after_names_move() {
    if !external_git() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let owner = source_with_algorithm(root, "owner", "sha256");
    let base = git(&owner, &["rev-parse", "HEAD"]);
    let shared = root.join("branch-source");
    git(
        root,
        &[
            "clone",
            "--shared",
            owner.to_str().unwrap(),
            shared.to_str().unwrap(),
        ],
    );
    git(&shared, &["switch", "-c", "dev"]);
    fs::write(shared.join("successor"), b"reviewed local branch").unwrap();
    git(&shared, &["add", "successor"]);
    git(&shared, &["commit", "-m", "reviewed successor"]);
    let dev = git(&shared, &["rev-parse", "HEAD"]);
    git(&shared, &["tag", "-a", "frozen", "-m", "old body", &base]);
    let tag = git(&shared, &["rev-parse", "refs/tags/frozen"]);
    fs::write(shared.join("later"), b"excluded from the manifest").unwrap();
    git(&shared, &["add", "later"]);
    git(&shared, &["commit", "-m", "later live branch"]);
    git(&shared, &["tag", "-f", "frozen"]);
    fs::write(
        shared.join(".git/objects/info/alternates"),
        "does-not-exist\n",
    )
    .unwrap();
    let pins = root.join("reviewed.json");
    fs::write(
        &pins,
        serde_json::to_vec(&serde_json::json!({
            "schema": 1, "algorithm": "sha256", "head": "dev",
            "branches": [{"name": "dev", "oid": dev}, {"name": "maintenance", "oid": base}],
            "tags": [{"name": "frozen", "oid": tag}]
        }))
        .unwrap(),
    )
    .unwrap();

    let into = root.join("recovered");
    let run = |budget: &str| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .args(["--json", "git", "import-borrowed"])
            .arg(&shared)
            .arg("--ref-set")
            .arg(&pins)
            .arg("--donor")
            .arg(&owner)
            .args(["--ref-budget", budget, "--checkout", "--into"])
            .arg(&into)
            .output()
            .unwrap()
    };
    assert!(!run("2").status.success());
    assert!(!into.exists());
    let arrived = run("3");
    assert!(arrived.status.success(), "{arrived:?}");
    let receipt: serde_json::Value = serde_json::from_slice(&arrived.stdout).unwrap();
    assert_eq!(receipt["borrowed_git_import"]["exact_git_commit"], dev);
    assert_eq!(receipt["borrowed_git_import"]["translated"]["branches"], 2);
    assert_eq!(receipt["borrowed_git_import"]["translated"]["tags"], 1);
    assert_eq!(
        fs::read(into.join("successor")).unwrap(),
        b"reviewed local branch"
    );
    assert!(!into.join("later").exists());
    let scratch = root.join("scratch");
    fs::create_dir(&scratch).unwrap();
    let rehearsal = cli(
        root,
        &[
            "git",
            "check",
            shared.to_str().unwrap(),
            "--ref-set",
            pins.to_str().unwrap(),
            "--borrowed-donor",
            owner.to_str().unwrap(),
            "--packed",
            "--scratch",
            scratch.to_str().unwrap(),
        ],
    );
    assert_eq!(rehearsal["check"]["exact_ref_roundtrip"], true);
    assert_eq!(rehearsal["check"]["selection"]["head"], "dev");
    assert!(fs::read_dir(scratch).unwrap().next().is_none());
    fs::rename(&shared, shared.with_extension("offline")).unwrap();
    fs::rename(&owner, owner.with_extension("offline")).unwrap();
    let back = root.join("returned");
    cli(
        &into,
        &[
            "git",
            "export",
            "--packed",
            "--algorithm",
            "sha256",
            "--into",
            back.to_str().unwrap(),
        ],
    );
    assert_eq!(git(&back, &["symbolic-ref", "HEAD"]), "refs/heads/dev");
    assert_eq!(git(&back, &["rev-parse", "refs/heads/dev"]), dev);
    assert_eq!(git(&back, &["rev-parse", "refs/heads/maintenance"]), base);
    assert_eq!(git(&back, &["rev-parse", "refs/tags/frozen"]), tag);
    assert_eq!(
        git(&back, &["for-each-ref", "--format=%(refname)"]),
        "refs/heads/dev\nrefs/heads/maintenance\nrefs/tags/frozen"
    );
    git(&back, &["fsck", "--strict"]);
}

#[test]
fn bridge_fast_forwards_exact_gitlink_pins_with_donors_offline() {
    if !external_git() {
        return;
    }
    for algorithm in ["sha1", "sha256"] {
        let temp = tempfile::tempdir().unwrap();
        let source = source_with_algorithm(temp.path(), "parent", algorithm);
        let donor = source_with_algorithm(temp.path(), "donor", algorithm);
        let pin = git(&donor, &["rev-parse", "HEAD"]);
        let first = git(&source, &["rev-parse", "HEAD"]);
        let target = temp.path().join("receiver");
        fs::create_dir(&target).unwrap();
        let repo = Repository::initialize(&target).unwrap();
        let branch = "incoming".parse().unwrap();
        let fetch = |tip: &str, options: &[&str]| {
            Command::new(env!("CARGO_BIN_EXE_ravel"))
                .arg("--json")
                .arg("--at")
                .arg(&target)
                .args(["git", "bridge-fetch"])
                .arg(&source)
                .args([
                    "--branch",
                    "main",
                    "--into",
                    "incoming",
                    "--expect-git",
                    tip,
                ])
                .args(options)
                .output()
                .unwrap()
        };
        let initial = fetch(&first, &[]);
        assert!(initial.status.success(), "{initial:?}");
        let prior = repo.read_branch(&branch).unwrap().unwrap().to_string();

        fs::write(
            source.join(".gitmodules"),
            "[submodule \"vendor\"]\n\tpath = vendor/library\n\turl = ../donor\n",
        )
        .unwrap();
        git(&source, &["add", ".gitmodules"]);
        git(
            &source,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("160000,{pin},vendor/library"),
            ],
        );
        git(&source, &["commit", "-m", "Bind the independent history"]);
        let changed = git(&source, &["rev-parse", "HEAD"]);
        fs::rename(&donor, temp.path().join("donor-offline")).unwrap();
        let denied = fetch(&changed, &["--expect-local", &prior, "--reuse-boundary"]);
        assert!(!denied.status.success(), "{denied:?}");
        assert_eq!(
            repo.read_branch(&branch).unwrap(),
            Some(prior.parse().unwrap())
        );

        let accepted = fetch(
            &changed,
            &[
                "--expect-local",
                &prior,
                "--reuse-boundary",
                "--preserve-gitlinks",
            ],
        );
        assert!(accepted.status.success(), "{accepted:?}");
        let tip = repo.read_branch(&branch).unwrap().unwrap();
        let (_, pins) =
            ravel::git_exchange::gitlink_pins(&repo, &ravel::selector::Revision::Commit(tip))
                .unwrap();
        assert_eq!(pins.len(), 1);
        assert_eq!(pins[0].path, "vendor/library");
        assert_eq!(pins[0].algorithm, algorithm);
        assert_eq!(pins[0].commit, pin);
        assert!(!target.join("vendor").exists());

        let bare = temp.path().join("handoff");
        fs::create_dir(&bare).unwrap();
        git(
            &bare,
            &["init", "--bare", &format!("--object-format={algorithm}")],
        );
        let push = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--at")
            .arg(&target)
            .args(["git", "bridge-push"])
            .arg(&bare)
            .args([
                "--branch",
                "handoff",
                "--from",
                "incoming",
                "--expect-native",
                &tip.to_string(),
                "--expect-absent",
            ])
            .output()
            .unwrap();
        if cfg!(unix) {
            assert!(push.status.success(), "{push:?}");
            assert_eq!(git(&bare, &["rev-parse", "refs/heads/handoff"]), changed);
            assert_eq!(
                git(&bare, &["ls-tree", "refs/heads/handoff:vendor", "library"]),
                format!("160000 commit {pin}\tlibrary")
            );
            git(&bare, &["fsck", "--strict", "--no-dangling"]);
        } else {
            assert!(!push.status.success(), "{push:?}");
            assert!(
                String::from_utf8_lossy(&push.stderr).contains("Unix durability checks"),
                "{push:?}"
            );
            assert!(git(&bare, &["for-each-ref", "--format=%(refname)"]).is_empty());
            assert_eq!(fs::read_dir(bare.join("objects/pack")).unwrap().count(), 0);
        }

        // Fresh export is portable. Exercise the same exact tip and Gitlink
        // with the independent donor offline, even where in-place publication
        // must refuse because its durability contract is Unix-specific.
        let fresh = temp.path().join("fresh-handoff");
        cli(
            &target,
            &[
                "git",
                "export",
                "--from",
                "incoming",
                "--branch",
                "handoff",
                "--algorithm",
                algorithm,
                "--into",
                fresh.to_str().unwrap(),
            ],
        );
        assert_eq!(git(&fresh, &["rev-parse", "refs/heads/handoff"]), changed);
        assert_eq!(
            git(&fresh, &["ls-tree", "refs/heads/handoff:vendor", "library"]),
            format!("160000 commit {pin}\tlibrary")
        );
        git(&fresh, &["fsck", "--strict", "--no-dangling"]);
        let archive = temp.path().join("gitlink-history.rva");
        cli(
            &target,
            &[
                "bundle",
                "write-refs",
                "--compact",
                "--branch",
                "incoming",
                "--into",
                archive.to_str().unwrap(),
            ],
        );
        let streamed = cli(
            temp.path(),
            &["bundle", "check-refs", archive.to_str().unwrap()],
        );
        let streamed = &streamed["repository_archive_stream_check"];
        assert_eq!(streamed["archive"]["refs"][0]["id"], tip.to_string());
        assert_eq!(streamed["restore_rehearsed"], false);
        assert!(!donor.exists());
    }
}

#[test]
fn inbound_object_budget_also_admits_the_entire_reused_native_closure() {
    if !external_git() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let source = source_with_algorithm(temp.path(), "bounded-sender", "sha256");
    let first = git(&source, &["rev-parse", "HEAD"]);
    let target = temp.path().join("bounded-receiver");
    fs::create_dir(&target).unwrap();
    let repo = Repository::initialize(&target).unwrap();
    let branch = "incoming".parse().unwrap();
    let attempt = |tip: &str, extra: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--json")
            .arg("--at")
            .arg(&target)
            .args(["git", "bridge-fetch"])
            .arg(&source)
            .args([
                "--branch",
                "main",
                "--expect-git",
                tip,
                "--into",
                "incoming",
            ])
            .args(extra)
            .output()
            .unwrap()
    };
    let accept = |output: std::process::Output| {
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()["bridge"].clone()
    };
    let first_count = git(&source, &["rev-list", "--objects", &first])
        .lines()
        .count();
    let exact = first_count.to_string();
    let short = (first_count - 1).to_string();
    for args in [
        vec!["--plan", "--object-budget", &short],
        vec!["--object-budget", &short],
        vec!["--object-budget", "0"],
    ] {
        let rejected = attempt(&first, &args);
        assert!(!rejected.status.success());
        assert!(String::from_utf8_lossy(&rejected.stderr).contains("budget"));
        assert_eq!(repo.read_branch(&branch).unwrap(), None);
    }
    let planned = accept(attempt(&first, &["--plan", "--object-budget", &exact]));
    assert_eq!(repo.read_branch(&branch).unwrap(), None);
    let first_receipt = accept(attempt(&first, &["--object-budget", &exact]));
    assert_eq!(planned["native_tip"], first_receipt["native_tip"]);
    let tip = first_receipt["native_tip"].as_str().unwrap();

    let no_change = attempt(&first, &["--expect-local", tip, "--object-budget", &short]);
    assert!(!no_change.status.success());
    assert!(String::from_utf8_lossy(&no_change.stderr).contains("budget"));
    assert_eq!(
        accept(attempt(
            &first,
            &["--expect-local", tip, "--object-budget", &exact]
        ))["action"],
        "unchanged"
    );

    fs::write(source.join("new-input"), b"entirely new immutable bytes").unwrap();
    git(&source, &["add", "new-input"]);
    git(&source, &["commit", "-m", "extend the source"]);
    let second = git(&source, &["rev-parse", "HEAD"]);
    let second_count = git(&source, &["rev-list", "--objects", &second])
        .lines()
        .count();
    let with_boundary = |budget: usize| {
        attempt(
            &second,
            &[
                "--expect-local",
                tip,
                "--reuse-boundary",
                "--object-budget",
                &budget.to_string(),
            ],
        )
    };
    let denied = with_boundary(second_count - 1);
    assert!(!denied.status.success());
    assert!(
        String::from_utf8_lossy(&denied.stderr).contains("object verification exceeds work budget")
    );
    assert_eq!(
        repo.read_branch(&branch).unwrap(),
        Some(tip.parse().unwrap())
    );
    let next = accept(with_boundary(second_count));
    assert_eq!(next["git_tip"], second);
    assert_eq!(next["reused_boundary"]["git_commit"], first);
    let exact_native: ravel::object::ObjectId =
        next["native_tip"].as_str().unwrap().parse().unwrap();
    assert_eq!(repo.read_branch(&branch).unwrap(), Some(exact_native));
    repo.verify_commit_closure(exact_native).unwrap();
}

#[test]
fn packed_inbound_bridge_reuses_verified_content_without_raising_reader_floor() {
    if !external_git() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let source = source_with_algorithm(temp.path(), "packed-inbound-source", "sha256");
    let first = git(&source, &["rev-parse", "HEAD"]);
    let receiver = temp.path().join("packed-inbound-target");
    let seeded = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .args(["git", "import"])
        .arg(&source)
        .args(["--branch", "main", "--compact-blobs", "--into"])
        .arg(&receiver)
        .output()
        .unwrap();
    assert!(seeded.status.success(), "{seeded:?}");

    let plain = temp.path().join("ordinary-inbound-target");
    fs::create_dir(&plain).unwrap();
    let ordinary = Repository::initialize(&plain).unwrap();
    let branch = "incoming".parse().unwrap();
    let fetch = |at: &std::path::Path, tip: &str, extra: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--json")
            .arg("--at")
            .arg(at)
            .args(["git", "bridge-fetch"])
            .arg(&source)
            .args([
                "--branch",
                "main",
                "--into",
                "incoming",
                "--expect-git",
                tip,
                "--packed",
            ])
            .args(extra)
            .output()
            .unwrap()
    };
    let accept = |out: std::process::Output| {
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()["bridge"].clone()
    };
    assert!(!fetch(&plain, &first, &[]).status.success());
    assert_eq!(ordinary.read_branch(&branch).unwrap(), None);
    assert!(!plain.join(".ravel/pool/packs").exists());
    assert_eq!(
        accept(fetch(&plain, &first, &["--plan"]))["packed_batches"],
        1
    );
    assert!(!plain.join(".ravel/pool/packs").exists());

    let first_receipt = accept(fetch(&receiver, &first, &[]));
    assert_eq!(first_receipt["packed_batches"], 0);
    let prior = first_receipt["native_tip"].as_str().unwrap();
    fs::write(source.join("addition"), b"the new packed inbound Blob").unwrap();
    git(&source, &["add", "addition"]);
    git(&source, &["commit", "-m", "Single new body"]);
    let second = git(&source, &["rev-parse", "HEAD"]);
    let receipt = accept(fetch(
        &receiver,
        &second,
        &["--expect-local", prior, "--reuse-boundary"],
    ));
    assert_eq!(receipt["packed_batches"], 1);
    let exact = receipt["native_tip"].as_str().unwrap().parse().unwrap();
    let reopened = Repository::open(&receiver).unwrap();
    assert_eq!(reopened.read_branch(&branch).unwrap(), Some(exact));
    reopened.verify(true).unwrap();
    let id = ravel::object::blob_id(b"the new packed inbound Blob").to_string();
    assert!(
        !receiver
            .join(".ravel/pool/objects")
            .join(&id[..2])
            .join(&id[2..])
            .exists()
    );
    let freeze = accept(fetch(
        &receiver,
        &second,
        &["--expect-local", &exact.to_string()],
    ));
    assert_eq!(freeze["packed_batches"], 0);
    assert_eq!(freeze["action"], "unchanged");
    assert!(!receiver.join("addition").exists());
}

#[test]
fn bridge_tracks_exact_attached_linked_worktree_without_touching_git_or_active_branch() {
    if !external_git() {
        eprintln!("Git executable unavailable: linked bridge integration was not exercised.");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let common = source(home, "source");
    git(&common, &["update-index", "--chmod=-x", "nested/core"]);
    git(&common, &["commit", "-m", "ordinary portable mode"]);
    let main = git(&common, &["rev-parse", "HEAD"]);
    let linked = home.join("linked");
    git(
        &common,
        &[
            "worktree",
            "add",
            "-b",
            "parallel",
            linked.to_str().unwrap(),
        ],
    );
    let native = home.join("native");
    fs::create_dir(&native).unwrap();
    let repo = ravel::repository::Repository::initialize(&native).unwrap();
    let tracking = "incoming".parse().unwrap();
    let active = repo.current_branch().unwrap();
    let git_command = |store: Option<&Path>, pin: &str, previous: Option<&str>, plan: bool| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ravel"));
        cmd.current_dir(&native)
            .args(["--json", "git", "bridge-fetch"])
            .arg(&linked)
            .args([
                "--branch",
                "parallel",
                "--expect-git",
                pin,
                "--into",
                "incoming",
            ]);
        if let Some(store) = store {
            cmd.arg("--linked-common").arg(store);
        }
        if let Some(previous) = previous {
            cmd.args(["--expect-local", previous, "--reuse-boundary"]);
        }
        if plan {
            cmd.arg("--plan");
        }
        cmd.output().unwrap()
    };
    let first = git(&linked, &["rev-parse", "HEAD"]);
    let wrong = source(home, "wrong");
    assert!(!git_command(None, &first, None, false).status.success());
    assert!(
        !git_command(Some(&wrong), &first, None, false)
            .status
            .success()
    );
    let preview = git_command(Some(&common), &first, None, true);
    assert!(preview.status.success(), "{preview:?}");
    assert_eq!(repo.read_branch(&tracking).unwrap(), None);
    let accepted = git_command(Some(&common), &first, None, false);
    assert!(accepted.status.success(), "{accepted:?}");
    let accepted: serde_json::Value = serde_json::from_slice(&accepted.stdout).unwrap();
    let previous = accepted["bridge"]["native_tip"].as_str().unwrap();
    assert_eq!(accepted["bridge"]["git_tip"], first);

    fs::write(linked.join("new"), b"committed linked bytes").unwrap();
    git(&linked, &["add", "new"]);
    git(&linked, &["commit", "-m", "linked successor"]);
    let second = git(&linked, &["rev-parse", "HEAD"]);
    fs::write(linked.join("new"), b"dirty bytes from user").unwrap();
    git(&linked, &["checkout", "--detach"]);
    assert!(
        !git_command(Some(&common), &second, Some(previous), false)
            .status
            .success()
    );
    assert_eq!(
        repo.read_branch(&tracking).unwrap().unwrap().to_string(),
        previous
    );
    git(&linked, &["checkout", "parallel"]);
    let updated = git_command(Some(&common), &second, Some(previous), false);
    assert!(updated.status.success(), "{updated:?}");
    let updated: serde_json::Value = serde_json::from_slice(&updated.stdout).unwrap();
    assert_eq!(updated["bridge"]["git_tip"], second);
    assert_eq!(updated["bridge"]["reused_boundary"]["git_commit"], first);
    assert_eq!(repo.current_branch().unwrap(), active);
    assert_eq!(repo.read_branch(&active).unwrap(), None);
    assert_eq!(git(&common, &["rev-parse", "HEAD"]), main);
    assert_eq!(git(&linked, &["rev-parse", "HEAD"]), second);
    assert_eq!(
        fs::read(linked.join("new")).unwrap(),
        b"dirty bytes from user"
    );
    repo.verify(true).unwrap();
}

#[test]
#[cfg(unix)]
fn outbound_review_ref_updates_working_git_without_changing_any_checkout() {
    if !external_git() {
        eprintln!("Git executable unavailable: review-ref interoperability was not exercised.");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let target = source(home, "working-git");
    git(&target, &["update-index", "--chmod=-x", "nested/core"]);
    git(&target, &["commit", "-m", "ordinary portable mode"]);
    let old_git = git(&target, &["rev-parse", "HEAD"]);
    let linked = home.join("linked");
    git(
        &target,
        &["worktree", "add", "-b", "linked", linked.to_str().unwrap()],
    );
    let native = home.join("native");
    cli(
        home,
        &[
            "git",
            "import",
            target.to_str().unwrap(),
            "--into",
            native.to_str().unwrap(),
            "--checkout",
        ],
    );
    let raw = |path: &Path| fs::read(path).unwrap();
    let git_index = raw(&target.join(".git/index"));
    let linked_admin = target.join(".git/worktrees/linked");
    let linked_index = raw(&linked_admin.join("index"));
    let head = raw(&target.join(".git/HEAD"));
    let linked_head = raw(&linked_admin.join("HEAD"));
    fs::write(target.join("nested/core"), b"dirty primary").unwrap();
    fs::write(linked.join("nested/core"), b"dirty linked").unwrap();
    let first = cli(&native, &["show", "@"])["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let add = |destination: &str, id: &str, expected: Option<&str>, plan: bool| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ravel"));
        cmd.current_dir(&native)
            .args(["--json", "git", "bridge-push"])
            .arg(&target);
        let (option, name) = if destination == "main" {
            ("--branch", destination)
        } else {
            ("--review-ref", destination)
        };
        cmd.args([option, name, "--expect-native", id, "--packed"]);
        if let Some(expected) = expected {
            cmd.args(["--expect-git", expected]);
        } else {
            cmd.arg("--expect-absent");
        }
        if plan {
            cmd.arg("--plan");
        }
        cmd.output().unwrap()
    };
    let review = "campaign/build";
    let review_path = "refs/ravel/review/campaign/build";
    assert!(!add("main", &first, Some(&old_git), false).status.success());
    assert!(add(review, &first, None, true).status.success());
    assert!(!target.join(".git").join(review_path).exists());
    let initial = add(review, &first, None, false);
    assert!(initial.status.success(), "{initial:?}");
    assert_eq!(git(&target, &["rev-parse", review_path]), old_git);
    fs::write(native.join("native-only"), b"review proposal").unwrap();
    cli(&native, &["add", "native-only"]);
    cli(
        &native,
        &[
            "commit",
            "-m",
            "native successor",
            "--author-name",
            "Fixture",
            "--author-email",
            "fixture@example.test",
        ],
    );
    let second = cli(&native, &["show", "@"])["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(!add(review, &second, None, false).status.success());
    let result = add(review, &second, Some(&old_git), false);
    assert!(result.status.success(), "{result:?}");
    let result: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(result["bridge"]["review_ref"], review_path);
    assert_eq!(result["bridge"]["action"], "fast_forward");
    assert_eq!(
        git(&target, &["rev-parse", review_path]),
        result["bridge"]["git_tip"]
    );
    assert_eq!(
        git(
            &target,
            &["show", "refs/ravel/review/campaign/build:native-only"]
        ),
        "review proposal"
    );
    assert_eq!(
        git(
            &target,
            &["rev-parse", "refs/heads/main", "refs/heads/linked"]
        ),
        format!("{old_git}\n{old_git}")
    );
    assert_eq!(raw(&target.join(".git/HEAD")), head);
    assert_eq!(raw(&linked_admin.join("HEAD")), linked_head);
    assert_eq!(raw(&target.join(".git/index")), git_index);
    assert_eq!(raw(&linked_admin.join("index")), linked_index);
    assert_eq!(raw(&target.join("nested/core")), b"dirty primary");
    assert_eq!(raw(&linked.join("nested/core")), b"dirty linked");
    git(&target, &["fsck", "--strict", "--no-dangling"]);
}

#[cfg(unix)]
#[test]
fn borrowed_bridge_uses_only_an_isolated_primary_and_explicit_offline_git_stores() {
    if !external_git() {
        eprintln!("Git not installed: borrowed bridge qualification was not exercised.");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let at = temp.path();
    for algorithm in ["sha1", "sha256"] {
        let root = at.join(algorithm);
        fs::create_dir(&root).unwrap();
        let donor = source_with_algorithm(&root, "donor", algorithm);
        let wrong = source_with_algorithm(&root, "wrong", algorithm);
        fs::write(donor.join("original"), b"independent approved history").unwrap();
        git(&donor, &["add", "original"]);
        git(&donor, &["commit", "-m", "approved-only ancestry"]);
        let primary = root.join("primary");
        git(
            &root,
            &[
                "clone",
                "--shared",
                donor.to_str().unwrap(),
                primary.to_str().unwrap(),
            ],
        );
        fs::write(primary.join("local"), b"unique shared-clone data").unwrap();
        git(&primary, &["add", "local"]);
        git(&primary, &["commit", "-m", "local primary only"]);
        git(&primary, &["pack-refs", "--all"]);
        assert!(!primary.join(".git/refs/heads/main").exists());
        let first = git(&primary, &["rev-parse", "main"]);
        let marker = primary.join(".git/objects/info/alternates");
        let real = fs::read(&marker).unwrap();
        let inaccessible = root.join("missing-approved-repository");
        let unused = format!("{}\n", inaccessible.display());
        fs::write(&marker, &unused).unwrap();
        let config = fs::read(primary.join(".git/config")).unwrap();
        let native = root.join("native");
        fs::create_dir(&native).unwrap();
        let repo = ravel::repository::Repository::initialize(&native).unwrap();
        let incoming = "inside".parse().unwrap();
        let invoke = |source: &Path, tip: &str, budget: &str, previous: Option<&str>| {
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_ravel"));
            cmd.current_dir(&native)
                .args(["--json", "git", "bridge-fetch"])
                .arg(&primary)
                .args([
                    "--branch",
                    "main",
                    "--into",
                    "inside",
                    "--expect-git",
                    tip,
                    "--borrowed-primary-budget",
                    budget,
                    "--missing-from",
                ])
                .arg(source);
            if let Some(expected) = previous {
                cmd.args(["--expect-local", expected, "--reuse-boundary"]);
            }
            cmd.output().unwrap()
        };
        assert!(!invoke(&donor, &first, "1", None).status.success());
        assert!(!invoke(&wrong, &first, "1048576", None).status.success());
        assert_eq!(repo.read_branch(&incoming).unwrap(), None);
        let accepted = invoke(&donor, &first, "1048576", None);
        assert!(accepted.status.success(), "{accepted:?}");
        let accepted: serde_json::Value = serde_json::from_slice(&accepted.stdout).unwrap();
        assert!(
            accepted["bridge"]["borrowed_primary_copy_bytes"]
                .as_u64()
                .unwrap()
                > 0
        );
        assert!(
            accepted["bridge"]["locally_recovered_objects"]
                .as_u64()
                .unwrap()
                > 0
        );
        let prior = accepted["bridge"]["native_tip"].as_str().unwrap();
        fs::write(&marker, &real).unwrap();
        fs::write(primary.join("next"), b"fast-forward from this source only").unwrap();
        git(&primary, &["add", "next"]);
        git(&primary, &["commit", "-m", "local successor"]);
        let next = git(&primary, &["rev-parse", "main"]);
        fs::write(&marker, &unused).unwrap();
        assert!(
            !invoke(&donor, &first, "1048576", Some(prior))
                .status
                .success()
        );
        let updated = invoke(&donor, &next, "1048576", Some(prior));
        assert!(updated.status.success(), "{updated:?}");
        let updated: serde_json::Value = serde_json::from_slice(&updated.stdout).unwrap();
        assert_eq!(updated["bridge"]["git_tip"], next);
        assert_eq!(updated["bridge"]["reused_boundary"]["git_commit"], first);
        assert_eq!(fs::read_to_string(&marker).unwrap(), unused);
        assert_eq!(fs::read(primary.join(".git/config")).unwrap(), config);
        fs::write(&marker, real).unwrap();
        let linked = root.join("linked");
        git(
            &primary,
            &[
                "worktree",
                "add",
                "-b",
                "borrowed-link",
                linked.to_str().unwrap(),
            ],
        );
        fs::write(&marker, &unused).unwrap();
        let composed = cli(
            &native,
            &[
                "git",
                "bridge-fetch",
                linked.to_str().unwrap(),
                "--linked-common",
                primary.to_str().unwrap(),
                "--branch",
                "borrowed-link",
                "--into",
                "linked",
                "--expect-git",
                &next,
                "--borrowed-primary-budget",
                "1048576",
                "--missing-from",
                donor.to_str().unwrap(),
            ],
        );
        assert_eq!(
            composed["bridge"]["native_tip"],
            updated["bridge"]["native_tip"]
        );
        assert_eq!(fs::read_to_string(&marker).unwrap(), unused);
        assert!(!inaccessible.exists());
        repo.verify(true).unwrap();
    }
}

#[test]
fn exact_native_gitlink_batch_adds_repins_and_removes_in_one_inactive_commit() {
    if !external_git() {
        eprintln!("Git executable unavailable: the exact Gitlink batch was not exercised.");
        return;
    }
    for algorithm in ["sha1", "sha256"] {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let donor = source_with_algorithm(home, "donor", algorithm);
        let before = git(&donor, &["rev-parse", "HEAD"]);
        fs::write(donor.join("nested/core"), b"exact updated content").unwrap();
        git(&donor, &["add", "nested/core"]);
        git(&donor, &["update-index", "--chmod=-x", "nested/core"]);
        git(&donor, &["commit", "-m", "advance typed donor"]);
        let after = git(&donor, &["rev-parse", "HEAD"]);
        let blob = git(&donor, &["rev-parse", "HEAD:nested/core"]);
        fs::write(donor.join("nested/core"), b"uncommitted donor content").unwrap();

        let source = source_with_algorithm(home, "source", algorithm);
        for path in ["inside/keep", "legacy/drop"] {
            git(
                &source,
                &[
                    "update-index",
                    "--add",
                    "--cacheinfo",
                    &format!("160000,{before},{path}"),
                ],
            );
        }
        let config = b"[submodule \"add\"]\n\tpath = vendor/new/add\n\turl = ../local\n";
        fs::write(source.join(".gitmodules"), config).unwrap();
        git(&source, &["add", ".gitmodules"]);
        git(&source, &["commit", "-m", "prepared submodule plan"]);
        let original = git(&source, &["rev-parse", "HEAD"]);
        let native = home.join("native");
        cli(
            home,
            &[
                "git",
                "import",
                source.to_str().unwrap(),
                "--preserve-gitlinks",
                "--into",
                native.to_str().unwrap(),
            ],
        );
        fs::rename(&source, home.join("original-offline")).unwrap();
        let repo = Repository::open(&native).unwrap();
        let main = "main".parse().unwrap();
        let review = "review".parse().unwrap();
        let start = repo.read_branch(&main).unwrap().unwrap();
        repo.compare_and_set_branch(&review, None, start).unwrap();
        fs::write(native.join("dirty"), b"staged").unwrap();
        repo.stage_files(vec!["dirty".parse().unwrap()]).unwrap();
        fs::write(native.join("dirty"), b"unstaged").unwrap();
        let staged = repo.staged_entries().unwrap();
        let start_arg = start.to_string();
        let plan = home.join("pins.json");
        let add = |path: &str, new: &str| {
            serde_json::json!({
                "op":"add", "path":path, "new":new, "donor":"donor"
            })
        };
        let repin = |expected: &str| {
            serde_json::json!({
                "op":"repin", "path":"inside/keep", "expect":expected, "new":after, "donor":"donor"
            })
        };
        let remove = serde_json::json!({"op":"remove", "path":"legacy/drop", "expect":before});
        let attempt = |branch, edits: Vec<serde_json::Value>, succeeds| {
            fs::write(
                &plan,
                serde_json::to_vec(&serde_json::json!({
                    "schema":1, "algorithm":algorithm, "edits":edits
                }))
                .unwrap(),
            )
            .unwrap();
            let output = Command::new(env!("CARGO_BIN_EXE_ravel"))
                .arg("--json")
                .arg("--at")
                .arg(&native)
                .args([
                    "git",
                    "edit-gitlinks",
                    plan.to_str().unwrap(),
                    "--branch",
                    branch,
                    "--expect-native",
                    &start_arg,
                    "-m",
                    "Exact dependency transaction",
                    "--author-name",
                    "Fixture",
                    "--author-email",
                    "fixture@example.test",
                ])
                .output()
                .unwrap();
            assert_eq!(output.status.success(), succeeds, "{:?}", output);
            if succeeds {
                serde_json::from_slice(&output.stdout).unwrap()
            } else {
                serde_json::Value::Null
            }
        };
        for edits in [
            vec![add("new", &after), add("new/disjoint", &after)],
            vec![add("place/new", &after), add("PLACE/other", &after)],
            vec![add("Nested/new", &after)],
            vec![add("blob/new", &after)],
            vec![add("blob", &after)],
            vec![add("special/.GITMODULES/sub", &after)],
            vec![add("vendor/new/add", &after), repin(&after), remove.clone()],
            vec![repin(&before), add("vendor/new/add", &blob), remove.clone()],
        ] {
            attempt("review", edits, false);
            assert_eq!(repo.read_branch(&review).unwrap(), Some(start));
        }
        let edits = || {
            vec![
                add("vendor/new/add", &after),
                repin(&before),
                remove.clone(),
            ]
        };
        attempt("main", edits(), false);
        let receipt = attempt("review", edits(), true);
        attempt("review", edits(), false);
        let reviewed = repo.read_branch(&review).unwrap().unwrap();
        assert_eq!(
            receipt["gitlink_batch"]["native_commit"],
            reviewed.to_string()
        );
        assert_eq!(
            receipt["gitlink_batch"]["edits"].as_array().unwrap().len(),
            3
        );
        assert_eq!(repo.current_branch().unwrap(), main);
        assert_eq!(repo.read_branch(&main).unwrap(), Some(start));
        assert_eq!(repo.staged_entries().unwrap(), staged);
        assert_eq!(fs::read(native.join("dirty")).unwrap(), b"unstaged");
        let facts = cli(&native, &["git", "gitlinks", "branch:review"]);
        let pins = facts["gitlinks"].as_array().unwrap();
        assert_eq!(
            pins.iter()
                .map(|pin| pin["path"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["inside/keep", "vendor/new/add"]
        );
        assert!(pins.iter().all(|pin| pin["commit"] == after));
        let projection = home.join("projection");
        cli(
            &native,
            &[
                "git",
                "materialize",
                "branch:review",
                "--into",
                projection.to_str().unwrap(),
                "--bind",
                &format!("inside/keep={}", donor.display()),
                "--path",
                "inside/keep/nested/core",
            ],
        );
        assert_eq!(
            fs::read(projection.join("inside/keep/nested/core")).unwrap(),
            b"exact updated content"
        );

        fs::rename(&donor, home.join("donor-offline")).unwrap();
        cli(&native, &["verify", "--deep"]);
        let result = home.join("return");
        cli(
            &native,
            &[
                "git",
                "export",
                "--algorithm",
                algorithm,
                "--into",
                result.to_str().unwrap(),
            ],
        );
        assert_eq!(git(&result, &["rev-parse", "review^"]), original);
        assert_eq!(git(&result, &["rev-parse", "main"]), original);
        assert_eq!(
            git(&result, &["ls-tree", "review", "inside/keep"]),
            format!("160000 commit {after}\tinside/keep")
        );
        assert_eq!(
            git(&result, &["ls-tree", "review", "vendor/new/add"]),
            format!("160000 commit {after}\tvendor/new/add")
        );
        assert_eq!(git(&result, &["ls-tree", "review", "legacy/drop"]), "");
        assert_eq!(
            git(&result, &["show", "review:.gitmodules"]),
            std::str::from_utf8(config).unwrap().trim_end()
        );
        git(&result, &["fsck", "--full", "--strict"]);
    }
}

#[test]
fn gitlink_plan_commits_exact_modules_and_typed_paths_together() {
    if !external_git() {
        eprintln!("Git executable unavailable: exact Git modules plan not exercised.");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let at = tmp.path();
    let donor = source(at, "dependency");
    let pin = git(&donor, &["rev-parse", "HEAD"]);
    let base_source = source(at, "origin");
    let initial_git = git(&base_source, &["rev-parse", "HEAD"]);
    let native = at.join("native");
    cli(
        at,
        &[
            "git",
            "import",
            base_source.to_str().unwrap(),
            "--into",
            native.to_str().unwrap(),
        ],
    );
    let repo = Repository::open(&native).unwrap();
    let main = "main".parse().unwrap();
    let side = "review".parse().unwrap();
    let base = repo.read_branch(&main).unwrap().unwrap();
    repo.compare_and_set_branch(&side, None, base).unwrap();
    let plan = at.join("revision.json");
    let file = at.join("literal-config");
    let add = |path| serde_json::json!({"op":"add","path":path,"new":pin,"donor":"dependency"});
    let remove = |path| serde_json::json!({"op":"remove","path":path,"expect":pin});
    let request = |expect: &str, edits, metadata, payload: &[u8], succeeds| {
        fs::write(&file, payload).unwrap();
        fs::write(
            &plan,
            serde_json::to_vec(&serde_json::json!({
                "schema":1, "algorithm":"sha1", "edits":edits, "gitmodules":metadata,
            }))
            .unwrap(),
        )
        .unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .arg("--json")
            .arg("--at")
            .arg(&native)
            .args([
                "git",
                "edit-gitlinks",
                plan.to_str().unwrap(),
                "--branch",
                "review",
                "--expect-native",
                expect,
                "-m",
                "Exact Gitlink and config",
                "--author-name",
                "Fixture",
                "--author-email",
                "fixture@example.test",
            ])
            .output()
            .unwrap();
        assert_eq!(out.status.success(), succeeds, "{out:?}");
        if succeeds {
            serde_json::from_slice(&out.stdout).unwrap()
        } else {
            serde_json::Value::Null
        }
    };
    let add_file = serde_json::json!({"op":"add","file":"literal-config"});
    let one = b"# preserve this literal comment\n[submodule \"alpha\"]\n path = vendors/alpha\n url = ../first\n";
    let both = b"# same exact config bytes\n[submodule \"alpha\"]\n path = vendors/alpha\n url = ../first\n[submodule \"beta\"]\n path = vendors/beta\n url = ../second\n";
    request(
        &base.to_string(),
        vec![add("vendors/beta")],
        add_file.clone(),
        one,
        false,
    );
    request(
        &base.to_string(),
        vec![add("vendors/alpha")],
        add_file.clone(),
        b"[submodule \"alpha\"]\n path = vendors/alpha\n url = ../first\n update = unrecognized\n",
        false,
    );
    assert_eq!(repo.read_branch(&side).unwrap(), Some(base));
    let initial = request(
        &base.to_string(),
        vec![add("vendors/alpha"), add("vendors/beta")],
        add_file,
        both,
        true,
    );
    let first = initial["gitlink_batch"]["native_commit"].as_str().unwrap();
    let first_blob = initial["gitlink_batch"]["gitmodules"]["next_blob"]
        .as_str()
        .unwrap();
    assert_eq!(first_blob, ravel::object::blob_id(both).to_string());
    let update = serde_json::json!({"op":"replace","expect":first_blob,"file":"literal-config"});
    let omitted = serde_json::json!({"op":"remove","expect":first_blob});
    request(first, vec![remove("vendors/beta")], omitted, b"", false);
    request(
        first,
        vec![remove("vendors/beta")],
        update.clone(),
        both,
        false,
    );
    let revised = request(first, vec![remove("vendors/beta")], update, one, true);
    let second = revised["gitlink_batch"]["native_commit"].as_str().unwrap();
    let second_blob = revised["gitlink_batch"]["gitmodules"]["next_blob"]
        .as_str()
        .unwrap();
    assert_eq!(second_blob, ravel::object::blob_id(one).to_string());
    let config = cli(
        &native,
        &["git", "gitlinks", "branch:review", "--with-config"],
    );
    assert_eq!(config["gitmodules_blob"], second_blob);

    request(
        second,
        vec![remove("vendors/alpha")],
        serde_json::json!({"op":"remove","expect":first_blob}),
        b"",
        false,
    );
    let retired = request(
        second,
        vec![remove("vendors/alpha")],
        serde_json::json!({"op":"remove","expect":second_blob}),
        b"",
        true,
    );
    assert!(retired["gitlink_batch"]["gitmodules"]["next_blob"].is_null());
    assert_eq!(repo.read_branch(&main).unwrap(), Some(base));
    assert_eq!(repo.current_branch().unwrap(), main);
    assert!(!native.join(".gitmodules").exists());

    fs::rename(&donor, at.join("donor-offline")).unwrap();
    let exported = at.join("returned");
    cli(
        &native,
        &["git", "export", "--into", exported.to_str().unwrap()],
    );
    assert_eq!(git(&exported, &["rev-parse", "review^^^"]), initial_git);
    assert!(git(&exported, &["ls-tree", "review", ".gitmodules", "vendors"]).is_empty());
    assert_eq!(
        git(&exported, &["show", "review^:.gitmodules"]),
        std::str::from_utf8(one).unwrap().trim_end()
    );
    assert_eq!(
        git(&exported, &["show", "review^^:.gitmodules"]),
        std::str::from_utf8(both).unwrap().trim_end()
    );
    assert!(git(&exported, &["ls-tree", "review^^", "vendors/beta"]).contains(&pin));
    assert!(git(&exported, &["ls-tree", "review^", "vendors/beta"]).is_empty());
    git(&exported, &["fsck", "--full", "--strict"]);
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
#[test]
fn ordinary_git_export_packs_wide_history_and_keeps_narrow_exports_loose() {
    if !external_git() {
        eprintln!("Git executable unavailable; automatic Git export was not exercised.");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let git_source = source(root, "git-source");
    let short = git(&git_source, &["rev-parse", "HEAD"]);
    git(&git_source, &["branch", "small", &short]);
    fs::create_dir(git_source.join("wide")).unwrap();
    for row in 0..1025u32 {
        fs::write(
            git_source.join(format!("wide/member-{row:04}")),
            row.to_le_bytes(),
        )
        .unwrap();
    }
    git(&git_source, &["add", "wide"]);
    git(
        &git_source,
        &["commit", "-m", "Distinct objects under one new tree"],
    );
    let wide = git(&git_source, &["rev-parse", "HEAD"]);
    let native = root.join("native");
    cli(
        root,
        &[
            "git",
            "import",
            git_source.to_str().unwrap(),
            "--into",
            native.to_str().unwrap(),
        ],
    );
    let outputs = [
        ("automatic-wide", "main", &wide, false, true),
        ("automatic-small", "small", &short, false, false),
        ("explicit-loose", "main", &wide, true, false),
    ];
    for (name, branch, tip, loose, packed) in outputs {
        let into = root.join(name);
        let mut args = vec![
            "git",
            "export",
            "--from",
            branch,
            "--into",
            into.to_str().unwrap(),
        ];
        if loose {
            args.push("--loose");
        }
        let exported = cli(&native, &args);
        assert_eq!(
            exported["export"]
                .get("object_storage")
                .and_then(|v| v.as_str()),
            packed.then_some("pack")
        );
        let physical = fs::read_dir(into.join("objects/pack"))
            .unwrap()
            .filter_map(Result::ok)
            .filter(|row| row.path().extension().is_some_and(|ext| ext == "pack"))
            .count();
        assert_eq!(physical, usize::from(packed));
        assert_eq!(&git(&into, &["rev-parse", "main"]), tip);
        git(&into, &["fsck", "--full", "--strict"]);
    }
}

#[test]
fn ordinary_git_migration_streams_oversized_base_blobs_without_an_external_executable() {
    use std::io::{Seek as _, SeekFrom, Write as _};
    if !external_git() {
        eprintln!("Git unavailable: creating the oversized loose object fixture needs Git.");
        return;
    }
    for algorithm in ["sha1", "sha256"] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let source = source_with_algorithm(root, "origin", algorithm);
        git(&source, &["config", "gc.auto", "0"]);
        let length = (65 << 20) + 173;
        let payload = source.join("large.dat");
        let mut file = fs::File::create(&payload).unwrap();
        file.set_len(length).unwrap();
        file.write_all(b"first exact bytes").unwrap();
        file.seek(SeekFrom::Start(length - 16)).unwrap();
        file.write_all(b"last exact bytes").unwrap();
        drop(file);
        git(&source, &["add", "large.dat"]);
        git(&source, &["commit", "-m", "one streamed loose blob"]);
        let tip = git(&source, &["rev-parse", "HEAD"]);
        let blob = git(&source, &["rev-parse", "HEAD:large.dat"]);
        let loose = source
            .join(".git/objects")
            .join(&blob[..2])
            .join(&blob[2..]);
        assert!(loose.is_file());
        let invoke = |at: &std::path::Path, args: &[&str]| {
            Command::new(env!("CARGO_BIN_EXE_ravel"))
                .current_dir(at)
                .env("PATH", "")
                .arg("--json")
                .args(args)
                .output()
                .unwrap()
        };
        let accepted = |at: &std::path::Path, args: &[&str]| {
            let result = invoke(at, args);
            assert!(result.status.success(), "{result:?}");
            serde_json::from_slice::<serde_json::Value>(&result.stdout).unwrap()
        };
        let at = source.to_str().unwrap();
        let native = root.join("native");
        let native_name = native.to_str().unwrap();
        let inspect = accepted(root, &["git", "inspect", at]);
        assert!(
            inspect["inspection"]["declared_blob_bytes"]
                .as_u64()
                .unwrap()
                >= length
        );
        assert!(
            !inspect["inspection"]["native_import_verified"]
                .as_bool()
                .unwrap()
        );
        let checked = accepted(root, &["git", "check", at]);
        assert_eq!(checked["check"]["exact_ref_roundtrip"], true);
        accepted(
            root,
            &["git", "import", at, "--into", native_name, "--checkout"],
        );
        accepted(&native, &["verify", "--deep"]);
        assert_eq!(
            git(
                &source,
                &["hash-object", native.join("large.dat").to_str().unwrap()]
            ),
            blob
        );

        let returned = root.join("returned.git");
        accepted(
            &native,
            &[
                "git",
                "export",
                "--into",
                returned.to_str().unwrap(),
                "--algorithm",
                algorithm,
            ],
        );
        assert_eq!(git(&returned, &["rev-parse", "HEAD"]), tip);
        assert_eq!(git(&returned, &["rev-parse", "HEAD:large.dat"]), blob);
        git(&returned, &["fsck", "--full", "--strict"]);

        let original = fs::metadata(&loose).unwrap();
        let mut writable = original.permissions();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            writable.set_mode(writable.mode() | 0o200);
        }
        #[cfg(not(unix))]
        writable.set_readonly(false);
        fs::set_permissions(&loose, writable).unwrap();
        let mut trailing = fs::OpenOptions::new().append(true).open(&loose).unwrap();
        trailing.write_all(b"not part of the zlib stream").unwrap();
        drop(trailing);
        let refused = root.join("trailing");
        assert!(
            !invoke(
                root,
                &["git", "import", at, "--into", refused.to_str().unwrap()]
            )
            .status
            .success()
        );
        assert!(!refused.exists());
        fs::OpenOptions::new()
            .write(true)
            .open(&loose)
            .unwrap()
            .set_len(original.len())
            .unwrap();
        fs::set_permissions(&loose, original.permissions()).unwrap();
        git(
            &source,
            &[
                "-c",
                "pack.window=0",
                "-c",
                "pack.depth=0",
                "gc",
                "--prune=now",
            ],
        );
        assert!(!loose.exists());
        let packed_native = root.join("packed-direct");
        accepted(
            root,
            &[
                "git",
                "import",
                at,
                "--into",
                packed_native.to_str().unwrap(),
            ],
        );
        accepted(&packed_native, &["verify", "--deep"]);
        let second_return = root.join("packed-direct-return.git");
        accepted(
            &packed_native,
            &[
                "git",
                "export",
                "--algorithm",
                algorithm,
                "--into",
                second_return.to_str().unwrap(),
            ],
        );
        assert_eq!(git(&second_return, &["rev-parse", "HEAD"]), tip);
        git(&second_return, &["fsck", "--full", "--strict"]);
    }
}

#[test]
fn sha256_self_contained_reference_delta_migrates_without_git() {
    use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
    if !external_git() {
        eprintln!("Git unavailable: the reference-delta fixture needs Git.");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let source = source_with_algorithm(home, "delta-source", "sha256");
    git(&source, &["config", "gc.auto", "0"]);
    let length = (65 << 20) + 17;
    let payload = source.join("large.dat");
    let mut input = fs::File::create(&payload).unwrap();
    input.set_len(length).unwrap();
    input.write_all(b"immutable prefix").unwrap();
    input.seek(SeekFrom::Start(length - 16)).unwrap();
    input.write_all(b"immutable suffix").unwrap();
    drop(input);
    git(&source, &["add", "large.dat"]);
    git(&source, &["commit", "-m", "large base"]);
    let first = git(&source, &["rev-parse", "HEAD:large.dat"]);
    let mut input = fs::OpenOptions::new().write(true).open(&payload).unwrap();
    input.seek(SeekFrom::Start(length / 2)).unwrap();
    input.write_all(b"an exact new interior").unwrap();
    drop(input);
    git(&source, &["add", "large.dat"]);
    git(&source, &["commit", "-m", "large edited file"]);
    let second = git(&source, &["rev-parse", "HEAD:large.dat"]);
    let tip = git(&source, &["rev-parse", "HEAD"]);
    git(
        &source,
        &[
            "-c",
            "core.bigFileThreshold=1g",
            "-c",
            "repack.useDeltaBaseOffset=false",
            "repack",
            "-a",
            "-d",
            "-f",
            "--window=10",
            "--depth=10",
        ],
    );
    git(&source, &["prune-packed"]);
    let mut reference = None;
    for entry in fs::read_dir(source.join(".git/objects/pack")).unwrap() {
        let index = entry.unwrap().path();
        if index.extension().is_none_or(|ext| ext != "idx") {
            continue;
        }
        let report = git(&source, &["verify-pack", "-v", index.to_str().unwrap()]);
        for line in report.lines() {
            let row: Vec<_> = line.split_ascii_whitespace().collect();
            if row.len() != 7 || ![&*first, &*second].contains(&row[0]) {
                continue;
            }
            let mut pack = fs::File::open(index.with_extension("pack")).unwrap();
            pack.seek(SeekFrom::Start(row[4].parse().unwrap())).unwrap();
            let mut header = [0];
            pack.read_exact(&mut header).unwrap();
            assert_eq!((header[0] >> 4) & 7, 7, "fixture has a genuine REF_DELTA");
            reference = Some(row[0].to_owned());
        }
    }
    let reference = reference.expect("Git must store one of the two large Blobs as REF_DELTA");
    assert!(
        !source
            .join(".git/objects")
            .join(&reference[..2])
            .join(&reference[2..])
            .exists()
    );
    let inspection = cli(home, &["git", "inspect", source.to_str().unwrap()]);
    assert_eq!(inspection["inspection"]["result"], "metadata_checks_clear");
    assert_eq!(inspection["inspection"]["native_import_verified"], false);
    assert_eq!(inspection["inspection"]["large_blob_headers"]["count"], 2);
    assert_eq!(
        inspection["inspection"]["large_blob_headers"]["declared_bytes"],
        2 * length
    );
    assert_eq!(
        inspection["inspection"]["large_blob_headers"]["packed_deltas"],
        1
    );
    let native = home.join("native");
    let returned = home.join("returned.git");
    let invoke = |at: &Path, arguments: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_ravel"))
            .current_dir(at)
            .env("PATH", "")
            .args(arguments)
            .output()
            .unwrap();
        assert!(out.status.success(), "{arguments:?}: {out:?}");
    };
    invoke(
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
    let offline = home.join("origin-offline");
    fs::rename(source, offline).unwrap();
    invoke(&native, &["verify", "--deep"]);
    invoke(
        &native,
        &[
            "git",
            "export",
            "--algorithm",
            "sha256",
            "--into",
            returned.to_str().unwrap(),
        ],
    );
    assert_eq!(git(&returned, &["rev-parse", "HEAD"]), tip);
    assert_eq!(git(&returned, &["rev-parse", "HEAD:large.dat"]), second);
    assert_eq!(git(&returned, &["rev-parse", "HEAD~1:large.dat"]), first);
    assert_eq!(
        git(
            &returned,
            &["hash-object", native.join("large.dat").to_str().unwrap()]
        ),
        second
    );
    git(&returned, &["fsck", "--full", "--strict"]);
}

#[cfg(windows)]
#[test]
fn windows_detached_link_export_preserves_checked_file_and_directory_targets() {
    use std::os::windows::fs::FileTypeExt;
    if !external_git() {
        assert!(std::env::var_os("RAVEL_REQUIRE_WINDOWS_LINKS").is_none());
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let source = source(home, "windows-link-shapes");
    let add_link = |name: &str, bytes: &[u8]| {
        fs::write(source.join("untracked-link-data"), bytes).unwrap();
        let id = git(&source, &["hash-object", "-w", "untracked-link-data"]);
        git(
            &source,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("120000,{id},{name}"),
            ],
        );
        fs::remove_file(source.join("untracked-link-data")).unwrap();
    };
    add_link("dir-link", b"nested");
    add_link("aliases/file-link", b"../blob");
    git(
        &source,
        &["commit", "-m", "retain two portable link shapes"],
    );
    let pinned = git(&source, &["rev-parse", "HEAD"]);
    let native = home.join("native");
    cli(
        home,
        &[
            "git",
            "import",
            source.to_str().unwrap(),
            "--from-commit",
            &pinned,
            "--into",
            native.to_str().unwrap(),
        ],
    );
    let called = |at: &Path, args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .args(["--json", "--at"])
            .arg(at)
            .args(args)
            .output()
            .unwrap()
    };
    let detached = home.join("export");
    let args = [
        "materialize",
        "@",
        "--into",
        detached.to_str().unwrap(),
        "--safe-links",
    ];
    let mut omitted = args.to_vec();
    omitted.extend(["--path", "aliases/file-link"]);
    let missing = called(&native, &omitted);
    assert!(!missing.status.success() && !detached.exists());
    assert!(
        String::from_utf8_lossy(&missing.stderr).contains("missing, unselected, or another link"),
        "{missing:?}",
    );
    let observation = called(&native, &args);
    if !observation.status.success() {
        assert!(
            String::from_utf8_lossy(&observation.stderr).contains("denied symbolic link creation"),
            "{observation:?}"
        );
        assert!(!detached.exists());
        cli(
            &native,
            &[
                "materialize",
                "@",
                "--into",
                detached.to_str().unwrap(),
                "--literal-links",
            ],
        );
        assert_eq!(fs::read(detached.join("dir-link")).unwrap(), b"nested");
        assert!(
            std::env::var_os("RAVEL_REQUIRE_WINDOWS_LINKS").is_none(),
            "The mandatory native symlink lane could not create a real reparse link"
        );
        return;
    }
    let outcome: serde_json::Value = serde_json::from_slice(&observation.stdout).unwrap();
    assert_eq!(outcome["linked_export"]["links"], 2);
    let check = |root: &Path| {
        let dir = root.join("dir-link");
        let file = root.join("aliases/file-link");
        assert!(
            fs::symlink_metadata(&dir)
                .unwrap()
                .file_type()
                .is_symlink_dir()
        );
        assert!(
            fs::symlink_metadata(&file)
                .unwrap()
                .file_type()
                .is_symlink_file()
        );
        assert_eq!(
            fs::read_link(&file)
                .unwrap()
                .to_str()
                .unwrap()
                .replace('\\', "/"),
            "../blob"
        );
        assert_eq!(fs::read(dir.join("core")).unwrap(), b"original text\n");
        assert_eq!(fs::read(&file).unwrap(), b"\0binary\r\n");
    };
    check(&detached);
    assert!(!called(&native, &args).status.success());
    check(&detached);
    let superproject = source_with_algorithm(home, "windows-link-binding", "sha1");
    git(
        &superproject,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{pinned},deps/component"),
        ],
    );
    git(
        &superproject,
        &["commit", "-m", "mount the exact checked links"],
    );
    let bound_repo = home.join("bound-native");
    cli(
        home,
        &[
            "git",
            "import",
            superproject.to_str().unwrap(),
            "--preserve-gitlinks",
            "--into",
            bound_repo.to_str().unwrap(),
        ],
    );
    let bound_output = home.join("donor-export");
    let binding = format!("deps/component={}", source.display());
    let bound = cli(
        &bound_repo,
        &[
            "git",
            "materialize",
            "--into",
            bound_output.to_str().unwrap(),
            "--bind",
            &binding,
            "--safe-links",
        ],
    );
    assert_eq!(bound["materialized"]["links"], 2);
    check(&bound_output.join("deps/component"));
    assert!(!native.join("dir-link").exists());
    assert!(
        Repository::open(&native)
            .unwrap()
            .staged_entries()
            .unwrap()
            .is_empty()
    );
}
