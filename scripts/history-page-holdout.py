#!/usr/bin/env python3
"""Stream matching first-parent history pages and check exact immutable order."""
import argparse
import json
from pathlib import Path
import subprocess
import tempfile

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("ravel", type=Path)
p.add_argument("git", type=Path)
p.add_argument("revision")
p.add_argument("path")
p.add_argument("scratch", type=Path)
p.add_argument("--scan-budget", type=int, default=19)
p.add_argument("--limit", type=int, default=8)
args = p.parse_args()
binary = args.ravel.resolve()


def run(*argv):
    return subprocess.check_output(argv, text=True).strip()


with tempfile.TemporaryDirectory(prefix="ravel-history-page-", dir=args.scratch) as folder:
    native = Path(folder) / "native"
    tip = run("git", "-C", args.git, "rev-parse", "--verify", f"{args.revision}^{{commit}}")
    run(binary, "git", "import", args.git, "--from-commit", tip, "--preserve-signed",
        "--preserve-encoding", "--preserve-gitlinks", "--compact-blobs", "--into", native)

    def ravel(*argv):
        return json.loads(run(binary, "--json", "--at", native, *argv))

    def map_git(oid):
        return ravel("git", "map", oid)["native"]

    native_tip = map_git(tip)
    expected = run("git", "-C", args.git, "log", "--first-parent", "--format=%H",
                   tip, "--", args.path).splitlines()
    assert expected, "choose a path with real history"
    want = [map_git(oid) for oid in expected]
    whole = ravel("log", "--limit", "10000", "--path", args.path, "--from", native_tip)
    assert [row["id"] for row in whole["commits"]] == want
    seen = set()
    actual = []
    examined = empty = 0
    anchor = native_tip
    while anchor is not None:
        assert anchor not in seen
        seen.add(anchor)
        output = ravel("log", "--path", args.path, "--from", anchor, "--scan-budget",
                       str(args.scan_budget), "--limit", str(args.limit))
        page = output["page"]
        assert page["anchor"] == anchor
        assert 0 < page["examined"] <= args.scan_budget
        assert len(output["commits"]) <= args.limit
        examined += page["examined"]
        empty += not output["commits"]
        actual.extend(row["id"] for row in output["commits"])
        anchor = page["next_anchor"]
    total = int(run("git", "-C", args.git, "rev-list", "--first-parent", "--count", tip))
    assert examined == total
    assert actual == want
    print(json.dumps({"tip": tip, "path": args.path, "first_parent_commits": examined,
                      "matched_commits": len(actual), "pages": len(seen), "empty_pages": empty,
                      "native_unpaged_and_git_exact": True, "scan_budget": args.scan_budget,
                      "row_budget": args.limit}, sort_keys=True))
