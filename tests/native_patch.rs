use ravel::{
    format::Identity,
    object::{ObjectId, blob_id},
    repository::Repository,
    selector::Revision,
};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

fn who() -> Identity {
    Identity {
        name: b"Patch Fixture".to_vec(),
        email: b"patch@example.test".to_vec(),
        seconds: 2026,
        offset_minutes: 0,
    }
}

fn ready(root: &Path, name: &str) -> (PathBuf, Repository, ObjectId) {
    let dir = root.join(name);
    fs::create_dir(&dir).unwrap();
    let repo = Repository::initialize(&dir).unwrap();
    fs::write(dir.join("replace"), b"older exact bytes").unwrap();
    fs::write(dir.join("remove"), b"retain this working file").unwrap();
    repo.stage_files(vec!["replace".parse().unwrap(), "remove".parse().unwrap()])
        .unwrap();
    let base = repo
        .commit_staged(&"main".parse().unwrap(), who(), b"base".to_vec())
        .unwrap();
    (dir, repo, base)
}

fn cli(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(root)
        .arg("--json")
        .args(args)
        .output()
        .unwrap()
}

fn json(output: Output) -> Value {
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn exact_patch_carries_only_changed_bodies_and_stages_without_touching_working_files() {
    let family = tempfile::tempdir().unwrap();
    let root = family.path();
    let (donor, source, base) = ready(root, "donor");
    let (local, target, same) = ready(root, "recipient");
    assert_eq!(base, same);
    let main = "main".parse().unwrap();
    let binary = vec![139; 128 * 1024];
    fs::write(donor.join("replace"), b"new exact bytes").unwrap();
    fs::write(donor.join("binary"), &binary).unwrap();
    source
        .stage_files(vec!["replace".parse().unwrap(), "binary".parse().unwrap()])
        .unwrap();
    source
        .stage_removals(&main, vec!["remove".parse().unwrap()])
        .unwrap();
    let after = source
        .commit_staged(&main, who(), b"target".to_vec())
        .unwrap();
    let archive = root.join("export.patch");
    let receipt = json(cli(
        &donor,
        &[
            "patch",
            "create",
            "--from",
            &base.to_string(),
            "--to",
            &after.to_string(),
            "--into",
            archive.to_str().unwrap(),
        ],
    ));
    assert_eq!(receipt["patch"]["paths"], 3);
    assert_eq!(receipt["patch"]["bodies"], 2);
    assert_eq!(
        receipt["patch"]["payload_bytes"],
        (binary.len() + b"new exact bytes".len()) as u64
    );
    let repeat = root.join("repeat.patch");
    source
        .write_patch(&Revision::Commit(base), &Revision::Commit(after), &repeat)
        .unwrap();
    let original = fs::read(&archive).unwrap();
    assert_eq!(original, fs::read(&repeat).unwrap());
    assert!(
        source
            .write_patch(&Revision::Commit(base), &Revision::Commit(after), &repeat)
            .is_err()
    );
    assert_eq!(original, fs::read(&repeat).unwrap());

    let bad_path = root.join("damaged.patch");
    let mut bad = original.clone();
    *bad.last_mut().unwrap() ^= 1; // Late corruption must not stage an earlier valid prefix.
    fs::write(&bad_path, bad).unwrap();
    assert!(
        target
            .stage_patch(&bad_path, &Revision::Commit(base), false)
            .is_err()
    );
    assert!(target.staged_entries().unwrap().is_empty());
    assert!(target.pool().verify_blob(blob_id(&binary)).is_err());

    let check = json(cli(
        &local,
        &[
            "patch",
            "stage",
            archive.to_str().unwrap(),
            "--expect",
            &base.to_string(),
            "--check",
        ],
    ));
    assert_eq!(check["result"]["staged"], false);
    assert!(target.staged_entries().unwrap().is_empty());
    assert!(target.pool().verify_blob(blob_id(&binary)).is_err());

    // There is no need to see the sender while installing the staged delta.
    fs::rename(&donor, root.join("sender-offline")).unwrap();
    let applied = json(cli(
        &local,
        &[
            "patch",
            "stage",
            archive.to_str().unwrap(),
            "--expect",
            &base.to_string(),
        ],
    ));
    assert_eq!(applied["result"]["staged"], true);
    assert_eq!(target.read_branch(&main).unwrap(), Some(base));
    assert_eq!(target.staged_entries().unwrap().len(), 2);
    assert_eq!(
        fs::read(local.join("replace")).unwrap(),
        b"older exact bytes"
    );
    assert_eq!(
        fs::read(local.join("remove")).unwrap(),
        b"retain this working file"
    );
    assert!(!local.join("binary").exists());
    assert!(
        target
            .stage_patch(&archive, &Revision::Commit(base), false)
            .is_err()
    );
    assert_eq!(
        target
            .commit_staged(&main, who(), b"target".to_vec())
            .unwrap(),
        after
    );
    target.verify(true).unwrap();
    let out = root.join("working");
    target.materialize(&Revision::Current, &out).unwrap();
    assert_eq!(fs::read(out.join("binary")).unwrap(), binary);
    assert_eq!(fs::read(out.join("replace")).unwrap(), b"new exact bytes");
    assert!(!out.join("remove").exists());
}

#[test]
fn deletion_only_patch_has_zero_bodies_and_conflicting_preimages_refuse() {
    let family = tempfile::tempdir().unwrap();
    let root = family.path();
    let (_, source, base) = ready(root, "donor");
    let (local, target, _) = ready(root, "recipient");
    let main = "main".parse().unwrap();
    source
        .stage_removals(&main, vec!["remove".parse().unwrap()])
        .unwrap();
    let end = source
        .commit_staged(&main, who(), b"delete selected file".to_vec())
        .unwrap();
    let archive = root.join("remove.patch");
    let receipt = source
        .write_patch(&Revision::Commit(base), &Revision::Commit(end), &archive)
        .unwrap();
    assert_eq!(
        (receipt.paths, receipt.bodies, receipt.payload_bytes),
        (1, 0, 0)
    );
    fs::write(local.join("remove"), b"new competing version").unwrap();
    target.stage_files(vec!["remove".parse().unwrap()]).unwrap();
    let other = target
        .commit_staged(&main, who(), b"competing version".to_vec())
        .unwrap();
    let error = target
        .stage_patch(&archive, &Revision::Commit(other), false)
        .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock);
    assert!(target.staged_entries().unwrap().is_empty());
    assert_eq!(
        fs::read(local.join("remove")).unwrap(),
        b"new competing version"
    );
    assert_eq!(target.read_branch(&main).unwrap(), Some(other));
}

