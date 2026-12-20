#!/usr/bin/env python3
"""Compare an independent Git native tip with a fresh Ravel linked export."""
import json
import os
import stat
import subprocess
import sys
import tempfile
from pathlib import Path

binary, repo = (Path(x).resolve(strict=True) for x in sys.argv[1:3])
pin = sys.argv[3]
env = {**os.environ, "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}

def run(*args, okay=True):
    result = subprocess.run(args, capture_output=True, env=env)
    assert (result.returncode == 0) == okay, (args, result.stderr.decode(errors="replace"))
    return result.stdout

with tempfile.TemporaryDirectory(prefix="ravel-linked-export-") as tmp:
    scratch = Path(tmp)
    source = scratch / "source"
    run("git", "init", "--bare", "--initial-branch=main",
        "--object-format=" + run("git", "-C", repo, "rev-parse", "--show-object-format").decode().strip(), source)
    run("git", "-C", source, "fetch", "--no-tags", repo, f"{pin}:refs/heads/main")
    native = scratch / "native"
    import_receipt = json.loads(run(binary, "--json", "git", "import", source, "--into", native))
    mapped = json.loads(run(binary, "--at", native, "--json", "git", "map", pin))["native"]
    plain = scratch / "plain"
    run(binary, "--at", native, "materialize", mapped, "--into", plain, okay=False)
    assert not plain.exists()
    receipt = json.loads(run(binary, "--at", native, "--json", "materialize", mapped,
                             "--into", plain, "--safe-links"))["linked_export"]
    rows = run("git", "-C", source, "ls-tree", "-r", "-z", pin).split(b"\0")[:-1]
    records, path_modes = [], {}
    for row in rows:
        header, encoded = row.split(b"\t", 1)
        mode, kind, object_id = header.split()
        assert kind == b"blob"
        name = os.fsdecode(encoded)
        records.append((name, mode, object_id))
        path_modes[name] = mode
    values = iter(records)
    batch = subprocess.Popen(["git", "-C", source, "cat-file", "--batch"], stdin=subprocess.PIPE,
                             stdout=subprocess.PIPE, env=env)
    assert batch.stdin is not None and batch.stdout is not None
    links = []
    for name, mode, object_id in values:
        batch.stdin.write(object_id + b"\n")
        batch.stdin.flush()
        proof_id, kind, size = batch.stdout.readline().split()
        assert proof_id == object_id and kind == b"blob"
        expected = batch.stdout.read(int(size))
        assert batch.stdout.read(1) == b"\n"
        path = plain / name
        observed = path.lstat().st_mode
        if mode == b"120000":
            assert stat.S_ISLNK(observed) and os.fsencode(os.readlink(path)) == expected
            assert path.resolve(strict=True).is_relative_to(plain)
            links.append((name, os.fsdecode(expected)))
        else:
            assert stat.S_ISREG(observed)
            assert bool(observed & 0o111) == (mode == b"100755")
            assert path.read_bytes() == expected
    batch.stdin.close()
    assert batch.wait(timeout=10) == 0
    disk = set()
    for root, dirs, files in os.walk(plain, followlinks=False):
        for name in dirs + files:
            path = Path(root) / name
            if path.is_symlink() or path.is_file():
                disk.add(path.relative_to(plain).as_posix())
    assert disk == set(path_modes)
    assert links and receipt["links"] == len(links) and receipt["files"] + len(links) == len(disk)
    assert json.loads(run(binary, "--at", native, "--json", "git", "map", pin))["native"] == mapped
    print(json.dumps({"git":pin,"native":mapped,"import":import_receipt["import"],
                      "verified_files_and_links":len(disk),"links":links,
                      "legacy_export_refused": True}, sort_keys=True))
