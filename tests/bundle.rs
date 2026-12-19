use ravel::{format::Identity, repository::Repository, selector::Revision};
use std::{fs, process::Command};
#[test]
fn native_bundle_is_exact_deterministic_and_fails_closed_on_bad_input() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let repo_dir = root.join("original");
    fs::create_dir(&repo_dir).unwrap();
    let repo = Repository::initialize(&repo_dir).unwrap();
    let main = "main".parse().unwrap();
    let who = Identity {
        name: b"A".to_vec(),
        email: b"a@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    fs::write(repo_dir.join("f"), vec![7; 256 * 1024]).unwrap();
    repo.stage_files(vec!["f".parse().unwrap()]).unwrap();
    let first = repo
        .commit_staged(&main, who.clone(), b"first".to_vec())
        .unwrap();
    fs::write(repo_dir.join("f"), vec![9; 256 * 1024]).unwrap();
    repo.stage_files(vec!["f".parse().unwrap()]).unwrap();
    let last = repo.commit_staged(&main, who, b"next".to_vec()).unwrap();
    let path = root.join("native.bundle");
    let duplicate = root.join("again.bundle");
    let receipt = repo.write_bundle(&Revision::Current, &path).unwrap();
    repo.write_bundle(&Revision::Commit(last), &duplicate)
        .unwrap();
    let bytes = fs::read(&path).unwrap();
    assert_eq!(fs::read(&duplicate).unwrap(), bytes);
    assert!(repo.write_bundle(&Revision::Current, &path).is_err());
    let scratch = root.join("scratch");
    fs::create_dir(&scratch).unwrap();
    let verify = |input: &std::path::Path| {
        Command::new(env!("CARGO_BIN_EXE_ravel"))
            .args(["--json", "bundle", "verify"])
            .arg(input)
            .arg("--scratch")
            .arg(&scratch)
            .output()
            .unwrap()
    };
    let dry = verify(&path);
    assert!(dry.status.success(), "{dry:?}");
    let decoded: serde_json::Value = serde_json::from_slice(&dry.stdout).unwrap();
    assert_eq!(decoded["verified_in_scratch"], true);
    assert_eq!(decoded["bundle"]["commit"], last.to_string());
    assert!(fs::read_dir(&scratch).unwrap().next().is_none());
    assert_eq!(fs::read(&path).unwrap(), bytes);
    let dest = root.join("restored");
    let output = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .args(["--json", "bundle", "restore"])
        .arg(&path)
        .arg("--into")
        .arg(&dest)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let restored = Repository::open(&dest).unwrap();
    assert_eq!(restored.read_branch(&main).unwrap(), Some(last));
    assert_eq!(
        restored
            .inspect_revision(&Revision::Current)
            .unwrap()
            .commit
            .parents,
        vec![first]
    );
    assert_eq!(restored.verify(true).unwrap().objects.commits, 2);
    assert_eq!(receipt.source_repository, repo.info().id);
    for (name, bad) in [
        ("truncated", bytes[..bytes.len() - 1].to_vec()),
        ("modified", {
            let mut bad = bytes.clone();
            let last = bad.len() - 1;
            bad[last] ^= 1;
            bad
        }),
        ("trailing", {
            let mut bad = bytes;
            bad.push(0);
            bad
        }),
    ] {
        let bad_input = root.join(format!("{name}.bundle"));
        let output = root.join(name);
        fs::write(&bad_input, bad).unwrap();
        assert!(!verify(&bad_input).status.success());
        assert!(fs::read_dir(&scratch).unwrap().next().is_none());
        assert!(ravel::bundle::restore(&bad_input, &output).is_err());
        assert!(Repository::open(&output).is_err());
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        assert!(!output.exists());
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        assert!(Repository::initialize(&output).is_err());
    }
}

#[test]
fn incremental_bundle_omits_verified_base_and_never_moves_an_active_branch() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let dir = root.join("source");
    fs::create_dir(&dir).unwrap();
    let src = Repository::initialize(&dir).unwrap();
    let who = Identity {
        name: b"A".to_vec(),
        email: b"a@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let main = "main".parse().unwrap();
    fs::write(dir.join("big"), vec![17; 1024 * 1024]).unwrap();
    src.stage_files(vec!["big".parse().unwrap()]).unwrap();
    let one = src
        .commit_staged(&main, who.clone(), b"seed".to_vec())
        .unwrap();
    fs::write(dir.join("small"), b"new text").unwrap();
    src.stage_files(vec!["small".parse().unwrap()]).unwrap();
    let two = src.commit_staged(&main, who, b"advance".to_vec()).unwrap();
    let seed = root.join("seed.bundle");
    let delta = root.join("delta.bundle");
    let full = root.join("full.bundle");
    src.write_bundle(&Revision::Commit(one), &seed).unwrap();
    let receipt = src
        .write_bundle_from(&Revision::Commit(two), Some(&Revision::Commit(one)), &delta)
        .unwrap();
    src.write_bundle(&Revision::Commit(two), &full).unwrap();
    assert_eq!(receipt.base, Some(one.to_string()));
    assert!(fs::metadata(&delta).unwrap().len() * 100 < fs::metadata(&full).unwrap().len());
    let dest = root.join("dest");
    ravel::bundle::restore(&seed, &dest).unwrap();
    let repo = Repository::open(&dest).unwrap();
    let inbox = "review".parse().unwrap();
    assert!(repo.receive_bundle(&delta, &main, Some(one)).is_err());
    assert!(repo.receive_bundle(&delta, &inbox, Some(two)).is_err());
    assert_eq!(repo.read_branch(&inbox).unwrap(), None);
    let big = ravel::object::blob_id(&vec![17; 1024 * 1024]).to_string();
    let loose = dest
        .join(".ravel/pool/objects")
        .join(&big[..2])
        .join(&big[2..]);
    let exact = fs::read(&loose).unwrap();
    let mut bad = exact.clone();
    *bad.last_mut().unwrap() ^= 1;
    fs::write(&loose, bad).unwrap();
    let refusal = repo.receive_bundle(&delta, &inbox, Some(one)).unwrap_err();
    assert!(refusal.to_string().contains(&big));
    assert_eq!(repo.read_branch(&inbox).unwrap(), None);
    assert_eq!(repo.read_branch(&main).unwrap(), Some(one));
    fs::write(&loose, exact).unwrap();
    repo.receive_bundle(&delta, &inbox, Some(one)).unwrap();
    assert_eq!(repo.read_branch(&main).unwrap(), Some(one));
    assert_eq!(repo.read_branch(&inbox).unwrap(), Some(two));
    assert!(!dest.join("small").exists());
    assert_eq!(repo.verify(true).unwrap().objects.commits, 2);
}

