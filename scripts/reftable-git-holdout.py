#!/usr/bin/env python3
"""Verify exact local reftable migration of the pinned public QOI history."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


PIN = "97bacc86a9c4abf5a2d452102dc26546c4c670b9"
OLDER = "dc4b97471a6bc65a2dd207391c18a1c3da544bfa"


def run(*args):
    result = subprocess.run(args, capture_output=True)
    if result.returncode:
        raise RuntimeError(f"{args!r}: {result.stderr.decode(errors='replace')}")
    return result.stdout


def main():
    if len(sys.argv) != 3:
        raise SystemExit("usage: reftable-git-holdout.py RAVEL QOI_REFTABLE_BARE")
    binary, donor = (Path(value).resolve(strict=True) for value in sys.argv[1:])
    os.environ.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)
    with tempfile.TemporaryDirectory(prefix="ravel-qoi-table-test-") as temporary:
        root = Path(temporary)
        source = root / "source.git"
        shutil.copytree(donor, source)
        assert run("git", "-C", source, "rev-parse", "--show-ref-format").strip() == b"reftable"
        refs = run("git", "-C", source, "show-ref", "--heads", "--tags")
        expect = {
            f"{OLDER} refs/heads/holdout-older",
            f"{PIN} refs/heads/main",
            f"{PIN} refs/tags/holdout-pin",
        }
        assert set(refs.decode().splitlines()) == expect

        def table_receipt():
            return {
                item.name: hashlib.sha256(item.read_bytes()).hexdigest()
                for item in (source / "reftable").iterdir()
            }

        before = table_receipt()
        native = root / "native"
        receipt = json.loads(run(
            binary, "--json", "git", "import", source, "--reftable", "--preserve-signed", "--into", native,
        ))["import"]
        assert receipt["head"] == "main"
        assert receipt["branches"] == 2 and receipt["tags"] == 1
        assert before == table_receipt()
        assert refs == run("git", "-C", source, "show-ref", "--heads", "--tags")
        source.rename(root / "donor-offline")
        proof = json.loads(run(binary, "--at", native, "--json", "verify", "--deep"))
        returned = root / "returned"
        run(binary, "--at", native, "git", "export", "--algorithm", "sha1", "--into", returned)
        assert refs == run("git", "-C", returned, "show-ref", "--heads", "--tags")
        assert run("git", "-C", returned, "rev-parse", "HEAD").decode().strip() == PIN
        run("git", "-C", returned, "fsck", "--strict")
        returned_table = root / "returned-table"
        run(binary, "--at", native, "git", "export", "--algorithm", "sha1", "--reftable", "--into", returned_table)
        assert run("git", "-C", returned_table, "rev-parse", "--show-ref-format").strip() == b"reftable"
        assert refs == run("git", "-C", returned_table, "show-ref", "--heads", "--tags")
        run("git", "-C", returned_table, "fsck", "--strict")
        run("git", "-C", returned_table, "refs", "verify", "--strict")
        print(json.dumps({
            "independent_reftable_export": True,
            "upstream": "https://github.com/phoboslab/qoi",
            "tip": PIN,
            "verified_commits": proof["verification"]["objects"]["commits"],
            "reftable_files_unchanged": True,
            "exact_export_refs": True,
            "git_fsck_strict": True,
            "donor_offline": True,
            "branches": receipt["branches"],
            "tags": receipt["tags"],
        }, sort_keys=True))


if __name__ == "__main__":
    main()
