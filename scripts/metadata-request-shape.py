#!/usr/bin/env python3
"""Measure typed Git object inventory, a workload proxy for packed bank metadata."""
import argparse
import collections
import json
import subprocess

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("git_directory")
p.add_argument("tip")
args = p.parse_args()
def git(*cmd, input=None):
    return subprocess.check_output(["git", "-C", args.git_directory, *cmd], input=input)

tip = git("rev-parse", "--verify", args.tip + "^{commit}").decode().strip()
ids = git("rev-list", "--objects", "--no-object-names", tip)
rows = git("cat-file", "--batch-check=%(objectname) %(objecttype) %(objectsize)", input=ids)
counts, sizes, bins = collections.Counter(), collections.Counter(), collections.Counter()
hist = collections.Counter()
for raw in rows.splitlines():
    ident, kind, byte_count = raw.decode().split()
    size = int(byte_count)
    counts[kind] += 1
    sizes[kind] += size
    if kind in {"commit", "tree"}:
        bins[ident[:2]] += size
        hist["at_most_4K" if size <= 4096 else "above_4K"] += 1
ordered = sorted(bins.values())
summary = {
    "scope": "Git wire inventory as an S3 workload model; not native Ravel throughput",
    "tip": tip,
    "typed_counts": dict(counts),
    "typed_logical_bytes": dict(sizes),
    "metadata_sizes": dict(hist),
    "metadata_prefix_partitions": len(bins),
    "max_metadata_prefix_payload": max(ordered, default=0),
    "median_metadata_prefix_payload": ordered[len(ordered) // 2] if ordered else 0,
    "one_request_per_metadata_body": counts["commit"] + counts["tree"],
    "optimistic_one_request_per_metadata_prefix": len(bins),
}
print(json.dumps(summary, indent=2, sort_keys=True))