#[test]
fn disposable_incremental_chain_requires_every_exact_predecessor() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let source = root.join("source");
    fs::create_dir(&source).unwrap();
    let repo = Repository::initialize(&source).unwrap();
    let who = Identity {
        name: b"A".to_vec(),
        email: b"a@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let branch = "main".parse().unwrap();
    let write = |bytes: &[u8]| {
        fs::write(source.join("file"), bytes).unwrap();
        repo.stage_files(vec!["file".parse().unwrap()]).unwrap();
        repo.commit_staged(&branch, who.clone(), bytes.to_vec())
            .unwrap()
    };
    let a = write(b"base");
    let b = write(b"one");
    let c = write(b"two");
    let full = root.join("base.ravel");
    let first = root.join("first.ravel");
    let second = root.join("second.ravel");
    repo.write_bundle(&Revision::Commit(a), &full).unwrap();
    repo.write_bundle_from(&Revision::Commit(b), Some(&Revision::Commit(a)), &first)
        .unwrap();
    repo.write_bundle_from(&Revision::Commit(c), Some(&Revision::Commit(b)), &second)
        .unwrap();
    let scratch = root.join("scratch");
    fs::create_dir(&scratch).unwrap();
    let run = |steps: &[&std::path::Path]| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ravel"));
        cmd.args(["--json", "bundle", "verify"])
            .arg(steps[0])
            .arg("--base")
            .arg(&full)
            .arg("--scratch")
            .arg(&scratch);
        for step in &steps[1..] {
            cmd.arg("--then").arg(step);
        }
        cmd.output().unwrap()
    };
    fs::rename(source, root.join("source-away")).unwrap();
    let good = run(&[&first, &second]);
    assert!(good.status.success(), "{good:?}");
    let receipt: serde_json::Value = serde_json::from_slice(&good.stdout).unwrap();
    assert_eq!(receipt["chain"]["base"]["commit"], a.to_string());
    assert_eq!(receipt["chain"]["increments"][0]["commit"], b.to_string());
    assert_eq!(receipt["chain"]["increments"][1]["commit"], c.to_string());
    assert!(fs::read_dir(&scratch).unwrap().next().is_none());
    let missing = run(&[&second]);
    assert!(!missing.status.success(), "{missing:?}");
    assert!(String::from_utf8_lossy(&missing.stderr).contains("base does not match expected base"));
    assert!(fs::read_dir(&scratch).unwrap().next().is_none());
    let wrong_order = run(&[&first, &first, &second]);
    assert!(!wrong_order.status.success(), "{wrong_order:?}");
    assert!(fs::read_dir(scratch).unwrap().next().is_none());
}

#[test]
fn complete_native_writers_never_publish_missing_or_altered_ancestor_blob() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let repo = Repository::initialize(root).unwrap();
    let who = Identity {
        name: b"Fixture".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    let main = "main".parse().unwrap();
    let mut ids = Vec::new();
    for data in [b"version one", b"version two"] {
        ids.push(
            repo.pool()
                .put_blob(data.as_slice(), data.len() as u64)
                .unwrap(),
        );
        fs::write(root.join("f"), data).unwrap();
        repo.stage_files(vec!["f".parse().unwrap()]).unwrap();
        repo.commit_staged(&main, who.clone(), data.to_vec())
            .unwrap();
    }
    let hex = ids[0].to_string();
    let blob = root
        .join(".ravel/pool/objects")
        .join(&hex[..2])
        .join(&hex[2..]);
    let original = fs::read(&blob).unwrap();
    let mut altered = original.clone();
    *altered.last_mut().unwrap() ^= 1;
    for bytes in [&altered[..], &[]] {
        if bytes.is_empty() {
            fs::remove_file(&blob).unwrap();
        } else {
            fs::write(&blob, bytes).unwrap();
            assert!(repo.verify(false).is_ok());
        }
        let before = fs::read_dir(root).unwrap().count();
        let out = root.join("not-published");
        assert!(repo.write_bundle(&Revision::Current, &out).is_err());
        assert!(
            ravel::blob_pack::BlobPack::write_revision(&repo, &Revision::Current, &out).is_err()
        );
        assert!(!out.exists());
        assert_eq!(fs::read_dir(root).unwrap().count(), before);
    }
    fs::write(blob, original).unwrap();
    assert!(
        repo.write_bundle(&Revision::Current, &root.join("recovered.rv"))
            .is_ok()
    );
    assert!(
        ravel::blob_pack::BlobPack::write_revision(
            &repo,
            &Revision::Current,
            &root.join("recovered.pack")
        )
        .is_ok()
    );
}
