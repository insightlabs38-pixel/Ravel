#![cfg(windows)]

use cap_std::{ambient_authority, fs::Dir};
use ravel_windows_anchored_move::MoveSource;
use std::{fs, io, path::Path};

fn directory(path: &Path) -> fs::File {
    Dir::open_ambient_dir(path, ambient_authority())
        .unwrap()
        .into_std_file()
}

#[test]
fn both_move_endpoints_remain_anchored_and_do_not_replace_entries() {
    let temp = tempfile::tempdir().unwrap();
    let from = temp.path().join("from");
    let to = temp.path().join("to");
    fs::create_dir_all(from.join("entry")).unwrap();
    fs::write(from.join("entry/payload"), b"preserve this subtree").unwrap();
    fs::create_dir(&to).unwrap();
    fs::write(to.join("Occupied"), b"do not replace").unwrap();

    let source_parent = directory(&from);
    let target_parent = directory(&to);
    let err = MoveSource::open(&source_parent, "entry")
        .unwrap()
        .move_no_replace(&target_parent, "Occupied")
        .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::AlreadyExists, "{err}");
    assert_eq!(fs::read(to.join("Occupied")).unwrap(), b"do not replace");
    assert!(from.join("entry/payload").is_file());

    if !temp.path().join("TO").exists() {
        eprintln!("Case-sensitive volume; only the literal collision is applicable.");
    } else {
        let err = MoveSource::open(&source_parent, "entry")
            .unwrap()
            .move_no_replace(&target_parent, "occupied")
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists, "{err}");
    }

    let child = fs::File::open(from.join("entry/payload")).unwrap();
    assert!(
        MoveSource::open(&source_parent, "entry")
            .unwrap()
            .move_no_replace(&target_parent, "unavailable")
            .is_err()
    );
    assert!(!to.join("unavailable").exists());
    drop(child);

    MoveSource::open(&source_parent, "entry")
        .unwrap()
        .move_no_replace(&target_parent, "μ")
        .unwrap();
    assert!(!from.join("entry").exists());
    assert_eq!(
        fs::read(to.join("μ/payload")).unwrap(),
        b"preserve this subtree"
    );
    assert_eq!(fs::read(to.join("Occupied")).unwrap(), b"do not replace");
    fs::write(from.join("old"), b"ordinary file").unwrap();
    MoveSource::open(&source_parent, "old")
        .unwrap()
        .move_no_replace(&target_parent, "file")
        .unwrap();
    assert!(!from.join("old").exists());
    assert_eq!(fs::read(to.join("file")).unwrap(), b"ordinary file");
}

#[test]
fn no_follow_move_rejects_junctions_and_nonleaf_targets() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let outside = root.join("outside");
    let link = root.join("junction");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("sentinel"), b"outside").unwrap();
    let result = std::process::Command::new("cmd.exe")
        .args(["/d", "/c", "mklink", "/J"])
        .arg(&link)
        .arg(&outside)
        .output()
        .unwrap();
    assert!(result.status.success(), "{:?}", result);
    let parent = directory(root);
    assert!(MoveSource::open(&parent, "junction").is_err());
    for invalid in ["", ".", "..", "outside/sentinel", "ordinary:stream", "x."] {
        assert!(MoveSource::open(&parent, invalid).is_err(), "{invalid}");
    }
    fs::create_dir(root.join("ordinary")).unwrap();
    assert_eq!(
        MoveSource::open(&parent, "ordinary")
            .unwrap()
            .move_no_replace(&parent, "outside/sentinel")
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );
    assert!(root.join("ordinary").is_dir());
    assert_eq!(fs::read(outside.join("sentinel")).unwrap(), b"outside");
}
