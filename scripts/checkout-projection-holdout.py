#!/usr/bin/env python3
"""Compare complete branch switches on real committed trees with equal verification."""
import argparse
import hashlib
import itertools
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("baseline", type=Path)
p.add_argument("candidate", type=Path)
p.add_argument("ravel_git", type=Path)
p.add_argument("ravel_commit")
p.add_argument("ripgrep_git", type=Path)
p.add_argument("ripgrep_commit")
a = p.parse_args()
bins = {label: binary.resolve(strict=True) for label, binary in
        (("old", a.baseline), ("new", a.candidate))}
os.environ.update(RAVEL_AUTHOR_NAME="Fixture", RAVEL_AUTHOR_EMAIL="fixture@example.test")


def call(binary, root, *args):
    result = subprocess.run([binary, "--json", "--at", root, *args], capture_output=True,
                            text=True, timeout=120)
    if result.returncode:
        raise RuntimeError(f"{list(map(str, args))}: {result.stderr}")
    return json.loads(result.stdout)


def measured(binary, root, target):
    with tempfile.TemporaryFile() as output, tempfile.TemporaryFile() as errors:
        begin = time.perf_counter_ns()
        proc = subprocess.Popen([binary, "--json", "--at", root, "switch", target],
                                stdout=output, stderr=errors)
        _, status, accounted = os.wait4(proc.pid, 0)
        elapsed = time.perf_counter_ns() - begin
        proc.returncode = os.waitstatus_to_exitcode(status)
        if proc.returncode:
            errors.seek(0)
            raise RuntimeError(errors.read().decode(errors="replace"))
        output.seek(0)
        assert json.load(output)["branch"] == target
        return {"wall_ns": elapsed, "user_us": round(accounted.ru_utime * 1e6),
                "system_us": round(accounted.ru_stime * 1e6), "max_rss_kib": accounted.ru_maxrss}


def tracked_text(git, revision):
    raw = subprocess.run(["git", "-C", git, "ls-tree", "-rz", revision], capture_output=True,
                         check=True).stdout
    records = [line.split(b"\t", 1) for line in raw.split(b"\0") if line]
    picks = [name.decode() for meta, name in records
             if meta.startswith(b"100644 blob ") and name.endswith((b".md", b".rs", b".txt"))]
    return len(records), sorted(picks)


with tempfile.TemporaryDirectory(prefix="ravel-paired-checkout-projection-") as temporary:
    root = Path(temporary)
    for name, git, pin in (("ravel", a.ravel_git, a.ravel_commit),
                           ("ripgrep", a.ripgrep_git, a.ripgrep_commit)):
        git = git.resolve(strict=True)
        files, choices = tracked_text(git, pin)
        assert choices
        repo = root / name
        call(bins["old"], root, "git", "import", git, "--from-commit", pin, "--checkout",
             "--checkout-safe-links", "--compact-blobs", "--group-metadata", "--into", repo)
        baseline_commit = call(bins["old"], repo, "show", "@")["id"]
        for counts in (1, min(96, max(2, len(choices) // 3))):
            chosen = list(itertools.islice(choices, counts))
            original = {path: (repo / path).read_bytes() for path in chosen}
            target = f"measure-{counts}"
            call(bins["old"], repo, "branch", target, "--from", "@")
            call(bins["old"], repo, "switch", target)
            expected = {}
            for path, raw in original.items():
                altered = raw + b"\n<!-- exact checkout benchmark -->\n"
                (repo / path).write_bytes(altered)
                expected[path] = hashlib.sha256(altered).digest()
            call(bins["old"], repo, "add", *chosen)
            target_commit = call(bins["old"], repo, "commit", "-m", target)["commit"]
            call(bins["old"], repo, "switch", "main")
            for pair in range(7):
                for label in (("old", "new") if pair % 2 == 0 else ("new", "old")):
                    binary = bins[label]
                    row = measured(binary, repo, target)
                    assert call(binary, repo, "show", "@")["id"] == target_commit
                    assert all(hashlib.sha256((repo / path).read_bytes()).digest() == value
                               for path, value in expected.items())
                    assert not call(binary, repo, "status", "--tracked-only")["paths"]
                    back = measured(binary, repo, "main")
                    assert call(binary, repo, "show", "@")["id"] == baseline_commit
                    assert all((repo / path).read_bytes() == raw for path, raw in original.items())
                    if pair:
                        print(json.dumps({
                            "repo": name, "git_pin": pin, "paths": files, "changed": counts,
                            "pair": pair, "binary": label, "forward": row, "reverse": back,
                            "exact_bytes_and_clean_index": True,
                        }, sort_keys=True), flush=True)
            call(bins["new"], repo, "verify", "--deep")
