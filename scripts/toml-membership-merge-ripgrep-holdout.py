#!/usr/bin/env python3
"""Resolve a textual Cargo.toml conflict without losing its new key or comment."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import tarfile
import tempfile
import tomllib

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("ravel", type=Path)
p.add_argument("ripgrep_git", type=Path)
p.add_argument("git_pin")
a = p.parse_args()
binary, donor = (x.resolve(strict=True) for x in (a.ravel, a.ripgrep_git))
base = subprocess.check_output(
    ["git", "-C", donor, "show", f"{a.git_pin}:Cargo.toml"], timeout=40
)
anchor = b"[profile.release]\ndebug = 1\n"
assert base.count(anchor) == 1
left_profile = b"[profile.release]\ndebug = 1 # retain the exact qualification note\ncodegen-units = 12\n"
right_profile = b"[profile.release]\ndebug = 2\n"
expected_profile = left_profile.replace(b"debug = 1", b"debug = 2", 1)
left = base.replace(anchor, left_profile, 1)
right = base.replace(anchor, right_profile, 1)
expected = base.replace(anchor, expected_profile, 1)

with tempfile.TemporaryDirectory(prefix="ravel-toml-membership-") as tmp:
    root = Path(tmp)
    paths = []
    for name, value in (("left", left), ("base", base), ("right", right)):
        path = root / name
        path.write_bytes(value)
        paths.append(path)
    text = subprocess.run(["git", "merge-file", "-p", *paths], capture_output=True, timeout=30)
    assert 0 < text.returncode < 128 and b"<<<<<<<" in text.stdout

    repo = root / "native"
    repo.mkdir()
    manifest = repo / "Cargo.toml"

    def call(*cmd, denied=False):
        result = subprocess.run([binary, "--at", repo, "--json", *cmd], capture_output=True, timeout=60)
        if denied:
            assert result.returncode
            return json.loads(result.stdout or result.stderr)
        if result.returncode:
            raise RuntimeError(f"{list(map(str, cmd))}: {result.stderr.decode(errors='replace')}")
        return json.loads(result.stdout)

    def commit(data, message):
        manifest.write_bytes(data)
        call("add", "Cargo.toml")
        return call("commit", "-m", message, "--author-name", "Fixture",
                    "--author-email", "fixture@example.test")["commit"]

    call("init")
    original = commit(base, "Pinned ripgrep manifest")
    call("branch", "peer")
    ours = commit(left, "Retain a new build setting and comment")
    call("switch", "peer")
    theirs = commit(right, "Independently adjust debug information")
    call("switch", "main")
    for first, second in ((ours, theirs), (theirs, ours)):
        plan = call("merge-toml-plan", "Cargo.toml", "--base", original,
                    "--ours", first, "--theirs", second)["plan"]
        assert not plan["conflicts"] and plan["merged"].encode() == expected
    refused = call("merge", "peer", denied=True)
    assert "conflict" in json.dumps(refused).lower()
    call("merge", "--resolve-toml", "Cargo.toml")
    call("merge", "--continue", "-m", "Merge the exact release profile",
         "--author-name", "Fixture", "--author-email", "fixture@example.test")
    assert manifest.read_bytes() == expected
    assert call("show", "@")["parents"] == [ours, theirs]
    call("verify", "--deep")

    # Ask Cargo to read the resulting manifest as part of the actual
    # historical workspace, not as a toy configuration in isolation.
    cargo_root = root / "ripgrep"
    cargo_root.mkdir()
    history = root / "ripgrep.tar"
    with history.open("wb") as archive:
        subprocess.run(["git", "-C", donor, "archive", a.git_pin], stdout=archive, check=True, timeout=60)
    with tarfile.open(history) as archive:
        archive.extractall(cargo_root, filter="data")
    (cargo_root / "Cargo.toml").write_bytes(expected)
    meta = subprocess.run(
        ["cargo", "metadata", "--offline", "--locked", "--format-version", "1", "--no-deps",
         "--manifest-path", cargo_root / "Cargo.toml"], capture_output=True, timeout=60
    )
    if meta.returncode:
        raise RuntimeError(meta.stderr.decode(errors="replace"))
    rust = json.loads(meta.stdout)
    assert any(row["name"] == "ripgrep" for row in rust["packages"])
    profile = tomllib.loads(expected.decode())["profile"]["release"]
    assert profile["debug"] == 2 and profile["codegen-units"] == 12
    print(json.dumps({
        "git_pin": a.git_pin, "original_manifest_sha256": sha256(base).hexdigest(),
        "exact_merged_manifest_sha256": sha256(expected).hexdigest(),
        "git_reported_textual_conflict": True, "both_side_orders_exact": True,
        "native_conflict_resolution_committed": True, "original_comment_and_new_key_preserved": True,
        "cargo_metadata_offline_locked": True,
    }, sort_keys=True))
