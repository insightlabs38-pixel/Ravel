use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn invoke(at: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ravel"))
        .current_dir(at)
        .arg("--json")
        .args(args)
        .output()
        .unwrap()
}

fn called(at: &Path, args: &[&str]) -> Value {
    let out = invoke(at, args);
    assert!(out.status.success(), "{out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

fn prefix(raw: &Path, magic: &[u8], following_count: bool) -> Vec<u8> {
    let bytes = fs::read(raw).unwrap();
    assert!(bytes.starts_with(magic));
    let length =
        u32::from_le_bytes(bytes[magic.len()..magic.len() + 4].try_into().unwrap()) as usize;
    let boundary = magic.len() + 4 + length + usize::from(following_count) * 4;
    assert!(boundary < bytes.len());
    bytes[..boundary].to_vec()
}

#[test]
fn native_archive_probes_observe_headers_without_claiming_or_restoring_objects() {
    let temp = tempfile::tempdir().unwrap();
    let at = temp.path();
    let left = at.join("left");
    let right = at.join("right");
    let project = at.join("project");
    for (repo, content) in [(&left, b"left".as_slice()), (&right, b"right".as_slice())] {
        fs::create_dir(repo).unwrap();
        called(repo, &["init"]);
        fs::write(repo.join("asset"), content).unwrap();
        called(repo, &["add", "asset"]);
        called(
            repo,
            &[
                "commit",
                "-m",
                "Retain native history",
                "--author-name",
                "Fixture",
                "--author-email",
                "fixture@example.test",
            ],
        );
    }
    called(&left, &["branch", "review"]);
    called(
        &left,
        &[
            "tag",
            "frozen",
            "-m",
            "An exact named annotation",
            "--author-name",
            "Fixture",
            "--author-email",
            "fixture@example.test",
        ],
    );
    fs::create_dir(&project).unwrap();
    called(&project, &["project", "init", "archive-inspection"]);
    for (name, path) in [("left", &left), ("right", &right)] {
        called(
            &project,
            &[
                "project",
                "component",
                "add",
                name,
                "--repo",
                path.to_str().unwrap(),
                "--mount",
                name,
            ],
        );
    }
    let snap = called(&project, &["project", "snapshot", "create"])["snapshot"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let inspect_repo = |at: &Path, file: &Path| {
        called(at, &["bundle", "inspect-refs", file.to_str().unwrap()])["repository_archive_inspection"].clone()
    };
    let inspect_project = |at: &Path, file: &Path| {
        called(at, &["project", "inspect-bundle", file.to_str().unwrap()])["project_archive_inspection"].clone()
    };
    let empty = at.join("observer");
    fs::create_dir(&empty).unwrap();

    for compact in [false, true] {
        let repo_file = at.join(format!("repository-{compact}.rva"));
        let mut args = vec![
            "bundle",
            "write-refs",
            "--into",
            repo_file.to_str().unwrap(),
        ];
        if compact {
            args.push("--compact");
        }
        called(&left, &args);
        let repo = inspect_repo(&empty, &repo_file);
        assert_eq!(repo["refs"].as_array().unwrap().len(), 3);
        assert_eq!(repo["default_branch"], "main");
        assert_eq!(repo["active_branch"], "main");
        assert_eq!(repo["declared_objects"], 4);
        assert_eq!(repo["compact"], compact);
        assert_eq!(repo["payload_verified"], false);
        assert_eq!(
            repo["encoded_archive_bytes"],
            fs::metadata(&repo_file).unwrap().len()
        );
        let checked = called(
            &empty,
            &["bundle", "check-refs", repo_file.to_str().unwrap()],
        );
        let checked = &checked["repository_archive_stream_check"];
        assert_eq!(checked["archive"]["refs"], repo["refs"]);
        assert_eq!(checked["archive"]["objects"], repo["declared_objects"]);
        assert_eq!(checked["restore_rehearsed"], false);
        assert!(checked["retained_metadata_bytes"].as_u64().unwrap() > 0);
        for budget in ["--byte-budget", "--object-budget", "--metadata-budget"] {
            assert!(
                !invoke(
                    &empty,
                    &[
                        "bundle",
                        "check-refs",
                        repo_file.to_str().unwrap(),
                        budget,
                        "1"
                    ]
                )
                .status
                .success()
            );
        }
        if !compact {
            let cutoff = at.join("repository-header-only");
            fs::write(
                &cutoff,
                prefix(&repo_file, b"RAVEL-REPOSITORY-REFS\x01", true),
            )
            .unwrap();
            assert_eq!(inspect_repo(&empty, &cutoff)["payload_verified"], false);
            assert!(
                !invoke(&empty, &["bundle", "check-refs", cutoff.to_str().unwrap()])
                    .status
                    .success()
            );
            assert!(
                !invoke(&empty, &["bundle", "verify-refs", cutoff.to_str().unwrap()])
                    .status
                    .success()
            );
        }

        let bundle = at.join(format!("project-{compact}.rvp"));
        let mut args = vec![
            "project",
            "bundle-refs",
            "--primary",
            "main",
            "--into",
            bundle.to_str().unwrap(),
        ];
        if compact {
            args.push("--compact");
        }
        called(&project, &args);
        let proof = inspect_project(&empty, &bundle);
        assert_eq!(proof["named_ref_archive"], true);
        assert_eq!(proof["compact"], compact);
        assert_eq!(proof["repositories"], 2);
        assert_eq!(proof["snapshots"], 1);
        assert_eq!(proof["snapshot"], snap);
        assert_eq!(proof["refs"]["main"], snap);
        assert_eq!(proof["primary_ref"], "main");
        assert_eq!(proof["payload_verified"], false);
        let checked = called(
            &empty,
            &["project", "check-bundle", bundle.to_str().unwrap()],
        );
        let checked = &checked["project_archive_stream_check"];
        assert_eq!(checked["archive"]["snapshot"], snap);
        assert_eq!(checked["archive"]["repositories"], 2);
        assert_eq!(checked["archive"]["objects"], 6);
        assert_eq!(checked["restore_rehearsed"], false);
        assert!(
            checked["peak_retained_record_metadata_bytes"]
                .as_u64()
                .unwrap()
                > 0
        );
        for budget in ["--byte-budget", "--object-budget", "--metadata-budget"] {
            assert!(
                !invoke(
                    &empty,
                    &[
                        "project",
                        "check-bundle",
                        bundle.to_str().unwrap(),
                        budget,
                        "1"
                    ]
                )
                .status
                .success()
            );
        }
        if !compact {
            let cutoff = at.join("project-header-only");
            fs::write(&cutoff, prefix(&bundle, b"RAVEL-PROJECT-BUNDLE\x02", false)).unwrap();
            assert_eq!(inspect_project(&empty, &cutoff)["payload_verified"], false);
            assert!(
                !invoke(
                    &empty,
                    &["project", "check-bundle", cutoff.to_str().unwrap()]
                )
                .status
                .success()
            );
            assert!(
                !invoke(
                    &empty,
                    &["project", "verify-bundle-refs", cutoff.to_str().unwrap()]
                )
                .status
                .success()
            );
        }
    }
    let legacy = at.join("project-snapshot.rvp");
    called(
        &project,
        &[
            "project",
            "bundle",
            &snap,
            "--into",
            legacy.to_str().unwrap(),
        ],
    );
    let proof = inspect_project(&empty, &legacy);
    assert_eq!(proof["named_ref_archive"], false);
    assert_eq!(proof["snapshot"], snap);
    assert_eq!(proof["payload_verified"], false);
    let checked = called(
        &empty,
        &["project", "check-bundle", legacy.to_str().unwrap()],
    );
    assert_eq!(
        checked["project_archive_stream_check"]["archive"]["snapshot"],
        snap
    );
    assert_eq!(fs::read_dir(&empty).unwrap().count(), 0);
}
