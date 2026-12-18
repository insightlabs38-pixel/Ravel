use ravel::{context::Roots, selector::ObjectPrefix};
use std::{fs, process::Command};

#[test]
fn separates_repository_and_project_discovery() {
    let home = tempfile::tempdir().unwrap();
    let project = home.path().join("project");
    let repository = project.join("repo");
    let nested = repository.join("app/ui");
    fs::create_dir_all(&nested).unwrap();
    fs::create_dir(project.join(".ravel-project")).unwrap();
    fs::create_dir(repository.join(".ravel")).unwrap();
    let roots = Roots::discover(&nested).unwrap();
    assert_eq!(roots.repository, Some(repository.canonicalize().unwrap()));
    assert_eq!(roots.project, Some(project.canonicalize().unwrap()));
    let output = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .args(["--json", "--at"])
        .arg(&nested)
        .arg("root")
        .output()
        .unwrap();
    assert!(output.status.success());
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["schema"], 1);
    assert!(
        json["roots"]["repository"]
            .as_str()
            .unwrap()
            .ends_with("repo")
    );
}

#[test]
fn rejects_broken_markers_instead_of_silently_using_a_parent() {
    let home = tempfile::tempdir().unwrap();
    fs::create_dir(home.path().join(".ravel")).unwrap();
    let child = home.path().join("child");
    fs::create_dir(&child).unwrap();
    fs::write(child.join(".ravel"), b"not a directory").unwrap();
    assert_eq!(
        Roots::discover(&child).unwrap_err().kind(),
        std::io::ErrorKind::InvalidData
    );
}

#[test]
fn object_prefix_does_not_reinterpret_other_selector_types() {
    assert_eq!("012a".parse::<ObjectPrefix>().unwrap().as_str(), "012a");
    assert!("f".repeat(64).parse::<ObjectPrefix>().unwrap().is_full());
    for invalid in ["main", "AB12", "123", "refs/heads/main", &"f".repeat(65)] {
        assert!(invalid.parse::<ObjectPrefix>().is_err(), "{invalid}");
    }
}

#[test]
fn portable_paths_preserve_components_and_reject_aliases() {
    use ravel::path::RepoPath;
    let path = "données/hello.txt".parse::<RepoPath>().unwrap();
    assert_eq!(path.as_str(), "données/hello.txt");
    assert_eq!(
        path.to_native(),
        std::path::Path::new("données").join("hello.txt")
    );
    for bad in [
        "",
        ".",
        "a/../b",
        "/absolute",
        "a//b",
        "a/",
        "C:/temp",
        "a\\b",
        ".RAVEL/config",
        "src/.git/index",
        "COM3.txt",
        "a./b",
        "one/two ",
        "line\nfeed",
    ] {
        assert!(bad.parse::<RepoPath>().is_err(), "{bad:?}");
    }
}

#[test]
fn bounded_reads_and_exclusive_publication_fail_without_partial_success() {
    use ravel::io::{publish_new, read_bounded};
    use std::io::ErrorKind;
    assert_eq!(read_bounded(&b"abc"[..], 3).unwrap(), b"abc");
    assert_eq!(
        read_bounded(&b"abcd"[..], 3).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("object");
    publish_new(&path, b"first").unwrap();
    assert_eq!(
        publish_new(&path, b"different").unwrap_err().kind(),
        ErrorKind::AlreadyExists
    );
    assert_eq!(fs::read(&path).unwrap(), b"first");
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
}
