#!/usr/bin/env python3
"""Measure cold selected-path pack amplification using an exact local Git closure."""
import argparse
import collections
import json
import pathlib
import subprocess

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("git_directory")
p.add_argument("tip")
p.add_argument("path", nargs="+")
args = p.parse_args()
def git(*cmd, input=None):
    return subprocess.check_output(["git", "-C", args.git_directory, *cmd], input=input)

tip = git("rev-parse", "--verify", args.tip + "^{commit}").decode().strip()
root = git("rev-parse", tip + "^{tree}").decode().strip()
heads = git("rev-list", "--objects", "--no-object-names", tip)
rows = git("cat-file", "--batch-check=%(objectname) %(objecttype) %(objectsize)", input=heads)
prefix = collections.Counter()
metadata = {}
for raw in rows.splitlines():
    ident, kind, byte_count = raw.decode().split()
    if kind in {"commit", "tree"}:
        amount = int(byte_count)
        prefix[ident[:2]] += amount
        metadata[ident] = amount

out = []
for path in args.path:
    relative = pathlib.PurePosixPath(path)
    assert not relative.is_absolute() and all(x not in {"", "..", "."} for x in relative.parts)
    leaf = git("rev-parse", "--verify", f"{tip}:{relative}").decode().strip()
    ids = [tip, root]
    for depth in range(1, len(relative.parts)):
        part = "/".join(relative.parts[:depth])
        ids.append(git("rev-parse", "--verify", f"{tip}:{part}").decode().strip())
    touched = {oid[:2] for oid in ids}
    exact = sum(metadata[oid] for oid in ids)
    whole = sum(prefix[key] for key in touched)
    out.append({
        "path": path, "leaf": leaf, "typed_metadata_objects": len(ids),
        "metadata_payload_bytes": exact, "whole_prefix_payload_bytes": whole,
        "required_prefixes": len(touched), "logical_amplification": round(whole / exact, 2)
    })
print(json.dumps({
    "scope": "Git metadata wire model; excludes indexes, caches, transport, and timing",
    "tip": tip,
    "cases": out,
}, indent=2, sort_keys=True))
