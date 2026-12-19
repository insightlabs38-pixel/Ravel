#!/usr/bin/env python3
"""Compare native transfer bytes and exact result trees on a real held-out history."""
import argparse
import csv
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


def call(argv):
    result = subprocess.run(argv, check=True, capture_output=True, text=True)
    return result.stdout.strip()


def cli(tool, at, *args):
    return json.loads(call([tool, "--at", at, "--json", *args]))


def digest(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def run(tool, repo, pin, scratch):
    with tempfile.TemporaryDirectory(dir=scratch, prefix="native-patch-holdout-") as temp:
        root = Path(temp)
        git = root / "source.git"
        call(["git", "clone", "--quiet", "--bare", "--no-local", "--single-branch",
              "--no-tags", "-b", "develop", repo, git])
        call(["git", "-C", git, "update-ref", "refs/heads/develop", pin])
        total = int(call(["git", "-C", git, "rev-list", "--count", pin]))
        for count in (2, 16):
            call(["git", "-C", git, "branch", f"base-{count}", f"{pin}~{count}"])
        donor = root / "donor"
        cli(tool, root, "git", "import", git, "--into", donor)
        shutil.rmtree(git)
        assert not git.exists()
        head = cli(tool, donor, "show", "branch:develop")
        print(f"binary {digest(tool)} git {pin} commits {total} "
              f"fs {call(['findmnt', '-no', 'FSTYPE', '-T', scratch]).splitlines()[0]}",
              file=sys.stderr)
        out = csv.writer(sys.stdout, lineterminator="\n")
        out.writerow(("history_span", "profile", "archive_bytes", "allocated_bytes", "paths",
                      "objects", "payload_bytes", "sha256", "result_tree", "source_tip_retained"))
        by_span = []
        for count in (2, 16):
            base = f"branch:base-{count}"
            old = cli(tool, donor, "show", base)["id"]
            files = {kind: root / f"{count}-{kind}" for kind in ("base", "patch", "patch-compact", "raw", "compact")}
            cli(tool, donor, "bundle", "write", base, "--into", files["base"])
            transfers = {}
            for mode in ("patch", "patch-compact"):
                flags = ("--compact",) if mode == "patch-compact" else ()
                patch = cli(tool, donor, "patch", "create", "--from", base, "--to",
                            "branch:develop", "--into", files[mode], *flags)["patch"]
                repeat = root / "repeat"
                cli(tool, donor, "patch", "create", "--from", base, "--to", "branch:develop",
                    "--into", repeat, *flags)
                assert digest(repeat) == digest(files[mode])
                repeat.unlink()
                transfers[mode] = (patch["paths"], patch["bodies"], patch["payload_bytes"])
            assert transfers["patch"] == transfers["patch-compact"]
            for mode in ("raw", "compact"):
                flags = ("--compact",) if mode == "compact" else ()
                bundle = cli(tool, donor, "bundle", "write", "branch:develop", "--base",
                             base, "--into", files[mode], *flags)["bundle"]
                assert bundle["commit"] == head["id"]
                transfers[mode] = ("", bundle["objects"], bundle["payload_bytes"])
            by_span.append((count, old, files, transfers))
        shutil.rmtree(donor)
        assert not donor.exists()
        for count, old, files, transfers in by_span:
            for mode, (paths, objects, payload) in transfers.items():
                receiver = root / "independent"
                cli(tool, root, "bundle", "restore", files["base"], "--into", receiver)
                assert cli(tool, receiver, "show", "@")["id"] == old
                if mode.startswith("patch"):
                    check = cli(tool, receiver, "patch", "stage", files[mode],
                                "--expect", old, "--check")["result"]
                    assert check["staged"] is False
                    cli(tool, receiver, "patch", "stage", files[mode], "--expect", old)
                    assert cli(tool, receiver, "show", "@")["id"] == old
                    cli(tool, receiver, "commit", "-m", "Independent exact file delta",
                        "--author-name", "Native Patch Holdout",
                        "--author-email", "native-patch@example.test")
                    current = cli(tool, receiver, "show", "@")
                    assert current["parents"] == [old]
                    assert current["id"] != head["id"]
                    cli(tool, receiver, "verify", "--deep")
                else:
                    cli(tool, receiver, "bundle", "receive", files[mode],
                        "--branch", "received", "--expect-base", old)
                    current = cli(tool, receiver, "show", "branch:received")
                    assert current["id"] == head["id"]
                    cli(tool, receiver, "verify", "--deep")
                    assert cli(tool, receiver, "show", "@")["id"] == old
                assert current["root"] == head["root"]
                size = files[mode].stat()
                out.writerow((count, mode, size.st_size, size.st_blocks * 512, paths, objects,
                              payload, digest(files[mode]), current["root"], not mode.startswith("patch")))
                shutil.rmtree(receiver)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for label in ("binary", "git_source"):
        parser.add_argument(label, type=Path)
    parser.add_argument("pin")
    parser.add_argument("scratch", type=Path)
    args = parser.parse_args()
    run(args.binary.resolve(), args.git_source.resolve(), args.pin, args.scratch.resolve())