#[test]
fn exact_rename_reuses_a_verified_preimage_body_without_transferring_it() {
    let family = tempfile::tempdir().unwrap();
    let root = family.path();
    let (donor, source, base) = ready(root, "donor");
    let (local, receiver, _) = ready(root, "receiver");
    let main = "main".parse().unwrap();
    fs::rename(donor.join("replace"), donor.join("moved")).unwrap();
    source
        .stage_removals(&main, vec!["replace".parse().unwrap()])
        .unwrap();
    source.stage_files(vec!["moved".parse().unwrap()]).unwrap();
    let end = source
        .commit_staged(&main, who(), b"rename".to_vec())
        .unwrap();
    let file = root.join("rename.patch");
    let receipt = source
        .write_patch(&Revision::Commit(base), &Revision::Commit(end), &file)
        .unwrap();
    assert_eq!(
        (receipt.paths, receipt.bodies, receipt.payload_bytes),
        (2, 0, 0)
    );
    receiver
        .stage_patch(&file, &Revision::Commit(base), false)
        .unwrap();
    assert!(!local.join("moved").exists());
    assert_eq!(
        receiver
            .commit_staged(&main, who(), b"rename".to_vec())
            .unwrap(),
        end
    );
    receiver.verify(true).unwrap();
}

#[test]
fn compact_patch_preserves_native_bytes_and_rejects_damage_before_staging() {
    let family = tempfile::tempdir().unwrap();
    let root = family.path();
    let (donor, source, base) = ready(root, "compact-donor");
    let (local, target, same) = ready(root, "compact-recipient");
    assert_eq!(base, same);
    let bytes = b"repeat throughout this patch\n".repeat(16_384);
    fs::write(donor.join("replace"), &bytes).unwrap();
    source
        .stage_files(vec!["replace".parse().unwrap()])
        .unwrap();
    let after = source
        .commit_staged(&"main".parse().unwrap(), who(), b"target".to_vec())
        .unwrap();
    let raw = root.join("raw");
    let packed = root.join("compact");
    let again = root.join("again");
    let from = Revision::Commit(base);
    let to = Revision::Commit(after);
    source.write_patch(&from, &to, &raw).unwrap();
    let receipt = json(cli(
        &donor,
        &[
            "patch",
            "create",
            "--from",
            &base.to_string(),
            "--to",
            &after.to_string(),
            "--into",
            packed.to_str().unwrap(),
            "--compact",
        ],
    ));
    assert_eq!(receipt["patch"]["paths"], 1);
    assert_eq!(receipt["patch"]["payload_bytes"], bytes.len());
    source.write_compact_patch(&from, &to, &again).unwrap();
    let packed_bytes = fs::read(&packed).unwrap();
    let raw_bytes = fs::read(&raw).unwrap();
    let marker = b"RAVEL-BUNDLZ\x01";
    assert_eq!(&packed_bytes[..marker.len()], marker);
    assert_eq!(
        zstd::stream::decode_all(&packed_bytes[marker.len()..]).unwrap(),
        raw_bytes
    );
    assert_eq!(packed_bytes, fs::read(&again).unwrap());
    assert!(packed_bytes.len() < raw_bytes.len() / 10);
    assert!(source.write_compact_patch(&from, &to, &packed).is_err());
    assert_eq!(packed_bytes, fs::read(&packed).unwrap());

    let mut trailing = packed_bytes.clone();
    trailing.extend_from_slice(b"trailing");
    let mut second = packed_bytes.clone();
    second.extend_from_slice(&packed_bytes[marker.len()..]);
    let mut bad_native = raw_bytes;
    *bad_native.last_mut().unwrap() ^= 1;
    let mut bad_inner = marker.to_vec();
    bad_inner.extend_from_slice(&zstd::stream::encode_all(&bad_native[..], 3).unwrap());
    for (name, data) in [
        ("truncated", &packed_bytes[..packed_bytes.len() - 1]),
        ("trailing", &trailing),
        ("second-frame", &second),
        ("bad-inner", &bad_inner),
    ] {
        let invalid = root.join(name);
        fs::write(&invalid, data).unwrap();
        assert!(
            !cli(
                &local,
                &[
                    "patch",
                    "stage",
                    invalid.to_str().unwrap(),
                    "--expect",
                    &base.to_string()
                ]
            )
            .status
            .success(),
            "{name}"
        );
        assert!(
            target.pool().verify_blob(blob_id(&bytes)).is_err(),
            "{name}"
        );
    }

    target.stage_patch(&packed, &from, true).unwrap();
    assert!(target.pool().verify_blob(blob_id(&bytes)).is_err());
    target.stage_patch(&packed, &from, false).unwrap();
    assert_eq!(
        fs::read(local.join("replace")).unwrap(),
        b"older exact bytes"
    );
    let found = target
        .commit_staged(&"main".parse().unwrap(), who(), b"target".to_vec())
        .unwrap();
    assert_eq!(found, after);
}

