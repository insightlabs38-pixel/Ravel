#!/usr/bin/env python3
"""Compare keyed merge behavior and cost when no array member is inserted."""
import copy
import csv
import hashlib
import json
from pathlib import Path
import resource
import subprocess
import sys
import tempfile
import time

stock, candidate, preset, scratch = [Path(x).resolve(strict=True) for x in sys.argv[1:5]]
reverse = len(sys.argv) == 6 and sys.argv[5] == "--reverse"
assert subprocess.check_output(["git", "hash-object", str(preset)]).decode().strip() == (
    "b5afeb3c0f2f9a4fe49890ab718c565962ad57ca"
)


def run(tool, repo, *args):
    result = subprocess.run([tool, "--at", repo, "--json", *args], capture_output=True)
    assert result.returncode == 0, (result.stdout, result.stderr)
    return json.loads(result.stdout)


def cpu():
    v = resource.getrusage(resource.RUSAGE_CHILDREN)
    return v.ru_utime + v.ru_stime


def fixture(top, original, key):
    git = top / "git"
    git.mkdir()
    repo = top / "native"
    left, right = copy.deepcopy(original), copy.deepcopy(original)
    rows = original[key]
    a, b = len(rows) // 3, len(rows) // 2
    left[key][a]["description"] = "independent editorial label"
    right[key][b]["hidden"] = not right[key][b].get("hidden", False)
    expected = copy.deepcopy(right)
    expected[key][a] = left[key][a]

    def invoke(*args):
        return subprocess.check_output(["git", "-C", git, "-c", "user.name=Fixture", "-c",
                                        "user.email=fixture@example.invalid", "-c",
                                        "commit.gpgSign=false", *args], stderr=subprocess.PIPE).decode().strip()

    def save(value):
        text = json.dumps(value, separators=(",", ":")).encode()
        assert len(text) <= 256 << 10, len(text)
        (git / "settings.json").write_bytes(text)
        invoke("add", "settings.json")
        invoke("commit", "-qm", "checked JSON source")
        return invoke("rev-parse", "HEAD")

    invoke("init", "-qb", "main")
    orig = save(original)
    own = save(left)
    invoke("switch", "--quiet", "-c", "theirs", orig)
    other = save(right)
    run(stock, top, "git", "import", str(git), "--into", str(repo))
    orig, own, other = [run(stock, repo, "git", "map", item)["native"] for item in (orig, own, other)]
    return repo, expected, ("merge-json-plan", "settings.json", "--base", orig,
                            "--ours", own, "--theirs", other)


writer = csv.writer(sys.stdout)
writer.writerow("fixture mode iteration variant milliseconds cpu_ms exact_sha256".split())
fixtures = [
    ("cmake", json.loads(preset.read_bytes()), "configurePresets"),
    ("4096-configs", {"settings": [{"name": f"row-{i:04}", "integer": i, "hidden": False}
                                  for i in range(4096)]}, "settings"),
]
for name, original, key in (reversed(fixtures) if reverse else fixtures):
    with tempfile.TemporaryDirectory(dir=scratch, prefix="exact-json-array-") as t:
        repo, expected, plan = fixture(Path(t), original, key)
        for mode in (("atomic", "keyed") if reverse else ("keyed", "atomic")):
            args = (*plan, "--array-pointer", "/" + key, "--array-key", "name") if mode == "keyed" else plan
            previous = run(stock, repo, *args)
            if mode == "keyed":
                assert previous["plan"]["merged"] == expected
            else:
                assert not previous["plan"]["merged"] and previous["plan"]["conflicts"][0]["reason"] == "array_changed"
            assert run(candidate, repo, *args) == previous
            digest = hashlib.sha256(json.dumps(previous, sort_keys=True).encode()).hexdigest()
            for i in range(12):
                variants = [("before", stock), ("after", candidate)]
                if (i + int(reverse)) % 2:
                    variants.reverse()
                for label, tool in variants:
                    started_cpu, start = cpu(), time.monotonic()
                    report = run(tool, repo, *args)
                    ms, work_ms = (time.monotonic() - start) * 1000, (cpu() - started_cpu) * 1000
                    assert report == previous
                    writer.writerow((name, mode, i, label, round(ms, 3), round(work_ms, 3), digest))
    sys.stdout.flush()
