use ravel::{format::Identity, repository::Repository, selector::Revision};
use std::{fs, path::Path, process::Command};

fn cli(root: &Path, args: &[&str], ok: bool) -> serde_json::Value {
    let out = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .args(["--json", "--at"])
        .arg(root)
        .arg("bundle")
        .args(args)
        .output()
        .unwrap();
    assert_eq!(out.status.success(), ok, "{out:?}");
    if ok {
        serde_json::from_slice(&out.stdout).unwrap()
    } else {
        serde_json::Value::Null
    }
}

#[test]
fn named_repo_backup_preserves_exact_history_tags_and_scope_without_workspace_bytes() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let source = root.join("original");
    fs::create_dir(&source).unwrap();
    let repo = Repository::initialize(&source).unwrap();
    let id = repo.info().id;
    let branch = "main".parse().unwrap();
    let side = "feature/portable".parse().unwrap();
    let who = || Identity {
        name: b"Exact Author".to_vec(),
        email: b"author@example.test".to_vec(),
        seconds: 2,
        offset_minutes: 0,
    };
    let commit = |branch, content: &[u8]| {
        fs::write(source.join("file"), content).unwrap();
        repo.stage_files(vec!["file".parse().unwrap()]).unwrap();
        repo.commit_staged(branch, who(), content.to_vec()).unwrap()
    };
    let common = commit(&branch, b"base");
    repo.compare_and_set_branch(&side, None, common).unwrap();
    assert!(repo.switch_identical(&side).unwrap());
    let later = commit(&side, b"feature content");
    let note = repo
        .create_tag(
            &"archive/v1".parse().unwrap(),
            common,
            Some((who(), b"exact annotation".to_vec())),
        )
        .unwrap();
    repo.create_tag(&"feature/portable".parse().unwrap(), later, None)
        .unwrap();
    #[cfg(feature = "signing")]
    let signed_tag = {
        let id = "archive/v1".parse().unwrap();
        let (statement, _) = repo.tag_statement(&id).unwrap();
        let seed = ed25519_dalek::SigningKey::from_bytes(&[5; 32]);
        (
            ravel::signing::sign(&seed, statement).unwrap(),
            seed.verifying_key(),
        )
    };
    fs::write(source.join("staged"), b"not part of a published history").unwrap();
    repo.stage_files(vec!["staged".parse().unwrap()]).unwrap();
    fs::write(source.join("file"), b"dirty working file").unwrap();
    let full = root.join("history.ravel");
    let encoded = cli(
        &source,
        &["write-refs", "--into", full.to_str().unwrap()],
        true,
    );
    let packed = root.join("history-compact.ravel");
    let packed_result = cli(
        &source,
        &[
            "write-refs",
            "--compact",
            "--into",
            packed.to_str().unwrap(),
        ],
        true,
    );
    assert_eq!(packed_result, encoded);
    let bytes = fs::read(&full).unwrap();
    let repeated = root.join("repeated.ravel");
    repo.archive_refs(&repeated).unwrap();
    assert_eq!(bytes, fs::read(&repeated).unwrap());
    assert_eq!(encoded["archive"]["repository"], id.to_string());
    assert_eq!(encoded["archive"]["active_branch"], "feature/portable");
    assert_eq!(encoded["archive"]["default_branch"], "main");
    let old_pool = repo.info().pool_id;
    drop(repo);
    fs::rename(&source, root.join("source-offline")).unwrap();

    let checked = cli(
        root,
        &[
            "verify-refs",
            full.to_str().unwrap(),
            "--scratch",
            root.to_str().unwrap(),
        ],
        true,
    );
    assert_eq!(checked["archive"], encoded["archive"]);
    assert_eq!(checked["verified_in_scratch"], true);
    let compact_checked = cli(root, &["verify-refs", packed.to_str().unwrap()], true);
    assert_eq!(compact_checked, checked);
    let packed_dest = root.join("recovered-packed");
    let compact_restored = cli(
        root,
        &[
            "restore-refs",
            packed.to_str().unwrap(),
            "--into",
            packed_dest.to_str().unwrap(),
        ],
        true,
    );
    assert_eq!(compact_restored["archive"], encoded["archive"]);
    let compact_repo = Repository::open(&packed_dest).unwrap();
    assert_eq!(compact_repo.info().id, id);
    assert_eq!(compact_repo.current_branch().unwrap(), side);
    assert_eq!(compact_repo.read_branch(&branch).unwrap(), Some(common));
    assert_eq!(compact_repo.tags().unwrap()[0].id, note.id);
    compact_repo.verify(true).unwrap();
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    {
        let native_packed = root.join("recovered-blob-pack");
        let receipt = cli(
            root,
            &[
                "restore-refs",
                packed.to_str().unwrap(),
                "--into",
                native_packed.to_str().unwrap(),
                "--packed",
            ],
            true,
        );
        assert_eq!(receipt["archive"], encoded["archive"]);
        assert_eq!(receipt["pack"]["entries"], 2);
        assert_eq!(receipt["minimum_repository_schema"], 17);
        let restored = Repository::open(&native_packed).unwrap();
        assert_eq!(restored.info().id, id);
        assert_ne!(restored.info().pool_id, old_pool);
        assert_eq!(restored.info().default_branch, "main");
        assert_eq!(restored.current_branch().unwrap(), side);
        assert_eq!(restored.read_branch(&branch).unwrap(), Some(common));
        assert_eq!(restored.read_branch(&side).unwrap(), Some(later));
        let packed_tags = restored.tags().unwrap();
        assert_eq!(packed_tags[0].id, note.id);
        assert_eq!(
            packed_tags[0].annotation.as_ref().unwrap().message,
            b"exact annotation"
        );
        assert_eq!(packed_tags[1].target, later);
        assert!(packed_tags[1].annotation.is_none());
        #[cfg(feature = "signing")]
        {
            let (statement, _) = restored
                .tag_statement(&"archive/v1".parse().unwrap())
                .unwrap();
            signed_tag.0.verify(&statement, &signed_tag.1).unwrap();
        }
        for contents in [b"base".as_slice(), b"feature content"] {
            let id = ravel::object::blob_id(contents);
            let hex = id.to_string();
            let loose = native_packed
                .join(".ravel/pool/objects")
                .join(&hex[..2])
                .join(&hex[2..]);
            assert!(!loose.exists());
            restored.pool().verify_blob(id).unwrap();
        }
        let old = root.join("archived-tag-bytes");
        restored
            .materialize(&Revision::Commit(common), &old)
            .unwrap();
        assert_eq!(fs::read(old.join("file")).unwrap(), b"base");
        let next = root.join("archived-branch-bytes");
        restored.materialize(&Revision::Current, &next).unwrap();
        assert_eq!(fs::read(next.join("file")).unwrap(), b"feature content");
        assert_eq!(restored.verify(true).unwrap().staged, 0);
        let roundtrip = root.join("reexport-named-from-packed");
        restored.archive_refs(&roundtrip).unwrap();
        assert_eq!(fs::read(roundtrip).unwrap(), bytes);
        assert!(ravel::repository_archive::restore_refs_packed(&packed, &native_packed).is_err());
    }
    let wrong_kind = root.join("wrong-logical-archive-kind");
    assert!(ravel::bundle::restore(&packed, &wrong_kind).is_err());
    assert!(!wrong_kind.exists());
    let broken_packed = root.join("trailing-compressed");
    let mut physical = fs::read(&packed).unwrap();
    physical.extend_from_slice(b"not inside the single frame");
    fs::write(&broken_packed, physical).unwrap();
    let untouched = root.join("trailing-ref-destination");
    cli(
        root,
        &[
            "restore-refs",
            broken_packed.to_str().unwrap(),
            "--into",
            untouched.to_str().unwrap(),
        ],
        false,
    );
    assert!(Repository::open(&untouched).is_err());
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    assert!(!untouched.exists());
    let destination = root.join("recovered");
    let recovered = cli(
        root,
        &[
            "restore-refs",
            full.to_str().unwrap(),
            "--into",
            destination.to_str().unwrap(),
        ],
        true,
    );
    assert_eq!(recovered["archive"], encoded["archive"]);
    let repo = Repository::open(&destination).unwrap();
    assert_eq!(repo.info().id, id);
    assert_ne!(repo.info().pool_id, old_pool);
    assert_eq!(repo.info().default_branch, "main");
    assert_eq!(repo.current_branch().unwrap(), side);
    assert_eq!(repo.read_branch(&branch).unwrap(), Some(common));
    assert_eq!(repo.read_branch(&side).unwrap(), Some(later));
    assert_eq!(repo.inspect_revision(&Revision::Current).unwrap().id, later);
    let tags = repo.tags().unwrap();
    assert_eq!(tags[0].name.as_str(), "archive/v1");
    assert_eq!(tags[0].id, note.id);
    assert_eq!(
        tags[0].annotation.as_ref().unwrap().message,
        b"exact annotation"
    );
    assert_eq!(tags[1].name.as_str(), "feature/portable");
    assert_eq!(tags[1].target, later);
    assert!(tags[1].annotation.is_none());
    #[cfg(unix)]
    {
        let alias = root.join("linked-archive");
        std::os::unix::fs::symlink(&full, &alias).unwrap();
        cli(root, &["verify-refs", alias.to_str().unwrap()], false);
    }
    assert_eq!(repo.verify(true).unwrap().staged, 0);
    assert!(!destination.join("staged").exists());
    assert!(!destination.join("file").exists());

    let broken = root.join("corrupt.ravel");
    let mut bytes = bytes;
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(&broken, bytes).unwrap();
    let absent = root.join("must-not-publish");
    cli(
        root,
        &[
            "restore-refs",
            broken.to_str().unwrap(),
            "--into",
            absent.to_str().unwrap(),
        ],
        false,
    );
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    {
        let broken_packed = root.join("packed-must-not-publish");
        assert!(ravel::repository_archive::restore_refs_packed(&broken, &broken_packed).is_err());
        assert!(!broken_packed.exists());
    }
    assert!(Repository::open(&absent).is_err());
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    assert!(!absent.exists());
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    assert!(Repository::initialize(&absent).is_err());
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
#[test]
fn named_history_can_restore_directly_to_an_independent_writable_structural_checkout() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let original = root.join("original");
    fs::create_dir(&original).unwrap();
    let repo = Repository::initialize(&original).unwrap();
    let main = "main".parse().unwrap();
    let side = "expanded".parse().unwrap();
    let identity = || Identity {
        name: b"Archive editor".to_vec(),
        email: b"editor@example.test".to_vec(),
        seconds: 31,
        offset_minutes: 0,
    };
    fs::write(original.join("shape"), b"file on the default branch").unwrap();
    repo.stage_files(vec!["shape".parse().unwrap()]).unwrap();
    let base = repo
        .commit_staged(&main, identity(), b"ordinary leaf".to_vec())
        .unwrap();
    repo.compare_and_set_branch(&side, None, base).unwrap();
    assert!(repo.switch_identical(&side).unwrap());
    repo.stage_removals(&side, vec!["shape".parse().unwrap()])
        .unwrap();
    repo.commit_staged(&side, identity(), b"remove the prior file".to_vec())
        .unwrap();
    fs::remove_file(original.join("shape")).unwrap();
    fs::create_dir(original.join("shape")).unwrap();
    fs::write(original.join("shape/nested"), b"committed nested contents").unwrap();
    repo.stage_files(vec!["shape/nested".parse().unwrap()])
        .unwrap();
    let tip = repo
        .commit_staged(&side, identity(), b"replace file with directory".to_vec())
        .unwrap();
    repo.create_tag(&"before-expand".parse().unwrap(), base, None)
        .unwrap();
    fs::write(original.join("unstaged"), b"private untracked").unwrap();
    fs::write(
        original.join("shape/nested"),
        b"dirty source must not be captured",
    )
    .unwrap();
    let archive = root.join("history.ravel");
    repo.archive_refs_compact(&archive).unwrap();
    let saved_identity = repo.info().id;
    drop(repo);
    let offline = root.join("original-offline");
    fs::rename(&original, &offline).unwrap();

    for (label, packed) in [("new-loose", false), ("new-packed", true)] {
        let new = root.join(label);
        let mut args = vec![
            "restore-refs",
            archive.to_str().unwrap(),
            "--into",
            new.to_str().unwrap(),
            "--checkout",
        ];
        if packed {
            args.push("--packed");
        }
        let receipt = cli(root, &args, true);
        assert_eq!(receipt["archive"]["repository"], saved_identity.to_string());
        assert_eq!(receipt["checkout"]["commit"], tip.to_string());
        assert_eq!(receipt["checkout"]["files"], 1);
        assert_eq!(receipt["pack"].is_object(), packed);
        let restored = Repository::open(&new).unwrap();
        assert_eq!(restored.current_branch().unwrap(), side);
        assert_eq!(restored.read_branch(&main).unwrap(), Some(base));
        assert_eq!(restored.tags().unwrap()[0].target, base);
        assert!(restored.workspace_status(true).unwrap().is_empty());
        assert!(!new.join("unstaged").exists());
        assert_eq!(
            fs::read(new.join("shape/nested")).unwrap(),
            b"committed nested contents"
        );
        fs::write(new.join("shape/nested"), b"independent revision").unwrap();
        restored
            .stage_files(vec!["shape/nested".parse().unwrap()])
            .unwrap();
        let edit = restored
            .commit_staged(&side, identity(), b"independent local edit".to_vec())
            .unwrap();
        assert_ne!(edit, tip);
        assert!(restored.workspace_status(true).unwrap().is_empty());
        restored.verify(true).unwrap();
        cli(root, &args, false);
        assert_eq!(
            fs::read(new.join("shape/nested")).unwrap(),
            b"independent revision"
        );
    }
    assert_eq!(
        fs::read(offline.join("shape/nested")).unwrap(),
        b"dirty source must not be captured"
    );
    assert_eq!(
        Repository::open(&offline)
            .unwrap()
            .read_branch(&side)
            .unwrap(),
        Some(tip)
    );
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn selected_named_archive_fences_roles_and_excludes_unrelated_retained_history() {
    use ravel::format::{Commit, MetadataObject, Mode, TreeEntry};
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let source = root.join("source");
    fs::create_dir(&source).unwrap();
    let repo = Repository::initialize(&source).unwrap();
    let main = "main".parse().unwrap();
    let release = "release/v1".parse().unwrap();
    let broken = "other/retained".parse().unwrap();
    let who = Identity {
        name: b"Fixture".to_vec(),
        email: b"fixture@example.test".to_vec(),
        seconds: 1,
        offset_minutes: 0,
    };
    fs::write(source.join("payload"), b"exact selected file").unwrap();
    repo.stage_files(vec!["payload".parse().unwrap()]).unwrap();
    let tip = repo
        .commit_staged(&main, who.clone(), b"release proof".to_vec())
        .unwrap();
    repo.compare_and_set_branch(&release, None, tip).unwrap();
    let tag = repo
        .create_tag(
            &"release/v1".parse().unwrap(),
            tip,
            Some((who.clone(), b"annotated release".to_vec())),
        )
        .unwrap();
    let pool = repo.pool();
    let unrelated_body = b"part of a different branch";
    let missing = pool
        .put_blob(&unrelated_body[..], unrelated_body.len() as u64)
        .unwrap();
    let tree = pool
        .put_metadata(&MetadataObject::Tree(vec![TreeEntry {
            name: b"unrelated".to_vec(),
            mode: Mode::File,
            child: missing,
        }]))
        .unwrap();
    let unrelated = pool
        .put_metadata(&MetadataObject::Commit(Commit {
            root: tree,
            parents: vec![tip],
            author: who.clone(),
            committer: who,
            message: b"independent".to_vec(),
            git_witness: None,
        }))
        .unwrap();
    repo.compare_and_set_branch(&broken, None, unrelated)
        .unwrap();
    let hex = missing.to_string();
    fs::remove_file(
        source
            .join(".ravel/pool/objects")
            .join(&hex[..2])
            .join(&hex[2..]),
    )
    .unwrap();

    let unmade = root.join("unmade");
    cli(
        &source,
        &["write-refs", "--into", unmade.to_str().unwrap()],
        false,
    );
    assert!(!unmade.exists());
    cli(
        &source,
        &[
            "write-refs",
            "--branch",
            "release/v1",
            "--archive-active",
            "main",
            "--into",
            unmade.to_str().unwrap(),
        ],
        false,
    );
    assert!(!unmade.exists());
    let archive = root.join("selected.ravel");
    let info = cli(
        &source,
        &[
            "write-refs",
            "--compact",
            "--branch",
            "release/v1",
            "--tag",
            "release/v1",
            "--into",
            archive.to_str().unwrap(),
        ],
        true,
    );
    assert_eq!(info["archive"]["selected_refs_only"], true);
    assert_eq!(info["archive"]["active_branch"], "release/v1");
    assert_eq!(info["archive"]["default_branch"], "release/v1");
    assert_eq!(info["archive"]["refs"].as_array().unwrap().len(), 2);
    assert_eq!(repo.current_branch().unwrap(), main);
    assert_eq!(repo.read_branch(&broken).unwrap(), Some(unrelated));
    let expected = cli(root, &["verify-refs", archive.to_str().unwrap()], true);
    assert_eq!(expected["archive"], info["archive"]);

    let restored = root.join("writable");
    let decoded = cli(
        root,
        &[
            "restore-refs",
            archive.to_str().unwrap(),
            "--into",
            restored.to_str().unwrap(),
            "--checkout",
        ],
        true,
    );
    assert_eq!(decoded["archive"], info["archive"]);
    assert_eq!(
        fs::read(restored.join("payload")).unwrap(),
        b"exact selected file"
    );
    let restored = Repository::open(&restored).unwrap();
    assert_eq!(restored.info().id, repo.info().id);
    assert_eq!(restored.read_branch(&release).unwrap(), Some(tip));
    assert_eq!(restored.read_branch(&main).unwrap(), None);
    assert_eq!(restored.read_branch(&broken).unwrap(), None);
    assert_eq!(
        restored.tag(&"release/v1".parse().unwrap()).unwrap().id,
        tag.id
    );
    restored.verify(true).unwrap();
}