#[test]
fn scoped_patch_stages_only_exact_literal_paths_on_an_independently_advanced_recipient() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let main = "main".parse().unwrap();
    let fixture = |name: &str| {
        let location = root.join(name);
        fs::create_dir_all(location.join("src/wanted")).unwrap();
        fs::create_dir_all(location.join("src/wanted-neighbor")).unwrap();
        let repo = Repository::initialize(&location).unwrap();
        let paths = [
            "src/wanted/a",
            "src/wanted/remove",
            "src/wanted-neighbor/a",
            "outside",
        ];
        for path in paths {
            fs::write(location.join(path), path.as_bytes()).unwrap();
        }
        repo.stage_files(
            paths
                .into_iter()
                .map(|value| value.parse().unwrap())
                .collect(),
        )
        .unwrap();
        let initial = repo
            .commit_staged(&main, who(), b"scoped baseline".to_vec())
            .unwrap();
        (location, repo, initial)
    };
    let (sender, source, base) = fixture("sender");
    let (target, receiver, same) = fixture("recipient");
    assert_eq!(base, same);
    fs::write(sender.join("src/wanted/a"), b"new selected bytes").unwrap();
    fs::write(sender.join("src/wanted-neighbor/a"), b"new other scope").unwrap();
    fs::write(sender.join("outside"), b"different outside change").unwrap();
    source
        .stage_removals(&main, vec!["src/wanted/remove".parse().unwrap()])
        .unwrap();
    source
        .stage_files(
            ["src/wanted/a", "src/wanted-neighbor/a", "outside"]
                .into_iter()
                .map(|value| value.parse().unwrap())
                .collect(),
        )
        .unwrap();
    let end = source
        .commit_staged(&main, who(), b"sender changes both scopes".to_vec())
        .unwrap();
    let patch = root.join("scoped.patch");
    let report = json(cli(
        &sender,
        &[
            "patch",
            "create",
            "--from",
            &base.to_string(),
            "--to",
            &end.to_string(),
            "--path",
            "src/wanted",
            "--path",
            "src/wanted/a",
            "--compact",
            "--into",
            patch.to_str().unwrap(),
        ],
    ));
    assert_eq!(report["patch"]["paths"], 2);
    assert_eq!(
        report["patch"]["payload_bytes"],
        b"new selected bytes".len()
    );
    let missing = root.join("absent.patch");
    let invalid = cli(
        &sender,
        &[
            "patch",
            "create",
            "--from",
            &base.to_string(),
            "--to",
            &end.to_string(),
            "--path",
            "src/untouched",
            "--into",
            missing.to_str().unwrap(),
        ],
    );
    assert!(!invalid.status.success() && !missing.exists());
    fs::write(
        target.join("outside"),
        b"recipient's independent outside version",
    )
    .unwrap();
    receiver
        .stage_files(vec!["outside".parse().unwrap()])
        .unwrap();
    let actual = receiver
        .commit_staged(&main, who(), b"advance recipient outside scope".to_vec())
        .unwrap();
    fs::write(target.join("outside"), b"recipient's additional dirty work").unwrap();
    fs::rename(&sender, root.join("sender-offline")).unwrap();
    assert!(
        receiver
            .stage_patch(&patch, &Revision::Commit(actual), true)
            .is_ok()
    );
    assert!(receiver.staged_entries().unwrap().is_empty());
    let result = receiver
        .stage_patch(&patch, &Revision::Commit(actual), false)
        .unwrap();
    assert_eq!(result.patch.paths, 2);
    assert_eq!(
        receiver.staged_entries().unwrap()[0].path.as_str(),
        "src/wanted/a"
    );
    assert_eq!(
        fs::read(target.join("outside")).unwrap(),
        b"recipient's additional dirty work"
    );
    let commit = receiver
        .commit_staged(&main, who(), b"apply only selected changes".to_vec())
        .unwrap();
    let output = root.join("merged");
    receiver
        .materialize(&Revision::Commit(commit), &output)
        .unwrap();
    assert_eq!(
        fs::read(output.join("src/wanted/a")).unwrap(),
        b"new selected bytes"
    );
    assert!(!output.join("src/wanted/remove").exists());
    assert_eq!(
        fs::read(output.join("src/wanted-neighbor/a")).unwrap(),
        b"src/wanted-neighbor/a"
    );
    assert_eq!(
        fs::read(output.join("outside")).unwrap(),
        b"recipient's independent outside version"
    );
}

