#!/usr/bin/env python3
"""Time local Gitoxide import/export and independently compare the refs.
Requires Git and Linux wait4. Pass a local repository, or use the seeded fixture.
"""
import argparse
import json
import os
from pathlib import Path
import random
import subprocess
import tempfile
import time


def run(args, directory=None, env=None):
    return subprocess.run(
        [str(arg) for arg in args], cwd=directory, env=env, check=True,
        stdout=subprocess.PIPE, text=True,
    ).stdout


def make_fixture(path, commits):
    path.mkdir()
    environment = {
        **os.environ,
        "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_CONFIG_GLOBAL": os.devnull,
        "GIT_AUTHOR_NAME": "Ravel fixture",
        "GIT_AUTHOR_EMAIL": "ravel@example.test",
        "GIT_COMMITTER_NAME": "Ravel fixture",
        "GIT_COMMITTER_EMAIL": "ravel@example.test",
    }
    rng = random.Random(5782)
    run(["git", "init", "-q", "--template=", "--object-format=sha1",
         "--initial-branch=main"], path, environment)
    buffers = [bytearray(rng.randbytes(32 * 1024)) for _ in range(16)]
    for step in range(commits):
        if step:
            slot = step % len(buffers)
            offset = rng.randrange(0, len(buffers[slot]) - 1024)
            buffers[slot][offset:offset + 1024] = rng.randbytes(1024)
            (path / f"artifact-{slot:02}.bin").write_bytes(buffers[slot])
        else:
            for slot, payload in enumerate(buffers):
                (path / f"artifact-{slot:02}.bin").write_bytes(payload)
        environment["GIT_AUTHOR_DATE"] = f"{1_760_000_000 + step} +0000"
        environment["GIT_COMMITTER_DATE"] = environment["GIT_AUTHOR_DATE"]
        run(["git", "add", "."], path, environment)
        run(["git", "-c", "commit.gpgsign=false", "commit", "-qm",
             f"fixture change {step}"], path, environment)
    run(["git", "gc", "--prune=now"], path, environment)


def timed(binary, args, root, label):
    if not hasattr(os, "wait4"):
        raise RuntimeError("benchmark requires Linux wait4 resource accounting")
    receipt = root / f"{label}.json"
    with receipt.open("w+") as output:
        start = time.perf_counter()
        child = subprocess.Popen([str(arg) for arg in (binary, "--json", *args)], stdout=output)
        _, status, accounting = os.wait4(child.pid, 0)
        child.returncode = os.waitstatus_to_exitcode(status)
        elapsed = time.perf_counter() - start
        output.seek(0)
        if child.returncode:
            raise subprocess.CalledProcessError(child.returncode, child.args)
        return {"seconds": round(elapsed, 4), "peak_kib": accounting.ru_maxrss, **json.load(output)}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--ravel", required=True, type=Path)
    parser.add_argument("--git-source", type=Path)
    parser.add_argument("--commits", type=int, default=96)
    parser.add_argument("--rounds", type=int, default=3)
    args = parser.parse_args()
    if not 1 <= args.commits <= 512 or not 1 <= args.rounds <= 10:
        parser.error("fixture commits must be 1–512 and rounds must be 1–10")
    binary = args.ravel.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="ravel-git-bench-") as tmp:
        root = Path(tmp)
        source = args.git_source.resolve(strict=True) if args.git_source else root / "git-source"
        if not args.git_source:
            make_fixture(source, args.commits)
        refs = run(["git", "-C", source, "show-ref", "--heads", "--tags"])
        count = int(run(["git", "-C", source, "rev-list", "--branches", "--tags", "--count"]))
        receipts = []
        for i in range(args.rounds):
            native = root / f"native-{i}"
            bare = root / f"export-{i}.git"
            imported = timed(binary, ["git", "import", source, "--into", native], root, f"import-{i}")
            exported = timed(binary, ["--at", native, "git", "export", "--into", bare], root, f"export-{i}")
            assert run(["git", "-C", bare, "show-ref", "--heads", "--tags"]) == refs
            run(["git", "-C", bare, "fsck", "--full", "--strict"])
            receipts.append({"import": imported, "export": exported})
        print(json.dumps({"commits": count, "git": run(["git", "--version"]).strip(),
                          "rounds": receipts}, indent=2))


if __name__ == "__main__":
    main()
