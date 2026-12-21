#!/usr/bin/env python3
"""Verify ordinary submodule-pin migration on a pinned offline QEMU history."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile

PIN = "1c8a881daaca6fe0646a425b0970fb3ad25f6732"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ravel", type=Path)
    parser.add_argument("qemu_git", type=Path, help="local Git store containing QEMU v1.0")
    parser.add_argument("work", type=Path, help="parent directory with space for three repositories")
    parser.add_argument("receipt", type=Path)
    args = parser.parse_args()
    ravel, qemu = args.ravel.resolve(strict=True), args.qemu_git.resolve(strict=True)
    env = {**os.environ, "GIT_TERMINAL_PROMPT": "0", "GIT_CONFIG_NOSYSTEM": "1",
           "GIT_CONFIG_GLOBAL": os.devnull, "GIT_NO_LAZY_FETCH": "1"}

    def run(*command, cwd=None, expected=0):
        result = subprocess.run(command, cwd=cwd, env=env, capture_output=True,
                                check=False, timeout=1200)
        if result.returncode != expected:
            raise RuntimeError(f"{command!r}: {result.returncode}: {result.stderr.decode(errors='replace')}")
        return result.stdout

    def git(repo, *tail):
        return run("git", "-C", repo, *tail)

    def r(repo, *tail):
        return json.loads(run(ravel, "--json", "--at", repo, *tail, cwd=repo))

    with tempfile.TemporaryDirectory(dir=args.work) as temporary:
        root = Path(temporary)
        source, native, returned = [root / name for name in ("source.git", "native", "returned.git")]
        run("git", "init", "--bare", "--object-format=sha1", "--initial-branch=main", source)
        git(source, "-c", "protocol.file.allow=always", "fetch", "--no-tags", qemu.as_uri(),
            f"{PIN}:refs/heads/main")
        history = git(source, "rev-list", "--topo-order", "--parents", "main")
        links = [line for line in git(source, "ls-tree", "-r", "-z", PIN).split(b"\0")
                 if line.startswith(b"160000 commit ")]
        expected_pins = dict(sorted(
            (path.decode("utf-8"), mode.rsplit(b" ", 1)[1].decode("ascii"))
            for mode, path in (entry.split(b"\t", 1) for entry in links)
        ))
        assert len(expected_pins) == 7
        # No configured origin and no Git object donor. An isolated native import
        # must represent each pin without looking up its external Commit.
        imported = r(root, "git", "import", source, "--into", native)["import"]
        assert imported["worktree_materialized"] is False
        source.rename(root / "source.offline")
        pins = r(native, "git", "gitlinks")["gitlinks"]
        assert {pin["path"]: pin["commit"] for pin in pins} == expected_pins
        assert all(pin["algorithm"] == "sha1" for pin in pins)
        assert all(not (native / path).exists() for path in expected_pins)
        verification = r(native, "verify", "--deep")["verification"]
        r(native, "git", "export", "--into", returned)
        git(returned, "fsck", "--full", "--strict")
        assert git(returned, "rev-parse", "refs/heads/main").strip().decode() == PIN
        assert git(returned, "rev-list", "--topo-order", "--parents", "main") == history
        assert [line for line in git(returned, "ls-tree", "-r", "-z", PIN).split(b"\0")
                if line.startswith(b"160000 commit ")] == links
        result = {
            "input": "QEMU v1.0",
            "git_tip": PIN,
            "ordered_commit_parent_rows": len(history.splitlines()),
            "native_objects": verification["objects"],
            "pins": expected_pins,
            "ordinary_cli_import": True,
            "git_donor_or_network_required": False,
            "checkout_created": imported["worktree_materialized"],
            "source_git_unavailable_during_native_verification_and_export": True,
            "independent_git_fsck_full_strict": "pass",
        }
        args.receipt.write_text(json.dumps(result, indent=2, sort_keys=True) + "\n",
                                encoding="utf-8")
        print(json.dumps(result, sort_keys=True))


if __name__ == "__main__":
    main()