#[test]
fn sparse_edit_slice_captures_exact_add_edit_and_opted_in_removal_without_touching_source() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let main = "main".parse().unwrap();
    let setup = |name: &str| {
        let dir = root.join(name);
        fs::create_dir(&dir).unwrap();
        let repo = Repository::initialize(&dir).unwrap();
        fs::create_dir(dir.join("focus")).unwrap();
        let baseline = ["focus/edit", "focus/remove", "elsewhere"];
        for item in baseline {
            fs::write(dir.join(item), item).unwrap();
        }
        repo.stage_files(baseline.into_iter().map(|s| s.parse().unwrap()).collect())
            .unwrap();
        let id = repo
            .commit_staged(&main, who(), b"shared base".to_vec())
            .unwrap();
        (dir, repo, id)
    };
    let (original, repo, base) = setup("original");
    let (receiver, replica, prior) = setup("receiver");
    assert_eq!(prior, base);
    let base_text = base.to_string();
    fs::write(original.join("focus/edit"), b"outside the named revision").unwrap();
    let slice = root.join("edit-slice");
    let report = json(cli(
        &original,
        &[
            "patch",
            "slice",
            "--from",
            &base_text,
            "--path",
            "focus",
            "--into",
            slice.to_str().unwrap(),
        ],
    ));
    assert_eq!(report["edit_slice"]["base"], base_text);
    let receipt_id = report["edit_slice"]["id"].as_str().unwrap();
    assert_ne!(
        fs::read(slice.join("files/focus/edit")).unwrap(),
        fs::read(original.join("focus/edit")).unwrap()
    );
    assert!(!slice.join("files/elsewhere").exists());
    assert!(!slice.join("files/.ravel").exists());
    fs::write(slice.join("files/focus/edit"), b"exact slice edit").unwrap();
    fs::write(slice.join("files/focus/add"), b"exact slice new file").unwrap();
    fs::remove_file(slice.join("files/focus/remove")).unwrap();
    let patch = root.join("capture.patch");
    let capture = |extra: &[&str]| {
        let mut args = vec![
            "patch",
            "capture-slice",
            slice.to_str().unwrap(),
            "--expect-slice",
            receipt_id,
            "--into",
            patch.to_str().unwrap(),
            "--compact",
        ];
        args.extend_from_slice(extra);
        cli(&original, &args)
    };
    let refused = capture(&[]);
    assert!(!refused.status.success() && !patch.exists());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("--include-removals"));
    fs::write(
        slice.join("files/elsewhere"),
        b"not in the authorized scope",
    )
    .unwrap();
    assert!(!capture(&["--include-removals"]).status.success() && !patch.exists());
    fs::remove_file(slice.join("files/elsewhere")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink("../elsewhere", slice.join("files/focus/not-a-file")).unwrap();
        assert!(!capture(&["--include-removals"]).status.success() && !patch.exists());
        fs::remove_file(slice.join("files/focus/not-a-file")).unwrap();
    }
    let selection = slice.join("selection.json");
    let original_selection = fs::read(&selection).unwrap();
    let mut changed_selection = original_selection.clone();
    changed_selection.push(b' ');
    fs::write(&selection, changed_selection).unwrap();
    assert!(!capture(&["--include-removals"]).status.success() && !patch.exists());
    fs::write(&selection, original_selection).unwrap();
    let exported = json(capture(&["--include-removals"]));
    assert_eq!(exported["patch"]["paths"], 3);
    assert_eq!(exported["synthetic_target"], true);
    assert_eq!(repo.read_branch(&main).unwrap(), Some(base));
    assert!(repo.staged_entries().unwrap().is_empty());
    assert!(
        repo.pool()
            .verify_blob(blob_id(b"exact slice edit"))
            .is_err()
    );
    assert_eq!(
        fs::read(original.join("focus/edit")).unwrap(),
        b"outside the named revision"
    );
    fs::rename(&original, root.join("source-offline")).unwrap();
    fs::rename(&slice, root.join("slice-offline")).unwrap();
    fs::write(receiver.join("elsewhere"), b"independent recipient work").unwrap();
    let staged = replica
        .stage_patch(&patch, &Revision::Commit(base), false)
        .unwrap();
    assert_eq!(staged.patch.paths, 3);
    assert_eq!(
        fs::read(receiver.join("elsewhere")).unwrap(),
        b"independent recipient work"
    );
    let result = replica
        .commit_staged(&main, who(), b"adopt captured edits".to_vec())
        .unwrap();
    let materialized = root.join("received");
    replica
        .materialize(&Revision::Commit(result), &materialized)
        .unwrap();
    assert_eq!(
        fs::read(materialized.join("focus/edit")).unwrap(),
        b"exact slice edit"
    );
    assert_eq!(
        fs::read(materialized.join("focus/add")).unwrap(),
        b"exact slice new file"
    );
    assert!(!materialized.join("focus/remove").exists());
    assert_eq!(
        fs::read(materialized.join("elsewhere")).unwrap(),
        b"elsewhere"
    );
}

#[test]
fn portable_edit_slice_captures_without_original_and_matches_online_patch() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let (source, repo, _) = ready(root, "source");
    let main = "main".parse().unwrap();
    let initial = [
        ("nested/a/old", "identical subtree original ordinary body"),
        ("nested/b/old", "identical subtree original ordinary body"),
        (
            "private-metadata/sibling",
            "NEVER COPY THIS INDEPENDENT FILE BODY",
        ),
    ];
    for (file, body) in initial {
        fs::create_dir_all(source.join(file).parent().unwrap()).unwrap();
        fs::write(source.join(file), body).unwrap();
    }
    repo.stage_files(
        initial
            .iter()
            .map(|(name, _)| name.parse().unwrap())
            .collect(),
    )
    .unwrap();
    let base = repo
        .commit_staged(&main, who(), b"nested selections".to_vec())
        .unwrap();
    let slice = root.join("slice");
    let receipt = json(cli(
        &source,
        &[
            "patch",
            "slice",
            "--from",
            &base.to_string(),
            "--path",
            "nested/a",
            "--path",
            "nested/b",
            "--into",
            slice.to_str().unwrap(),
            "--portable",
        ],
    ));
    let id = receipt["edit_slice"]["id"].as_str().unwrap();
    assert!(!slice.join("files/private-metadata").exists());
    let proof = slice.join("base-metadata.rvs");
    let exact_proof = fs::read(&proof).unwrap();
    for body in initial.map(|(_, body)| body) {
        assert!(
            !exact_proof
                .windows(body.len())
                .any(|window| window == body.as_bytes())
        );
    }
    assert_eq!(
        receipt["edit_slice"]["portable_metadata_bytes"],
        exact_proof.len()
    );
    fs::write(
        slice.join("files/nested/a/old"),
        b"updated on a repository-free machine",
    )
    .unwrap();
    fs::rename(
        slice.join("files/nested/b/old"),
        slice.join("files/nested/b/renamed"),
    )
    .unwrap();
    let captured = |at: &Path, out: &Path, offline: bool| {
        let mut args = vec![
            "patch",
            "capture-slice",
            slice.to_str().unwrap(),
            "--expect-slice",
            id,
            "--include-removals",
            "--compact",
            "--into",
            out.to_str().unwrap(),
        ];
        if offline {
            args.push("--offline");
        }
        cli(at, &args)
    };
    let online = root.join("online.rvp");
    let expected = json(captured(&source, &online, false));
    assert_eq!(expected["patch"]["paths"], 3);
    assert_eq!(expected["patch"]["bodies"], 1);
    drop(repo);
    fs::rename(&source, root.join("detached-original")).unwrap();
    let disconnected = root.join("disconnected");
    fs::create_dir(&disconnected).unwrap();
    let result = root.join("offline.rvp");
    assert!(!captured(&disconnected, &result, false).status.success());
    let mut tampered = exact_proof.clone();
    tampered[16] ^= 1;
    for failed in [&tampered[..], &exact_proof[..exact_proof.len() - 1]] {
        fs::write(&proof, failed).unwrap();
        assert!(!captured(&disconnected, &result, true).status.success() && !result.exists());
    }
    let mut extra = exact_proof.clone();
    extra.push(0);
    fs::write(&proof, extra).unwrap();
    assert!(!captured(&disconnected, &result, true).status.success() && !result.exists());
    fs::write(&proof, exact_proof).unwrap();
    assert_eq!(json(captured(&disconnected, &result, true)), expected);
    assert_eq!(fs::read(result).unwrap(), fs::read(online).unwrap());
    assert_eq!(fs::read_dir(disconnected).unwrap().count(), 0);
}

