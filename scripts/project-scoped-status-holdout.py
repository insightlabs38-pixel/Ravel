#!/usr/bin/env python3
"""Review exact working and staged paths on real independently pinned repositories."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import tempfile

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("ravel", type=Path)
p.add_argument("engine_git", type=Path)
p.add_argument("engine_pin")
p.add_argument("qoi_git", type=Path)
p.add_argument("qoi_pin")
a = p.parse_args()
binary, engine_git, qoi_git = (item.resolve(strict=True) for item in (a.ravel, a.engine_git, a.qoi_git))


def call(at, *args, source=None, denied=False):
    output = subprocess.run([binary, "--at", at, "--json", *args], input=source, capture_output=True, timeout=200)
    if denied:
        assert output.returncode, args
        return output.stderr
    if output.returncode:
        raise RuntimeError(f"{args}: {output.stderr.decode(errors='replace')}")
    return json.loads(output.stdout)


with tempfile.TemporaryDirectory(prefix="ravel-scoped-status-") as folder:
    root = Path(folder)
    project = root / "review"
    project.mkdir()
    call(project, "project", "init", "release-review")
    for name, source, git_pin in (("engine", engine_git, a.engine_pin), ("codec", qoi_git, a.qoi_pin)):
        call(root, "git", "import", source, "--from-commit", git_pin, "--into", root / name, "--checkout",
             "--checkout-safe-links", "--compact-blobs", "--group-metadata")
        call(project, "project", "component", "add", name, "--repo", root / name, "--mount", f"source/{name}")
    snapshot = call(project, "project", "snapshot", "create")["snapshot"]["id"]
    call(project, "project", "workspace", "create", "baseline", "--from", snapshot)
    engine, codec = root / "engine", root / "codec"
    original_head = call(engine, "show", "@")["id"]
    for owner, name, addition in (
        (engine, "README.md", b"\nReviewed staged note.\n"),
        (engine, "Cargo.toml", b"\n# Another uncommitted file.\n"),
        (engine, "Cargo.lock", b"\n# Outside the selected scope.\n"),
        (codec, "qoi.h", b"\n/* Outside the selected owner. */\n"),
    ):
        with (owner / name).open("ab") as body:
            body.write(addition)
    call(engine, "add", "README.md")
    with (engine / "README.md").open("ab") as body:
        body.write(b"\nA separate working edit.\n")
    (engine / "scope-evidence").mkdir()
    (engine / "scope-evidence" / "fresh.txt").write_bytes(b"new untracked literal\n")

    full = call(project, "project", "workspace", "status", "baseline")["components"]
    previous = next(item for item in full if item["name"] == "engine")
    assert next(item for item in full if item["name"] == "codec")["paths"]
    names = ["README.md", "Cargo.toml", "scope-evidence/fresh.txt"]
    names += [f"scope-evidence/not-present/{i:04}.txt" for i in range(2197)]
    relative = ("\r\n".join(names) + "\r\n").encode()
    mounted = ("\r\n".join(f"source/engine/{name}" for name in names) + "\r\n").encode()
    codec.rename(root / "codec-offline")
    args = ("project", "workspace", "status", "baseline", "--paths-from", "-")
    expected = [item for item in previous["paths"] if item["path"] in names]
    assert len(expected) == 3
    rejected = call(project, *args, "--paths-byte-budget", str(len(mounted) - 1), source=mounted, denied=True)
    assert b"path manifest exceeds" in rejected
    report = call(project, *args, "--paths-byte-budget", str(len(mounted)), source=mounted)
    assert report["workspace"]["snapshot"] == snapshot and report["selected_prefixes"] == len(names)
    assert len(report["components"]) == 1 and report["components"][0]["paths"] == expected
    assert report["components"][0]["head"] == original_head
    single = call(engine, "status", "--paths-from", "-", source=relative)
    assert single["paths"] == expected
    assert call(project, "project", "snapshot", "show")["snapshot"]["id"] == snapshot
    assert call(engine, "show", "@")["id"] == original_head
    print(json.dumps({
        "ravel_git": a.engine_pin, "qoi_git": a.qoi_pin, "snapshot": snapshot,
        "scoped_literal_prefixes": len(names), "crlf_input_sha256": sha256(mounted).hexdigest(),
        "scope_matches_standalone_and_full_status": True, "staged_working_untracked_rows": expected,
        "other_dirty_owner_offline": True, "one_byte_short_refused": True,
        "original_project_and_owner_heads_unchanged": True,
    }, sort_keys=True))
