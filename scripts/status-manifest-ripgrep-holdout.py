#!/usr/bin/env python3
"""Compare one path-manifest status with ordinary disjoint scopes on ripgrep."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

if len(sys.argv) != 4:
    raise SystemExit("usage: SCRIPT ORDINARY_BINARY MANIFEST_BINARY RIPGREP_LOCAL_GIT")
old, new, source = [str(Path(arg).resolve()) for arg in sys.argv[1:]]
os.environ.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)

def run(*args, **kwargs):
    result = subprocess.run(args, capture_output=True, **kwargs)
    if result.returncode:
        raise RuntimeError(f"{args}: {result.stderr.decode(errors='replace')}")
    return result.stdout

def cli(binary, at, *args, **kwargs):
    return json.loads(run(binary, "--json", "--at", str(at), *args, **kwargs))

def records(response):
    return {row["path"]: row for row in response["paths"]}

git_head = run("git", "-C", source, "rev-parse", "HEAD").decode().strip()
git_paths = run("git", "-C", source, "ls-tree", "-r", "-z", git_head)
paths = sorted(row.split(b"\t", 1)[1].decode() for row in git_paths.split(b"\0")
               if row and row.startswith((b"100644 blob ", b"100755 blob ")))
selected = sorted(paths[::2])
assert len(selected) > 96
with tempfile.TemporaryDirectory(prefix=".ravel-manifest-ripgrep-", dir=".") as tmp:
    checkout = Path(tmp).resolve() / "native"
    snapshot = Path(tmp).resolve() / "source"
    snapshot.mkdir()
    archive = subprocess.Popen(["git", "-C", source, "archive", git_head], stdout=subprocess.PIPE)
    subprocess.run(["tar", "-xf", "-", "-C", str(snapshot)], stdin=archive.stdout, check=True)
    assert archive.wait() == 0
    omitted_links = []
    for path in snapshot.rglob("*"):
        if path.is_symlink():
            omitted_links.append(str(path.relative_to(snapshot)))
            path.unlink()
    run("git", "-C", str(snapshot), "init", "--object-format=sha1", "--initial-branch=main")
    run("git", "-C", str(snapshot), "add", "-f", ".")
    run("git", "-C", str(snapshot), "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
        "-c", "commit.gpgsign=false", "commit", "-qm", "real ripgrep source for selector exercise")
    fixture_tip = run("git", "-C", str(snapshot), "rev-parse", "HEAD").decode().strip()
    cli(old, tmp, "git", "import", str(snapshot), "--from-commit", fixture_tip, "--checkout", "--into", str(checkout))
    for path in paths:
        with (checkout / path).open("ab") as out:
            out.write(b"\n# local scope fixture\n")
    args = ["status", "--tracked-only"]
    before = time.perf_counter_ns()
    full = records(cli(old, checkout, *args))
    whole_ms = (time.perf_counter_ns() - before) / 1e6
    before = time.perf_counter_ns()
    chunks = {}
    for i in range(0, len(selected), 32):
        extra = []
        for p in selected[i:i+32]:
            extra.extend(("--path", p))
        chunks.update(records(cli(old, checkout, *args, *extra)))
    chunks_ms = (time.perf_counter_ns() - before) / 1e6
    before = time.perf_counter_ns()
    data = "\n".join(reversed(selected)).encode()
    with_manifest = records(cli(new, checkout, *args, "--paths-from", "-", "--paths-byte-budget",
                                str(len(data)), input=data))
    manifest_ms = (time.perf_counter_ns() - before) / 1e6
    assert with_manifest == chunks == {p: full[p] for p in selected}
    print(json.dumps({"ripgrep_git_head":git_head, "fixture_git_head":fixture_tip, "omitted_symbolic_links":sorted(omitted_links),
          "edited_tracked_paths":len(paths),
          "literal_manifest_paths":len(selected), "manifest_bytes":len(data),
          "exact_scope_equal_to_ordinary_status":True, "whole_ms":whole_ms,
          "split_scopes_ms":chunks_ms, "single_manifest_ms":manifest_ms}, separators=(",",":")))