#[test]
fn selected_patch_admission_checks_local_aliases_and_file_directory_boundaries() {
    use ravel::format::{Commit, MetadataObject, Mode, TreeEntry};
    let family = tempfile::tempdir().unwrap();
    let root = family.path();
    let (sender, source, base) = ready(root, "sender");
    let main = "main".parse().unwrap();
    let edited = b"selected replacement";
    fs::write(sender.join("replace"), edited).unwrap();
    fs::create_dir(sender.join("new")).unwrap();
    fs::write(sender.join("new/under"), edited).unwrap();
    source
        .stage_files(
            ["replace", "new/under"]
                .iter()
                .map(|s| s.parse().unwrap())
                .collect(),
        )
        .unwrap();
    let after = source
        .commit_staged(&main, who(), b"refresh selected paths".to_vec())
        .unwrap();
    let patch = root.join("selected.rvp");
    source
        .write_compact_patch(&Revision::Commit(base), &Revision::Commit(after), &patch)
        .unwrap();
    for (case, extras, accept) in [
        ("control", vec![], true),
        ("local-alias", vec![("Replace", Mode::File)], false),
        ("directory-alias", vec![("NEW", Mode::Directory)], false),
        ("blocking-file", vec![("new", Mode::File)], false),
        (
            "off-scope-alias",
            vec![("Unrelated", Mode::File), ("unrelated", Mode::File)],
            true,
        ),
    ] {
        let (working, repo, old) = ready(root, case);
        let fid = blob_id(b"older exact bytes");
        let directory = repo
            .pool()
            .put_metadata(&MetadataObject::Tree(Vec::new()))
            .unwrap();
        let mut entries = vec![
            TreeEntry {
                name: b"remove".to_vec(),
                mode: Mode::File,
                child: blob_id(b"retain this working file"),
            },
            TreeEntry {
                name: b"replace".to_vec(),
                mode: Mode::File,
                child: fid,
            },
        ];
        entries.extend(extras.into_iter().map(|(name, mode)| TreeEntry {
            name: name.as_bytes().to_vec(),
            mode,
            child: if mode == Mode::Directory {
                directory
            } else {
                fid
            },
        }));
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        let tree = repo
            .pool()
            .put_metadata(&MetadataObject::Tree(entries))
            .unwrap();
        let tip = repo
            .pool()
            .put_metadata(&MetadataObject::Commit(Commit {
                git_witness: None,
                root: tree,
                parents: vec![old],
                author: who(),
                committer: who(),
                message: case.as_bytes().to_vec(),
            }))
            .unwrap();
        repo.compare_and_set_branch(&main, Some(old), tip).unwrap();
        assert_eq!(repo.read_branch(&main).unwrap(), Some(tip));
        let marked = cli(
            &working,
            &[
                "patch",
                "stage",
                patch.to_str().unwrap(),
                "--expect",
                &tip.to_string(),
                "--selected-only",
                "--check",
            ],
        );
        assert_eq!(marked.status.success(), accept, "{case}: {marked:?}");
        assert!(repo.staged_entries().unwrap().is_empty());
        assert!(repo.pool().verify_blob(blob_id(edited)).is_err());
        if accept {
            if case == "off-scope-alias" {
                assert!(
                    repo.stage_patch(&patch, &Revision::Commit(tip), true)
                        .is_err()
                );
            } else {
                let both = repo
                    .stage_patch(&patch, &Revision::Commit(tip), true)
                    .unwrap();
                assert_eq!(json(marked)["result"], serde_json::to_value(both).unwrap());
            }
            repo.stage_patch_selected(&patch, &Revision::Commit(tip), false)
                .unwrap();
            let committed = repo
                .commit_staged(&main, who(), b"selected applied".to_vec())
                .unwrap();
            assert_ne!(committed, tip);
        } else {
            assert!(
                repo.stage_patch_selected(&patch, &Revision::Commit(tip), false)
                    .is_err()
            );
            assert!(repo.staged_entries().unwrap().is_empty());
            assert!(repo.pool().verify_blob(blob_id(edited)).is_err());
        }
        assert_eq!(
            fs::read(working.join("replace")).unwrap(),
            b"older exact bytes"
        );
    }
}

