#![cfg(any(target_os = "linux", target_os = "macos", windows))]

use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn git(at: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(at)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", at.join("absent-global-config"))
        .env("GIT_AUTHOR_NAME", "Fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.test")
        .env("GIT_COMMITTER_NAME", "Fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.test")
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim().into()
}

fn ravel(at: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ravel"))
        .args(["--json", "--at", at.to_str().unwrap()])
        .args(args)
        .output()
        .unwrap()
}

fn success(at: &Path, args: &[&str]) -> serde_json::Value {
    let out = ravel(at, args);
    assert!(out.status.success(), "{args:?}: {out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn adopts_complete_git_bundles_by_exact_sha1_and_sha256_branch() {
    if Command::new("git").arg("--version").output().is_err() {
        return;
    }
    for algorithm in ["sha1", "sha256"] {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        let source = root.join("source");
        fs::create_dir(&source).unwrap();
        git(
            &source,
            &[
                "init",
                "-q",
                "--initial-branch=main",
                &format!("--object-format={algorithm}"),
            ],
        );
        fs::write(source.join("readme"), b"base\n").unwrap();
        git(&source, &["add", "readme"]);
        git(
            &source,
            &["-c", "commit.gpgSign=false", "commit", "-qm", "base"],
        );
        let base = git(&source, &["rev-parse", "HEAD"]);
        fs::write(source.join("readme"), b"exact historical bytes\n").unwrap();
        git(&source, &["add", "readme"]);
        git(
            &source,
            &["-c", "commit.gpgSign=false", "commit", "-qm", "preferred"],
        );
        let tip = git(&source, &["rev-parse", "HEAD"]);
        let bundle = root.join("complete.bundle");
        let thin = root.join("thin.bundle");
        git(
            &source,
            &["bundle", "create", bundle.to_str().unwrap(), "main"],
        );
        git(
            &source,
            &[
                "bundle",
                "create",
                thin.to_str().unwrap(),
                "main",
                &format!("^{base}"),
            ],
        );
        fs::rename(&source, root.join("offline")).unwrap();

        let into = root.join("native");
        let ordinary = [
            "git",
            "import-bundle",
            bundle.to_str().unwrap(),
            "--branch",
            "main",
            "--into",
            into.to_str().unwrap(),
        ];
        let verified = [ordinary.as_slice(), &["--expect-git", &tip]].concat();
        let wrong = [ordinary.as_slice(), &["--expect-git", &base]].concat();
        assert!(!ravel(root, &wrong).status.success());
        assert!(!into.exists());
        let unsupported = [
            "git",
            "import-bundle",
            thin.to_str().unwrap(),
            "--branch",
            "main",
            "--expect-git",
            &tip,
            "--into",
            into.to_str().unwrap(),
        ];
        let refusal = ravel(root, &unsupported);
        assert!(!refusal.status.success());
        assert!(String::from_utf8_lossy(&refusal.stderr).contains("prerequisite history"));
        assert!(!into.exists());

        let length = fs::metadata(&bundle).unwrap().len().to_string();
        let short = (fs::metadata(&bundle).unwrap().len() - 1).to_string();
        let too_small = [verified.as_slice(), &["--bundle-byte-budget", &short]].concat();
        assert!(!ravel(root, &too_small).status.success());
        assert!(!into.exists());
        let extra = [
            verified.as_slice(),
            &["--bundle-byte-budget", &length, "--checkout"],
        ]
        .concat();
        let receipt = success(root, &extra);
        assert_eq!(receipt["git_bundle_import"]["exact_git_commit"], tip);
        assert_eq!(
            fs::read(into.join("readme")).unwrap(),
            b"exact historical bytes\n"
        );
        success(&into, &["verify", "--deep"]);
        let again = root.join("reverse");
        success(
            &into,
            &[
                "git",
                "export",
                "--algorithm",
                algorithm,
                "--packed",
                "--into",
                again.to_str().unwrap(),
            ],
        );
        git(&again, &["fsck", "--full", "--strict"]);
        assert_eq!(git(&again, &["rev-parse", "HEAD"]), tip);
    }
}

#[test]
fn adopts_incremental_bundle_chains_without_the_sender_or_its_refs() {
    if Command::new("git").arg("--version").output().is_err() {
        return;
    }
    for algorithm in ["sha1", "sha256"] {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        let sender = root.join("sender");
        fs::create_dir(&sender).unwrap();
        git(
            &sender,
            &[
                "init",
                "-q",
                "--initial-branch=main",
                &format!("--object-format={algorithm}"),
            ],
        );
        let seed = root.join("seed.bundle");
        let middle = root.join("middle.bundle");
        let last = root.join("last.bundle");
        let pin = |message| {
            git(&sender, &["add", "payload.bin"]);
            git(
                &sender,
                &["-c", "commit.gpgSign=false", "commit", "-qm", message],
            );
            git(&sender, &["rev-parse", "HEAD"])
        };
        let mut state = 17_u32;
        let mut body: Vec<u8> = (0..1 << 18)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state as u8
            })
            .collect();
        fs::write(sender.join("payload.bin"), &body).unwrap();
        let old = pin("complete base with an incompressible Blob");
        git(&sender, &["branch", "donor-only"]);
        git(
            &sender,
            &["bundle", "create", seed.to_str().unwrap(), "donor-only"],
        );

        body[10] ^= 1;
        fs::write(sender.join("payload.bin"), &body).unwrap();
        let mid = pin("first incremental Blob delta");
        git(
            &sender,
            &[
                "bundle",
                "create",
                middle.to_str().unwrap(),
                "main",
                &format!("^{old}"),
            ],
        );
        body[32_004] ^= 1;
        fs::write(sender.join("payload.bin"), &body).unwrap();
        let tip = pin("second incremental Blob delta");
        git(
            &sender,
            &[
                "bundle",
                "create",
                last.to_str().unwrap(),
                "main",
                &format!("^{mid}"),
            ],
        );
        let lengths = [&seed, &middle, &last].map(|p| fs::metadata(p).unwrap().len());
        for len in lengths[1..].iter() {
            assert!(*len < lengths[0] / 16, "{lengths:?}");
        }
        fs::remove_dir_all(sender).unwrap();

        let dest = root.join("native");
        let common = [
            "git",
            "import-bundle",
            last.to_str().unwrap(),
            "--branch",
            "main",
            "--expect-git",
            &tip,
            "--into",
            dest.to_str().unwrap(),
        ];
        let seed_base = ["--base-bundle", seed.to_str().unwrap()];
        let middle_base = ["--base-bundle", middle.to_str().unwrap()];
        for bases in [
            Vec::new(),
            seed_base.to_vec(),
            middle_base.to_vec(),
            [middle_base.as_slice(), seed_base.as_slice()].concat(),
        ] {
            let result = ravel(root, &[common.as_slice(), &bases].concat());
            assert!(!result.status.success(), "{result:?}");
            assert!(String::from_utf8_lossy(&result.stderr).contains("prerequisite history"));
            assert!(!dest.exists());
        }
        let valid = [
            common.as_slice(),
            seed_base.as_slice(),
            middle_base.as_slice(),
        ]
        .concat();
        let total = lengths.into_iter().sum::<u64>();
        for budget in [
            ["--bundle-byte-budget", &(total - 1).to_string()],
            ["--object-budget", "8"],
        ] {
            let out = ravel(root, &[valid.as_slice(), budget.as_slice()].concat());
            assert!(!out.status.success(), "{out:?}");
            assert!(!dest.exists());
        }
        let receipt = success(
            root,
            &[
                valid.as_slice(),
                &[
                    "--checkout",
                    "--bundle-byte-budget",
                    &total.to_string(),
                    "--object-budget",
                    "9",
                ],
            ]
            .concat(),
        );
        let checked = &receipt["git_bundle_import"];
        assert_eq!(checked["exact_git_commit"], tip);
        assert_eq!(checked["prerequisites"], serde_json::json!([mid]));
        assert_eq!(checked["base_bundles"][0]["stored_bytes"], lengths[0]);
        assert_eq!(
            checked["base_bundles"][0]["prerequisites"],
            serde_json::json!([])
        );
        assert_eq!(
            checked["base_bundles"][1]["prerequisites"],
            serde_json::json!([old])
        );
        assert_eq!(fs::read(dest.join("payload.bin")).unwrap(), body);
        success(&dest, &["verify", "--deep"]);
        let returned = root.join("returned.git");
        success(
            &dest,
            &[
                "git",
                "export",
                "--packed",
                "--algorithm",
                algorithm,
                "--into",
                returned.to_str().unwrap(),
            ],
        );
        git(&returned, &["fsck", "--full", "--strict"]);
        assert_eq!(git(&returned, &["rev-parse", "HEAD"]), tip);
        assert_eq!(
            git(&returned, &["for-each-ref", "--format=%(refname)"]),
            "refs/heads/main"
        );
    }
}
