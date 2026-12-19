#!/usr/bin/env python3
"""Interleaved verified local clone measurements with full file-mode checks."""
import argparse
import csv
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time

ENV = {**os.environ, "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull,
       "LC_ALL": "C", "GIT_TERMINAL_PROMPT": "0"}


def run(args):
    return subprocess.run(args, env=ENV, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                          check=True).stdout


def timed(args):
    # wait4 avoids depending on a separately installed GNU time executable.
    with tempfile.TemporaryFile() as output, tempfile.TemporaryFile() as errors:
        started = time.perf_counter_ns()
        child = subprocess.Popen(args, env=ENV, stdout=output, stderr=errors)
        _, status, usage = os.wait4(child.pid, 0)
        duration = time.perf_counter_ns() - started
        child.returncode = os.waitstatus_to_exitcode(status)
        output.seek(0)
        errors.seek(0)
        data, detail = output.read(), errors.read()
        if child.returncode:
            raise subprocess.CalledProcessError(child.returncode, args, data, detail)
        return data, duration, usage


def ravel(tool, where, *args):
    return [str(tool), "--json", "--at", str(where), *args]


def checkout_digest(root):
    rows = []
    for location, dirs, files in os.walk(root, followlinks=False):
        dirs[:] = [name for name in dirs if name != ".ravel"]
        for name in files:
            path = Path(location) / name
            assert not path.is_symlink() and path.is_file()
            with path.open("rb") as handle:
                rows.append((str(path.relative_to(root)), path.stat().st_mode & 0o111,
                             hashlib.file_digest(handle, "sha256").hexdigest()))
    return hashlib.sha256(json.dumps(sorted(rows), separators=(",", ":")).encode()).hexdigest()


def actual(base, source, revision, scratch, src, expected):
    git = scratch / "git.git"
    run(["git", "-c", "protocol.file.allow=always", "clone", "--quiet", "--no-local",
         "--bare", "--single-branch", "--no-tags", "-b", "develop", str(source), str(git)])
    run(["git", "-C", str(git), "update-ref", "refs/heads/develop", revision])
    run(ravel(base, scratch, "git", "import", str(git), "--into", str(src)))
    run(ravel(base, src, "materialize", "@", "--into", str(expected)))
    digest = checkout_digest(expected)
    shutil.rmtree(git)
    shutil.rmtree(expected)
    return digest


def synthetic(base, source, files, size, mixed=False):
    source.mkdir()
    run(ravel(base, source, "init"))
    names = []
    for i in range(files):
        path = f"records/f{i // 64:03}/record-{i:05}"
        names.append(path)
        target = source / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(hashlib.shake_256(f"ravel-clone-control:{i}".encode()).digest((4 << 20) if mixed and i < 4 else size))
    run(ravel(base, source, "add", *names))
    run(ravel(base, source, "commit", "-m", "clone control", "--author-name", "Fixture",
              "--author-email", "fixture@example.test"))
    return checkout_digest(source)


def bench(source, revision, binaries, scratch, rounds, select):
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow(("family", "round", "system", "elapsed_ns", "max_rss_kib",
                     "cpu_user_s", "cpu_system_s", "objects", "payload_bytes",
                     "checkout_digest", "meta_allocated"))
    base = binaries["before"]
    print(f"source={revision} filesystem={run(['findmnt','-n','-o','FSTYPE','-T',str(scratch)]).decode().strip()}", file=sys.stderr)
    for k, tool in binaries.items():
        with tool.open("rb") as handle:
            print(k, hashlib.file_digest(handle, "sha256").hexdigest(),
                  run([str(tool), "--json", "build-info"]).decode().strip(), file=sys.stderr)
    for family, files, size in (("actual", 0, 0), ("small_files", 1024, 1024),
                               ("mixed", 520, 1024), ("large_files", 4, 8 << 20),
                               ("small_repository", 12, 1536)):
        if select and family not in select:
            continue
        with tempfile.TemporaryDirectory(prefix="ravel-clone-pairs-", dir=scratch) as tmp:
            root = Path(tmp)
            src, remote, out, expect = [root / n for n in ("source", "remote", "out", "expected")]
            digest = actual(base, source, revision, root, src, expect) if not files else synthetic(base, src, files, size, family == "mixed")
            run(ravel(base, root, "remote", "init", str(remote)))
            pushed = json.loads(run(ravel(base, src, "remote", "push", str(remote),
                                          "--from", "@", "--branch", "main")))["transfer"]
            shutil.rmtree(src)
            expected_transfer = None
            for i in range(rounds):
                for label in (("before", "after") if i % 2 == 0 else ("after", "before")):
                    receipt, elapsed, usage = timed(
                        ravel(binaries[label], root, "remote", "clone", str(remote),
                              "--into", str(out), "--branch", "main"))
                    transfer = json.loads(receipt)["transfer"]
                    if expected_transfer is None:
                        expected_transfer = transfer
                    assert transfer == expected_transfer
                    assert transfer["commit"] == pushed["commit"]
                    assert transfer["objects"] == pushed["objects"]
                    assert transfer["payload_bytes"] == pushed["payload_bytes"]
                    run(ravel(base, out, "verify", "--deep"))
                    assert checkout_digest(out) == digest
                    allocation = int(run(["du", "-s", "-B1", str(out / ".ravel")]).split()[0])
                    writer.writerow((family, i + 1, label, elapsed, usage.ru_maxrss,
                                     f"{usage.ru_utime:.6f}", f"{usage.ru_stime:.6f}",
                                     transfer["objects"], transfer["payload_bytes"], digest, allocation))
                    sys.stdout.flush()
                    shutil.rmtree(out)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("source", type=Path)
    p.add_argument("revision")
    p.add_argument("before", type=Path)
    p.add_argument("after", type=Path)
    p.add_argument("scratch", type=Path)
    p.add_argument("--rounds", type=int, default=6)
    p.add_argument("--family", action="append", choices=["actual","small_files","mixed","large_files","small_repository"])
    a = p.parse_args()
    if not sys.platform.startswith("linux"):
        p.error("the holdout records Linux wait4 memory units")
    if a.rounds < 4:
        p.error("at least four alternated pairs are required")
    try:
        bench(a.source.resolve(), a.revision, {"before": a.before.resolve(), "after": a.after.resolve()},
              a.scratch.resolve(), a.rounds, a.family)
    except subprocess.CalledProcessError as exc:
        sys.stderr.buffer.write(exc.stderr)
        raise


if __name__ == "__main__":
    main()