#[test]
#[ignore = "million-path patch admission holdout"]
fn selected_patch_stages_above_the_complete_worktree_inventory_budget() {
    use ravel::format::{Commit, MetadataObject, Mode, TreeEntry};
    let start = std::time::Instant::now();
    let family = tempfile::tempdir().unwrap();
    let root = family.path();
    let (sender, source, base) = ready(root, "donor");
    let main = "main".parse().unwrap();
    fs::write(sender.join("replace"), b"independent large recipient work").unwrap();
    source
        .stage_files(vec!["replace".parse().unwrap()])
        .unwrap();
    let new = source
        .commit_staged(&main, who(), b"change one exact path".to_vec())
        .unwrap();
    let patch = root.join("tiny.rvp");
    source
        .write_compact_patch(&Revision::Commit(base), &Revision::Commit(new), &patch)
        .unwrap();

    let (working, receiver, _) = ready(root, "receiver");
    let file = |name: String, mode, child| TreeEntry {
        name: name.into_bytes(),
        mode,
        child,
    };
    let old_body = blob_id(b"older exact bytes");
    let leaf = receiver
        .pool()
        .put_metadata(&MetadataObject::Tree(
            (0..1024)
                .map(|n| file(format!("file-{n:04}"), Mode::File, old_body))
                .collect(),
        ))
        .unwrap();
    let huge = receiver
        .pool()
        .put_metadata(&MetadataObject::Tree(
            (0..1024)
                .map(|n| file(format!("group-{n:04}"), Mode::Directory, leaf))
                .collect(),
        ))
        .unwrap();
    let tree = receiver
        .pool()
        .put_metadata(&MetadataObject::Tree(vec![
            file("huge".into(), Mode::Directory, huge),
            file("replace".into(), Mode::File, old_body),
        ]))
        .unwrap();
    let tip = receiver
        .pool()
        .put_metadata(&MetadataObject::Commit(Commit {
            git_witness: None,
            root: tree,
            parents: vec![],
            author: who(),
            committer: who(),
            message: b"over one million retained worktree paths".to_vec(),
        }))
        .unwrap();
    receiver
        .compare_and_set_branch(&main, Some(base), tip)
        .unwrap();
    assert_eq!(receiver.read_branch(&main).unwrap(), Some(tip));
    let legacy_start = std::time::Instant::now();
    let legacy = receiver
        .stage_patch(&patch, &Revision::Commit(tip), true)
        .unwrap_err();
    let legacy_us = legacy_start.elapsed().as_micros();
    assert!(
        legacy.to_string().contains("too many") || legacy.to_string().contains("budget"),
        "{legacy}"
    );
    let selected_start = std::time::Instant::now();
    receiver
        .stage_patch_selected(&patch, &Revision::Commit(tip), false)
        .unwrap();
    let selected_us = selected_start.elapsed().as_micros();
    let commit = receiver
        .commit_staged(&main, who(), b"adopt selected path".to_vec())
        .unwrap();
    let selected = root.join("selected");
    receiver
        .materialize_paths(
            &Revision::Commit(commit),
            &selected,
            &["replace".parse().unwrap()],
        )
        .unwrap();
    assert_eq!(
        fs::read(selected.join("replace")).unwrap(),
        b"independent large recipient work"
    );
    assert_eq!(
        fs::read(working.join("replace")).unwrap(),
        b"older exact bytes"
    );
    let distant = root.join("distant");
    receiver
        .materialize_paths(
            &Revision::Commit(commit),
            &distant,
            &["huge/group-1023/file-1023".parse().unwrap()],
        )
        .unwrap();
    assert_eq!(
        fs::read(distant.join("huge/group-1023/file-1023")).unwrap(),
        b"older exact bytes"
    );
    source
        .stage_removals(&main, vec!["replace".parse().unwrap()])
        .unwrap();
    fs::remove_file(sender.join("replace")).unwrap();
    fs::create_dir(sender.join("replace")).unwrap();
    fs::write(sender.join("replace/child"), b"one structural child").unwrap();
    source
        .stage_files(vec!["replace/child".parse().unwrap()])
        .unwrap();
    let expanded_source = source
        .commit_staged(&main, who(), b"expand one selected path".to_vec())
        .unwrap();
    let structural = root.join("structural.rvp");
    let reverse = root.join("structural-reverse.rvp");
    let create = |before, after, file| {
        source
            .write_patch_with_options(
                &Revision::Commit(before),
                &Revision::Commit(after),
                file,
                ravel::patch::PatchWriteOptions {
                    paths: &["replace".parse().unwrap()],
                    compact: true,
                    topology: true,
                    ..Default::default()
                },
            )
            .unwrap()
    };
    create(new, expanded_source, &structural);
    create(expanded_source, new, &reverse);
    let structure = std::time::Instant::now();
    receiver
        .stage_patch_selected(&structural, &Revision::Commit(commit), false)
        .unwrap();
    let expanded = receiver
        .commit_staged(&main, who(), b"expand exact selected path".to_vec())
        .unwrap();
    receiver
        .stage_patch_selected(&reverse, &Revision::Commit(expanded), false)
        .unwrap();
    let contracted = receiver
        .commit_staged(&main, who(), b"collapse exact selected path".to_vec())
        .unwrap();
    let structural_us = structure.elapsed().as_micros();
    let expanded_out = root.join("expanded");
    receiver
        .materialize_paths(
            &Revision::Commit(expanded),
            &expanded_out,
            &["replace".parse().unwrap()],
        )
        .unwrap();
    assert_eq!(
        fs::read(expanded_out.join("replace/child")).unwrap(),
        b"one structural child"
    );
    let contracted_out = root.join("contracted");
    receiver
        .materialize_paths(
            &Revision::Commit(contracted),
            &contracted_out,
            &["replace".parse().unwrap()],
        )
        .unwrap();
    assert_eq!(
        fs::read(contracted_out.join("replace")).unwrap(),
        b"independent large recipient work"
    );
    assert_eq!(
        fs::read(working.join("replace")).unwrap(),
        b"older exact bytes"
    );
    println!(
        "{}",
        serde_json::json!({
            "other_paths": 1_048_576, "staged_paths": 1, "legacy_refusal": legacy.to_string(),
            "legacy_check_refusal_micros": legacy_us, "selected_stage_micros": selected_us,
            "fixture_work_and_checks_micros": start.elapsed().as_micros(),
            "patch_bytes": fs::metadata(patch).unwrap().len(), "exact_commit_and_distant_path": true,
        "selected_structural_expand_and_collapse_verified": true, "structural_stage_and_commit_micros": structural_us
        })
    );
}

#[test]
fn large_patch_checks_verify_every_byte_without_a_temporary_pool() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let (sender, source, base) = ready(root, "source");
    let (receiver, target, same) = ready(root, "receiver");
    assert_eq!(base, same);
    let mut data = Vec::with_capacity(8 << 20);
    for row in 0..(1u32 << 21) {
        data.extend_from_slice(&row.rotate_left(11).wrapping_mul(3676471237).to_le_bytes());
    }
    fs::write(sender.join("replace"), &data).unwrap();
    source
        .stage_files(vec!["replace".parse().unwrap()])
        .unwrap();
    let tip = source
        .commit_staged(
            &"main".parse().unwrap(),
            who(),
            b"wide standalone patch".to_vec(),
        )
        .unwrap();
    let blocked = root.join("not-a-temp-directory");
    fs::write(&blocked, b"not writable as directory").unwrap();
    for compact in [false, true] {
        let path = root.join(format!("wire-{compact}.rvp"));
        let emit = if compact {
            Repository::write_compact_patch
        } else {
            Repository::write_patch
        };
        let receipt = emit(
            &source,
            &Revision::Commit(base),
            &Revision::Commit(tip),
            &path,
        )
        .unwrap();
        let run = |pin: &str| {
            Command::new(env!("CARGO_BIN_EXE_ravel"))
                .arg("--at")
                .arg(&receiver)
                .arg("--json")
                .env("TMPDIR", &blocked)
                .env("TEMP", &blocked)
                .env("TMP", &blocked)
                .args([
                    "patch",
                    "stage",
                    path.to_str().unwrap(),
                    "--expect",
                    &base.to_string(),
                    "--expect-patch",
                    pin,
                    "--check",
                    "--selected-only",
                ])
                .output()
                .unwrap()
        };
        let exact = json(run(&receipt.id));
        assert_eq!(exact["result"]["patch"]["payload_bytes"], data.len());
        assert_eq!(exact["result"]["patch"]["id"], receipt.id);
        assert!(!run(&"0".repeat(64)).status.success());
        let mut change = fs::read(&path).unwrap();
        let offset = change.len() - 5;
        change[offset] ^= 1;
        fs::write(&path, change).unwrap();
        assert!(!run(&receipt.id).status.success());
        assert!(target.staged_entries().unwrap().is_empty());
        assert!(target.pool().verify_blob(blob_id(&data)).is_err());
    }
}

