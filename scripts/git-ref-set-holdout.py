#!/usr/bin/env python3
"""Round-trip explicitly named real Git refs without keeping source refs."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("ravel", type=Path)
parser.add_argument("source", type=Path)
parser.add_argument("scratch", type=Path)
parser.add_argument("--head", required=True)
parser.add_argument("--branch", action="append", required=True)
parser.add_argument("--tag", action="append", default=[])
parser.add_argument("--ravel-capture", action="store_true")
args = parser.parse_args()

env = {**os.environ, "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}
ravel = args.ravel.resolve()


def run(*argv):
    return subprocess.check_output(argv, env=env, text=True).strip()


def git(directory, *argv):
    return run("git", "-C", directory, *argv)


with tempfile.TemporaryDirectory(prefix="ravel-pinned-real-", dir=args.scratch) as folder:
    root = Path(folder)
    private = root / "source.git"
    run("git", "clone", "--quiet", "--mirror", "--no-hardlinks", args.source.resolve(), private)
    algorithm = git(private, "rev-parse", "--show-object-format")
    manifest = {"schema": 1, "algorithm": algorithm, "head": args.head}
    refs = {}
    for key, namespace, names in (("branches", "heads", args.branch), ("tags", "tags", args.tag)):
        manifest[key] = []
        for name in names:
            ref = f"refs/{namespace}/{name}"
            oid = git(private, "show-ref", "--verify", "--hash", ref)
            refs[ref] = oid
            manifest[key].append({"name": name, "oid": oid})
    before = git(private, "rev-list", "--parents", *refs).splitlines()
    if args.ravel_capture:
        capture_args = [ravel, "git", "capture-ref-set", private, "--head", args.head]
        for name in args.branch:
            capture_args += ["--branch", name]
        for name in args.tag:
            capture_args += ["--tag", name]
        captured = json.loads(run(*capture_args))
        for namespace in ("branches", "tags"):
            manifest[namespace].sort(key=lambda pin: pin["name"])
        assert captured == manifest
        manifest = captured
    path = root / "refs.json"
    path.write_text(json.dumps(manifest) + "\n")
    # Keep the disposable object database, but remove all advertised branch
    # and tag refs and point HEAD to a ref that does not exist.
    for name in git(private, "for-each-ref", "--format=%(refname)").splitlines():
        git(private, "update-ref", "--no-deref", "-d", name)
    git(private, "symbolic-ref", "HEAD", "refs/heads/ravel-holdout-unborn")
    assert not git(private, "for-each-ref")
    native = root / "native"
    result = json.loads(run(ravel, "--json", "git", "import", private, "--ref-set", path,
                            "--preserve-signed", "--preserve-encoding", "--preserve-gitlinks",
                            "--preserve-object-tags", "--compact-blobs", "--into", native))["import"]
    private.rename(root / "offline.git")
    verification = json.loads(run(ravel, "--json", "--at", native, "verify", "--deep"))
    returned = root / "returned.git"
    run(ravel, "--at", native, "git", "export", "--algorithm", algorithm, "--into", returned)
    assert git(returned, "symbolic-ref", "HEAD") == f"refs/heads/{args.head}"
    readback = dict(line.split() for line in git(returned, "for-each-ref",
                                               "--format=%(refname) %(objectname)").splitlines())
    assert readback == refs
    after = git(returned, "rev-list", "--parents", *refs).splitlines()
    assert sorted(before) == sorted(after)
    git(returned, "fsck", "--strict")
    print(json.dumps({"manifest": manifest, "commit_count": len(before),
                      "refs_exact": True, "ordered_parents_exact": True, "fsck_strict": True,
                      "manifest_captured_by_ravel": args.ravel_capture,
                      "mapped_objects": result["mapped_objects"],
                      "verification": verification["verification"]}, sort_keys=True))
