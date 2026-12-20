#![cfg(any(target_os = "linux", target_os = "macos", windows))]

use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn git(at: &Path, args: &[&str]) -> Vec<u8> {
    let out = Command::new("git")
        .current_dir(at)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", at.join("absent-config"))
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
        ])
        .args(args)
        .output()
        .unwrap();
    ok(out)
}

fn ravel(at: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ravel"))
        .current_dir(at)
        .args(args)
        .output()
        .unwrap()
}

fn ok(out: Output) -> Vec<u8> {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

#[test]
#[ignore = "requires local Git with reftable support"]
fn exact_reftable_manifest_captures_pins_not_prefixes_and_restores_offline() {
    for algorithm in ["sha1", "sha256"] {
        roundtrip(algorithm);
    }
}

fn roundtrip(algorithm: &str) {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let source = home.join("source.git");
    fs::create_dir(&source).unwrap();
    git(
        &source,
        &[
            "init",
            "--bare",
            "--ref-format=reftable",
            &format!("--object-format={algorithm}"),
            "-b",
            "trunk",
        ],
    );
    let work = home.join("work");
    fs::create_dir(&work).unwrap();
    git(
        &work,
        &[
            "init",
            &format!("--object-format={algorithm}"),
            "-b",
            "trunk",
        ],
    );
    git(&work, &["commit", "--allow-empty", "-m", "first"]);
    git(&work, &["tag", "-a", "keep", "-m", "exact tag"]);
    git(&work, &["commit", "--allow-empty", "-m", "second"]);
    git(&work, &["branch", "exact-"]);
    git(&work, &["branch", "prefix/descendant"]);
    git(
        &work,
        &[
            "push",
            "../source.git",
            "trunk",
            "exact-",
            "prefix/descendant",
            "refs/tags/keep",
        ],
    );
    git(
        &source,
        &["symbolic-ref", "refs/heads/alias", "refs/heads/trunk"],
    );

    let inventory = || {
        fs::read_dir(source.join("reftable"))
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                (entry.file_name(), fs::read(entry.path()).unwrap())
            })
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let before = inventory();
    let mut select = vec!["git", "capture-ref-set", "source.git", "--head", "trunk"];
    assert!(!ravel(home, &select).status.success());
    select.extend(["--reftable", "--branch", "exact-", "--tag", "keep"]);
    let receipt = ok(ravel(home, &select));
    let selected: Value = serde_json::from_slice(&receipt).unwrap();
    assert_eq!(selected["algorithm"], algorithm);
    assert_eq!(selected["branches"].as_array().unwrap().len(), 2);
    assert_eq!(selected["tags"].as_array().unwrap().len(), 1);
    let keep = git(&source, &["rev-parse", "refs/tags/keep"]);
    assert_eq!(
        selected["tags"][0]["oid"],
        String::from_utf8_lossy(&keep).trim()
    );
    for name in ["prefix", "alias"] {
        let rejected = ravel(
            home,
            &[
                "git",
                "capture-ref-set",
                "source.git",
                "--reftable",
                "--head",
                "trunk",
                "--branch",
                name,
            ],
        );
        assert!(!rejected.status.success());
        assert!(rejected.stdout.is_empty());
    }
    assert_eq!(before, inventory());

    fs::write(home.join("pins.json"), receipt).unwrap();
    let current = git(&source, &["rev-parse", "trunk"]);
    let old = git(&source, &["rev-parse", "trunk^"]);
    git(
        &source,
        &[
            "update-ref",
            "refs/heads/trunk",
            String::from_utf8_lossy(&old).trim(),
        ],
    );
    ok(ravel(
        home,
        &[
            "git",
            "import",
            "source.git",
            "--ref-set",
            "pins.json",
            "--into",
            "native",
        ],
    ));
    fs::rename(&source, home.join("offline.git")).unwrap();
    ok(ravel(
        home,
        &[
            "--at",
            "native",
            "git",
            "export",
            "--algorithm",
            algorithm,
            "--into",
            "result.git",
            "--reftable",
        ],
    ));
    let result = home.join("result.git");
    assert_eq!(git(&result, &["rev-parse", "HEAD"]), current);
    assert_eq!(git(&result, &["rev-parse", "refs/tags/keep"]), keep);
    git(&result, &["fsck", "--strict"]);
    git(&result, &["refs", "verify", "--strict"]);
}
