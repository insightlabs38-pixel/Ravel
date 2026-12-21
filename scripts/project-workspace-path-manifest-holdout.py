#!/usr/bin/env python3
"""Export thousands of exact mounted files from a bounded Project selection."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("ravel", type=Path)
p.add_argument("engine_git", type=Path)
p.add_argument("engine_commit")
p.add_argument("codec_git", type=Path)
p.add_argument("codec_commit")
p.add_argument("--per-owner", type=int, default=1536)
a = p.parse_args()
assert 1024 < a.per_owner <= 60_000
binary = a.ravel.resolve(strict=True)

with tempfile.TemporaryDirectory(prefix="ravel-workspace-file-manifest-") as temp:
    root = Path(temp)
    project = root / "project"
    project.mkdir()

    def r(at, *args, reject=None):
        out = subprocess.run([binary, "--at", at, "--json", *map(str, args)],
                             capture_output=True, timeout=360)
        if reject is not None:
            assert out.returncode and reject.encode() in out.stderr, out.stderr
            return
        if out.returncode:
            raise RuntimeError(f"{args!r}: {out.stderr.decode(errors='replace')}")
        return json.loads(out.stdout)

    r(project, "project", "init", "bulk-file-scope")
    identity = ("--author-name", "Fixture", "--author-email", "fixture@example.test")
    paths = {}
    for name, donor, commit in (("engine", a.engine_git, a.engine_commit),
                                ("codec", a.codec_git, a.codec_commit)):
        owner = root / name
        r(root, "git", "import", donor.resolve(strict=True), "--from-commit", commit,
          "--preserve-signed", "--compact-blobs", "--group-metadata", "--checkout", "--into", owner)
        manifest_dir = owner / "file-manifest-holdout"
        manifest_dir.mkdir()
        for index in range(a.per_owner + 1):
            leaf = f"{index:06d}.txt"
            content = f"{name}: exact logical path {index}\n".encode()
            (manifest_dir / leaf).write_bytes(content)
            if index < a.per_owner:
                paths[f"code/{name}/{manifest_dir.name}/{leaf}"] = content
        (owner / "omitted.txt").write_text("not selected")
        r(owner, "add", "--recursive", manifest_dir.name)
        r(owner, "add", "omitted.txt")
        r(owner, "commit", "-m", "Exact bulk mounted selection fixture", *identity)
        r(project, "project", "component", "add", name, "--repo", owner,
          "--mount", f"code/{name}")
    offline = root / "omitted-owner"
    offline.mkdir()
    r(offline, "init")
    (offline / "proof").write_bytes(b"independent unselected source")
    r(offline, "add", "proof")
    r(offline, "commit", "-m", "Unselected Project owner", *identity)
    r(project, "project", "component", "add", "unused", "--repo", offline, "--mount", "unused")
    snapshot = r(project, "project", "snapshot", "create")["snapshot"]["id"]
    r(project, "project", "workspace", "create", "checked", "--from", snapshot)
    offline.rename(root / "temporarily-offline")
    dirty_path = next(iter(paths))
    (root / dirty_path.removeprefix("code/")).write_bytes(b"not committed")
    manifest = root / "paths.txt"
    output = root / "selected"
    request = ("project", "workspace", "materialize", "checked")

    direct = [arg for name in list(paths)[:1025] for arg in ("--select", name)]
    r(project, *request, "--into", output, *direct, reject="select 1–1024 exact Project paths")
    assert not output.exists()
    manifest.write_bytes("\r\n".join(reversed(list(paths))).encode())
    payload = manifest.stat().st_size
    base = (*request, "--paths-from", manifest)
    r(project, *base, "--paths-byte-budget", payload - 1, "--into", output,
      reject="path manifest exceeds")
    assert not output.exists()
    bulk = r(project, *base, "--paths-byte-budget", payload, "--into", output)["workspace_export"]
    assert bulk["snapshot"] == snapshot and bulk["manifest_selection"]["paths"] == len(paths)
    assert sorted(p.relative_to(output).as_posix() for p in output.rglob("*") if p.is_file()) == sorted(paths)
    assert not (output / ".ravel-project").exists()
    digest = hashlib.sha256()
    for path, expected in sorted(paths.items()):
        result = (output / path).read_bytes()
        assert result == expected
        digest.update(path.encode() + b"\0" + result)
    manifest.write_text("\n".join([*paths, "code/codec/not-present"]))
    missing = root / "missing"
    r(project, *base, "--into", missing, reject="path not found")
    assert not missing.exists()
    print(json.dumps({
        "snapshot": snapshot, "source_engine_git": a.engine_commit, "source_codec_git": a.codec_commit,
        "exact_selected_paths": len(paths), "path_file_bytes": payload,
        "exact_output_file_digest": digest.hexdigest(), "selection": bulk["manifest_selection"],
        "unselected_owner_unavailable": True, "no_native_worktree_metadata": True,
        "missing_path_and_short_budget_left_no_destination": True,
    }, sort_keys=True))