#[test]
fn native_patch_payload_admission_is_exact_for_create_check_and_stage() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let (folder, source, old) = ready(root, "budget-source");
    let (receiver, target, same) = ready(root, "budget-target");
    assert_eq!(old, same);
    let data = b"only count the verified replacement body";
    fs::write(folder.join("replace"), data).unwrap();
    source
        .stage_files(vec!["replace".parse().unwrap()])
        .unwrap();
    let end = source
        .commit_staged(&"main".parse().unwrap(), who(), b"new".to_vec())
        .unwrap();
    let old = old.to_string();
    let end = end.to_string();
    let exact = data.len().to_string();
    let low = (data.len() - 1).to_string();
    let patch = root.join("budget.rvp");
    let create = |budget: &str| {
        cli(
            &folder,
            &[
                "patch",
                "create",
                "--from",
                &old,
                "--to",
                &end,
                "--into",
                patch.to_str().unwrap(),
                "--compact",
                "--payload-byte-budget",
                budget,
            ],
        )
    };
    assert!(!create(&low).status.success() && !patch.exists());
    let report = json(create(&exact));
    assert_eq!(report["patch"]["payload_bytes"], data.len());
    let check = |budget: &str, dry: bool| {
        let mut cmd = vec![
            "patch",
            "stage",
            patch.to_str().unwrap(),
            "--expect",
            &old,
            "--payload-byte-budget",
            budget,
            "--selected-only",
        ];
        if dry {
            cmd.push("--check");
        }
        cli(&receiver, &cmd)
    };
    assert!(!check(&low, true).status.success());
    assert!(!check(&low, false).status.success());
    assert!(target.staged_entries().unwrap().is_empty());
    assert!(target.pool().verify_blob(blob_id(data)).is_err());
    assert_eq!(
        json(check(&exact, true))["result"]["patch"],
        report["patch"]
    );
    assert!(target.pool().verify_blob(blob_id(data)).is_err());
    assert_eq!(
        json(check(&exact, false))["result"]["patch"],
        report["patch"]
    );
    assert_eq!(target.staged_entries().unwrap().len(), 1);
}

