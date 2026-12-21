#!/usr/bin/env python3
"""Compare a small indexed native branch page to the same slice of a wide real history."""
import argparse
import json
from pathlib import Path
from statistics import median
import subprocess
import tempfile
from time import perf_counter

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("ravel", type=Path)
p.add_argument("qoi_git", type=Path)
p.add_argument("git_pin")
p.add_argument("--branches", type=int, default=32768)
a = p.parse_args()
binary, qoi = (path.resolve(strict=True) for path in (a.ravel, a.qoi_git))
assert 1024 <= a.branches <= 65000


def run(*cmd, data=None):
    result = subprocess.run(cmd, input=data, capture_output=True, timeout=180)
    if result.returncode:
        raise RuntimeError(f"{cmd}: {result.stderr.decode(errors='replace')}")
    return result.stdout


with tempfile.TemporaryDirectory(prefix="ravel-native-branch-page-") as scratch:
    root = Path(scratch)
    source = root / "source.git"
    run("git", "init", "--quiet", "--bare", "--object-format", "sha1", "--ref-format=reftable",
        "--initial-branch=main", source)
    run("git", "-C", source, "fetch", "--quiet", "--no-tags", qoi, a.git_pin)
    pins = run("git", "-C", source, "rev-list", "--first-parent", "--max-count=8", a.git_pin).decode().splitlines()
    assert len(pins) == 8
    lines = [f"create refs/heads/main {pins[0]}"]
    for i in range(a.branches - 1):
        lines.append(f"create refs/heads/series/{i:06} {pins[i % 8]}")
    run("git", "-C", source, "update-ref", "--stdin", data=("\n".join(lines) + "\n").encode())
    expected_names = [row.decode().removeprefix("refs/heads/") for row in
                      run("git", "-C", source, "for-each-ref", "--format=%(refname)", "refs/heads").splitlines()]
    native = root / "native"
    run(binary, "git", "import", source, "--reftable", "--ref-budget", str(a.branches),
        "--compact-blobs", "--group-metadata", "--into", native)
    source.rename(root / "source-offline.git")

    args = (binary, "--json", "--at", native, "branch")
    whole = json.loads(run(*args))
    rows = whole["branches"]
    assert [row["name"] for row in rows] == expected_names
    wanted = 64
    lower = len(rows) // 2
    cursor = rows[lower - 1]["name"]
    small = ("--limit", str(wanted), "--after", cursor)
    samples = []
    for i in range(6):
        pair = {}
        order = (("full", ()), ("page", small))
        for name, flags in (order if i % 2 == 0 else order[::-1]):
            start = perf_counter()
            wire = run(*args, *flags)
            seconds = perf_counter() - start
            data = json.loads(wire)
            assert data["current"] == whole["current"]
            if flags:
                assert data["branches"] == rows[lower:lower + wanted]
                assert data["next_after"] == rows[lower + wanted - 1]["name"]
            else:
                assert data == whole
            pair[name] = {"seconds": seconds, "bytes": len(wire)}
        samples.append(pair)

    stitched = []
    after = None
    pages = 0
    while True:
        opts = ("--after", after) if after is not None else ()
        page = json.loads(run(*args, "--limit", "1000", *opts))
        stitched.extend(page["branches"])
        pages += 1
        after = page["next_after"]
        if after is None:
            break
    assert stitched == rows
    print(json.dumps({
        "qoi_git": a.git_pin, "refs": len(rows), "exact_native_pages": pages,
        "small_count": wanted, "independent_git_names": True, "original_git_owner_offline": True,
        "stitched_rows_equal_full_listing": True,
        "full_median_seconds": median(p["full"]["seconds"] for p in samples),
        "page_median_seconds": median(p["page"]["seconds"] for p in samples),
        "samples": samples,
    }, sort_keys=True))
