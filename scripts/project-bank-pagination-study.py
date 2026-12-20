#!/usr/bin/env python3
"""Compare immutable page rewrite on a local Git history as an ID-distribution proxy."""
import argparse
import collections
import hashlib
import json
import subprocess

def git(repo, *args):
    return subprocess.check_output(["git", "-C", repo, *args])

def packed(items, width):
    return tuple(tuple(items[i : i + width]) for i in range(0, len(items), width))

def prefix(items):
    buckets = collections.defaultdict(list)
    for oid in items:
        buckets[oid[:2]].append(oid)
    return tuple(tuple(rows) for rows in buckets.values())

def compare(before, after):
    left = {hashlib.sha256(b"\n".join(page)).digest() for page in before}
    return {
        "previous_pages": len(before),
        "current_pages": len(after),
        "current_max_rows": max(map(len, after), default=0),
        "unchanged_pages": sum(hashlib.sha256(b"\n".join(page)).digest() in left for page in after),
    }

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("repository")
p.add_argument("old")
p.add_argument("new")
a = p.parse_args()
def inventory(ref):
    commit = git(a.repository, "rev-parse", "--verify", ref + "^{commit}").strip()
    rows = sorted(set(git(a.repository, "rev-list", "--objects", "--no-object-names", commit.decode()).splitlines()))
    return commit.decode(), rows
left_tip, before = inventory(a.old)
right_tip, after = inventory(a.new)
added = sorted(set(after).difference(before))
removed = sorted(set(before).difference(after))
one_edit = sorted([*before, added[len(added) // 2]]) if added else before
result = {
    "scope": "Git object IDs as a partitioning proxy, not native S3 timing",
    "old": left_tip, "new": right_tip,
    "old_objects": len(before), "new_objects": len(after),
    "added": len(added), "removed": len(removed),
    "v1_v2_row_limit": 131072,
    "fixed_prefix_whole_update": compare(prefix(before), prefix(after)),
    "fixed_count_whole_update": compare(packed(before, 2048), packed(after, 2048)),
    "fixed_prefix_one_added": compare(prefix(before), prefix(one_edit)),
    "fixed_count_one_added": compare(packed(before, 2048), packed(one_edit, 2048)),
    "additive_overlay_rows": len(added),
    "additive_overlay_pages": len(packed(added, 2048)),
}
print(json.dumps(result, indent=2, sort_keys=True))