#[test]
fn structural_patch_replays_both_shapes_and_refuses_an_independent_directory_change() {
    use ravel::format::{Commit, MetadataObject, Mode, TreeEntry};
    let family = tempfile::tempdir().unwrap();
    let root = family.path();
    let main = "main".parse().unwrap();
    let tree = |repo: &Repository, rows: Vec<TreeEntry>| {
        repo.pool()
            .put_metadata(&MetadataObject::Tree(rows))
            .unwrap()
    };
    let entry = |name: &str, mode, child| TreeEntry {
        name: name.as_bytes().to_vec(),
        mode,
        child,
    };
    let fixture = |name: &str, shape: &str| {
        let path = root.join(name);
        fs::create_dir(&path).unwrap();
        let repo = Repository::initialize(&path).unwrap();
        let bytes = b"stored ordinary parent";
        let file = repo
            .pool()
            .put_blob(&bytes[..], bytes.len() as u64)
            .unwrap();
        let child_bytes = b"stored child content";
        let child = repo
            .pool()
            .put_blob(&child_bytes[..], child_bytes.len() as u64)
            .unwrap();
        let old_empty = tree(&repo, vec![]);
        let leaf_tree = tree(&repo, vec![entry("file", Mode::File, child)]);
        let children = tree(&repo, vec![entry("nested", Mode::Directory, leaf_tree)]);
        let changed = tree(
            &repo,
            vec![
                entry("extra-empty-directory", Mode::Directory, old_empty),
                entry("nested", Mode::Directory, leaf_tree),
            ],
        );
        let commit = |mode, id, parents, message: &[u8]| {
            let root = tree(&repo, vec![entry("slot", mode, id)]);
            repo.pool()
                .put_metadata(&MetadataObject::Commit(Commit {
                    git_witness: None,
                    root,
                    parents,
                    author: who(),
                    committer: who(),
                    message: message.to_vec(),
                }))
                .unwrap()
        };
        let before = commit(Mode::File, file, vec![], b"file shape");
        let after = commit(Mode::Directory, children, vec![before], b"directory shape");
        let independent = commit(
            Mode::Directory,
            changed,
            vec![before],
            b"independent empty directory changed",
        );
        let pin = match shape {
            "file" => before,
            "directory" => after,
            _ => independent,
        };
        assert_eq!(
            repo.compare_and_set_branch(&main, None, pin).unwrap(),
            ravel::refs::RefUpdate::Applied
        );
        if shape == "file" {
            fs::write(path.join("slot"), bytes).unwrap();
        } else {
            fs::create_dir_all(path.join("slot/nested")).unwrap();
            fs::write(path.join("slot/nested/file"), child_bytes).unwrap();
        }
        (path, repo, before, after, independent)
    };
    let (owner, source, file, dir, _) = fixture("owner", "file");
    let (expansion, target_expand, _, _, _) = fixture("expand", "file");
    let (collapse, target_collapse, _, _, _) = fixture("collapse", "directory");
    let (conflict, target_conflict, _, _, other) = fixture("conflict", "independent");
    let expand = root.join("expand.rvp");
    let contract = root.join("collapse.rvp");
    let create = |from: ObjectId, to: ObjectId, receiver: &Path, topology: bool| {
        let f = from.to_string();
        let t = to.to_string();
        let mut flags = vec![
            "patch",
            "create",
            "--from",
            &f,
            "--to",
            &t,
            "--path",
            "slot",
            "--into",
            receiver.to_str().unwrap(),
            "--compact",
        ];
        if topology {
            flags.push("--topology");
        }
        cli(&owner, &flags)
    };
    assert!(!create(file, dir, &expand, false).status.success() && !expand.exists());
    assert_eq!(
        json(create(file, dir, &expand, true))["patch"]["topology"],
        true
    );
    assert_eq!(
        json(create(dir, file, &contract, true))["patch"]["paths"],
        2
    );
    let unrepresented = root.join("empty-shape.rvp");
    assert!(!create(other, file, &unrepresented, true).status.success() && !unrepresented.exists());
    drop(source);
    fs::rename(&owner, root.join("source-offline")).unwrap();
    let selected_only = cli(
        &expansion,
        &[
            "patch",
            "stage",
            expand.to_str().unwrap(),
            "--expect",
            &file.to_string(),
            "--selected-only",
            "--check",
        ],
    );
    assert!(selected_only.status.success(), "{selected_only:?}");
    let refused = cli(
        &conflict,
        &[
            "patch",
            "stage",
            contract.to_str().unwrap(),
            "--expect",
            &other.to_string(),
        ],
    );
    assert!(!refused.status.success(), "{refused:?}");
    assert!(String::from_utf8_lossy(&refused.stderr).contains("exact preimage"));
    assert!(
        target_conflict
            .stage_patch_selected(&contract, &Revision::Commit(other), false)
            .is_err()
    );
    assert!(target_conflict.staged_entries().unwrap().is_empty());
    assert_eq!(target_conflict.read_branch(&main).unwrap(), Some(other));
    target_expand
        .stage_patch_selected(&expand, &Revision::Commit(file), false)
        .unwrap();
    target_collapse
        .stage_patch_selected(&contract, &Revision::Commit(dir), false)
        .unwrap();
    let first = target_expand
        .commit_staged(&main, who(), b"adopt expanded structure".to_vec())
        .unwrap();
    let second = target_collapse
        .commit_staged(&main, who(), b"adopt collapsed structure".to_vec())
        .unwrap();
    assert_eq!(
        fs::read(expansion.join("slot")).unwrap(),
        b"stored ordinary parent"
    );
    assert_eq!(
        fs::read(collapse.join("slot/nested/file")).unwrap(),
        b"stored child content"
    );
    target_expand
        .materialize(&Revision::Commit(first), &root.join("expanded"))
        .unwrap();
    target_collapse
        .materialize(&Revision::Commit(second), &root.join("collapsed"))
        .unwrap();
    assert_eq!(
        fs::read(root.join("expanded/slot/nested/file")).unwrap(),
        b"stored child content"
    );
    assert_eq!(
        fs::read(root.join("collapsed/slot")).unwrap(),
        b"stored ordinary parent"
    );
}

#[test]
fn detached_slice_captures_a_verified_structural_expansion_without_a_repository() {
    let family = tempfile::tempdir().unwrap();
    let root = family.path();
    let (source_dir, source, base) = ready(root, "source");
    let (target_dir, target, same) = ready(root, "target");
    assert_eq!(base, same);
    let slice = root.join("portable-topology");
    let data = json(cli(
        &source_dir,
        &[
            "patch",
            "slice",
            "--from",
            &base.to_string(),
            "--path",
            "replace",
            "--portable",
            "--into",
            slice.to_str().unwrap(),
        ],
    ));
    let id = data["edit_slice"]["id"].as_str().unwrap();
    let expanded = slice.join("files/replace");
    fs::remove_file(&expanded).unwrap();
    fs::create_dir_all(expanded.join("nested/empty")).unwrap();
    fs::write(expanded.join("nested/asset"), b"exact new body").unwrap();
    drop(source);
    fs::rename(&source_dir, root.join("not-present")).unwrap();
    let isolated = root.join("no-repository");
    fs::create_dir(&isolated).unwrap();
    let output = root.join("structural.rvp");
    let capture = |extra: &[&str]| {
        let mut args = vec![
            "patch",
            "capture-slice",
            slice.to_str().unwrap(),
            "--expect-slice",
            id,
            "--into",
            output.to_str().unwrap(),
            "--offline",
            "--compact",
        ];
        args.extend_from_slice(extra);
        cli(&isolated, &args)
    };
    assert!(
        !capture(&["--include-removals", "--topology"])
            .status
            .success()
            && !output.exists()
    );
    fs::remove_dir(expanded.join("nested/empty")).unwrap();
    assert!(!capture(&["--topology"]).status.success() && !output.exists());
    assert!(!capture(&["--include-removals"]).status.success() && !output.exists());
    let patched = json(capture(&["--include-removals", "--topology"]));
    assert_eq!(patched["patch"]["topology"], true);
    assert_eq!(patched["patch"]["paths"], 2);
    let pinned = patched["patch"]["id"]
        .as_str()
        .unwrap()
        .parse::<ObjectId>()
        .unwrap();
    target
        .stage_pinned_patch(&output, &Revision::Commit(base), false, true, pinned)
        .unwrap();
    let after = target
        .commit_staged(
            &"main".parse().unwrap(),
            who(),
            b"adopt checked topology".to_vec(),
        )
        .unwrap();
    let extracted = root.join("received");
    target
        .materialize_paths(
            &Revision::Commit(after),
            &extracted,
            &["replace".parse().unwrap()],
        )
        .unwrap();
    assert_eq!(
        fs::read(extracted.join("replace/nested/asset")).unwrap(),
        b"exact new body"
    );
    assert_eq!(
        fs::read(target_dir.join("replace")).unwrap(),
        b"older exact bytes"
    );
}
