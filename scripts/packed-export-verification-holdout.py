#!/usr/bin/env python3
"""Compare exact packed Git export on real history and a large binary addition."""
import argparse
import hashlib
import json
from pathlib import Path
import resource
import shutil
import subprocess
import tempfile
import time


def cli(binary, root, *args):
    result = subprocess.run([binary, "--json", "--at", root, *args], capture_output=True)
    if result.returncode:
        raise RuntimeError(f"{args!r}: {result.stderr.decode(errors='replace')}")
    return json.loads(result.stdout)


def git(repo, *args):
    return subprocess.check_output(["git", "-C", repo, *args]).decode().strip()


def pack_ids(repo):
    result = {}
    for file in (repo / "objects" / "pack").iterdir():
        if file.suffix in (".pack", ".idx"):
            with file.open("rb") as stream:
                result[file.name] = hashlib.file_digest(stream, "sha256").hexdigest()
    if len(result) != 2:
        raise RuntimeError("fixture did not create one indexed pack")
    return result


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("old", type=Path)
    p.add_argument("new", type=Path)
    p.add_argument("ravel_git", type=Path)
    p.add_argument("ravel_pin")
    p.add_argument("qoi_git", type=Path)
    p.add_argument("qoi_pin")
    p.add_argument("asset", type=Path)
    p.add_argument("scratch", type=Path)
    p.add_argument("--pairs", type=int, default=4)
    a = p.parse_args()
    binaries = (("baseline", a.old.resolve()), ("candidate", a.new.resolve()))
    native_sizes = ("packed-history", "large-asset")
    with tempfile.TemporaryDirectory(prefix="ravel-packed-export-proof-", dir=a.scratch) as tmp:
        root = Path(tmp)
        for family in native_sizes:
            native = root / family
            source, pin = ((a.ravel_git, a.ravel_pin) if family == "packed-history"
                           else (a.qoi_git, a.qoi_pin))
            algo = git(source, "rev-parse", "--show-object-format")
            opts = ["--checkout"] if family == "large-asset" else []
            cli(binaries[0][1], root, "git", "import", source.resolve(), "--from-commit", pin,
                "--preserve-signed", "--compact-blobs", "--group-metadata", "--into", native, *opts)
            large = []
            if family == "large-asset":
                shutil.copyfile(a.asset, native / "release.bin")
                cli(binaries[0][1], native, "add", "release.bin")
                cli(binaries[0][1], native, "commit", "-m", "Publish independently versioned asset",
                    "--author-name", "Fixture", "--author-email", "fixture@example.test")
                large = ["--large-blob-budget", str(a.asset.stat().st_size)]
            exact = None
            for pair in range(a.pairs):
                for mode, binary in binaries[::1 if pair % 2 == 0 else -1]:
                    output = root / f"{family}-{mode}-{pair}"
                    before = resource.getrusage(resource.RUSAGE_CHILDREN)
                    started = time.monotonic_ns()
                    proof = cli(binary, native, "git", "export", "--packed", "--algorithm", algo,
                                "--into", output, *large)["export"]
                    wall = (time.monotonic_ns() - started) / 1e6
                    after = resource.getrusage(resource.RUSAGE_CHILDREN)
                    observed = {"head": git(output, "rev-parse", "HEAD"), "pack": pack_ids(output)}
                    if exact is not None and observed != exact:
                        raise RuntimeError("published pack or exact Git tip differed")
                    exact = observed
                    git(output, "fsck", "--full", "--strict")
                    print(json.dumps({"family":family,"pair":pair+1,"mode":mode,
                                      "objects":proof["objects"],"wall_ms":round(wall,3),
                                      "cpu_ms":round((after.ru_utime+after.ru_stime-
                                                      before.ru_utime-before.ru_stime)*1000,3),
                                      "git_tip":observed["head"]}), flush=True)
                    shutil.rmtree(output)


if __name__ == "__main__":
    main()
