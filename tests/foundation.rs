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
