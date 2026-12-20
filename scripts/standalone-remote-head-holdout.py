#!/usr/bin/env python3
"""Check ordinary, packed, and sparse filesystem receivers after a real ref advances."""
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

tool, source, scratch = [Path(s).resolve(strict=True) for s in sys.argv[1:4]]
pin = sys.argv[4]
with tempfile.TemporaryDirectory(dir=scratch, prefix="ravel-exact-remote-head-") as tmp:
    root = Path(tmp)
    donor, native, remote = [root / name for name in ("donor", "native", "remote")]

    def cli(at, *argv, status=0):
        p = subprocess.run([tool, "--json", "--at", at, *map(str, argv)], capture_output=True)
        if status is None:
            assert p.returncode != 0, (argv, p.stdout, p.stderr)
            return json.loads(p.stderr)
        assert p.returncode == status, (argv, p.returncode, p.stdout, p.stderr)
        return json.loads(p.stdout if not status else p.stderr)

    subprocess.run(["git", "clone", "-q", "--bare", "--single-branch", "--no-local",
                    "--no-tags", "--branch", "develop", source, donor], check=True)
    subprocess.run(["git", "-C", donor, "update-ref", "refs/heads/develop", pin], check=True)
    cli(root, "git", "import", donor, "--branch", "develop", "--into", native)
    old = cli(native, "show", "@")["id"]
    initial_history = cli(native, "verify", "--deep")["verification"]["objects"]["commits"]
    assert initial_history == 355
    cli(root, "remote", "init", remote)
    assert cli(root, "remote", "head", remote) == {"schema": 1, "branch": "main", "head": None}
    cli(native, "remote", "push", remote)
    assert cli(root, "remote", "head", remote)["head"] == old
    pull_receiver = root / "in-place-receiver"
    cli(root, "remote", "clone", remote, "--expect-head", old, "--into", pull_receiver)
    assert cli(pull_receiver, "show", "@")["id"] == old
    assert not (pull_receiver / "guarded-path.txt").exists()

    contents = b"an exact new file after the observed head\n"
    (native / "guarded-path.txt").write_bytes(contents)
    cli(native, "add", "guarded-path.txt")
    paths = cli(native, "diff", "--staged", "--stat")["paths"]
    [(blob, mode)] = [(row["after"], row["new_mode"]) for row in paths if row["path"] == "guarded-path.txt"]
    assert isinstance(blob, str) and mode is not None
    cli(native, "commit", "-m", "Advance exact remote head", "--author-name", "Fixture",
        "--author-email", "fixture@example.invalid")
    head = cli(native, "show", "@")["id"]
    cli(native, "remote", "push", remote, "--expect", old)
    assert cli(root, "remote", "list", remote)["branches"] == [{"branch": "main", "head": head}]

    payload = remote / "data/.ravel/pool/objects" / blob[:2] / blob[2:]
    parked, output = root / "parked-payload", root / "verified-output"
    payload.rename(parked)
    names = {p.name for p in root.iterdir()}
    observed = cli(root, "remote", "head", remote)
    assert observed == {"schema": 1, "branch": "main", "head": head}
    assert cli(root, "remote", "head", remote, "--branch", "unpublished/branch")["head"] is None
    assert {p.name for p in root.iterdir()} == names
    legs = [("clone", ()), ("clone", ("--packed",)), ("export-paths", ("--select", "guarded-path.txt"))]
    for command, flags in legs:
        err = cli(root, "remote", command, remote, *flags, "--expect-head", old, "--into", output, status=3)
        assert old in err["message"] and head in err["message"] and "Commit" in err["message"]
        assert not output.exists() and {p.name for p in root.iterdir()} == names
    absent = cli(root, "remote", "export-paths", remote, "--select", "guarded-path.txt",
                 "--expect-head", head, "--into", output, status=None)
    assert "expected" not in absent["message"] and not output.exists()
    stale_pull = cli(pull_receiver, "remote", "pull", remote, "--expect-head", old, status=3)
    assert old in stale_pull["message"] and head in stale_pull["message"]
    assert cli(pull_receiver, "show", "@")["id"] == old
    assert not (pull_receiver / "guarded-path.txt").exists()
    parked.rename(payload)
    assert cli(pull_receiver, "remote", "pull", remote, "--expect-head", observed["head"])["commit"] == head
    assert cli(pull_receiver, "show", "@")["id"] == head
    assert (pull_receiver / "guarded-path.txt").read_bytes() == contents
    assert cli(pull_receiver, "verify", "--deep")["verification"]["objects"]["commits"] == initial_history + 1

    expected_history = initial_history + 1
    for command, flags in legs:
        ok = cli(root, "remote", command, remote, *flags, "--expect-head", head, "--into", output)
        assert (output / "guarded-path.txt").read_bytes() == contents
        if command == "clone":
            assert ok["transfer"]["commit"] == head
            assert cli(output, "verify", "--deep")["verification"]["objects"]["commits"] == expected_history
        else:
            assert ok["export"]["commit"] == head and not (output / ".ravel").exists()
        shutil.rmtree(output)
    print(json.dumps({"git_fixture": pin, "source_commits": initial_history,
                      "verified_clone_commits": expected_history, "exact_matched_legs": len(legs),
                      "named_head_read_with_missing_payload": observed["head"],
                      "stale_pull_unchanged_with_payload_parked": True,
                      "applied_exact_head_and_verified_worktree": True,
                      "absent_named_branch_returned_null": True,
                      "stale_ref_refused_before_missing_payload": True,
                      "stale_destinations_and_staging_unchanged": True}, sort_keys=True))
