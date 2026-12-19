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
