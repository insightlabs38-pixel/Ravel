#!/usr/bin/env python3
"""Review 2,200 explicit paths on real independent Ravel and QOI histories."""
import argparse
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
a = p.parse_args()
binary, engine, codec_git = (x.resolve(strict=True) for x in (a.ravel, a.engine_git, a.codec_git))


def call(at, *args, source=None, denied=False):
    out = subprocess.run(
        [binary, "--at", at, "--json", *args], input=source, capture_output=True, timeout=300
    )
    if denied:
        assert out.returncode, args
        return out.stderr.decode(errors="replace")
    if out.returncode:
        raise RuntimeError(f"{args}: {out.stderr.decode(errors='replace')}")
    return json.loads(out.stdout)


def commit(repo, label):
    call(repo, "add", "--recursive", "review-grid")
    return call(repo, "commit", "-m", label, "--author-name", "Fixture",
                "--author-email", "fixture@example.test")["commit"]


with tempfile.TemporaryDirectory(prefix="ravel-wide-review-") as folder:
    root = Path(folder)
    app, codec, project = (root / name for name in ("app", "codec", "project"))
    owners = (("app", "source/app", app, engine, a.engine_commit),
              ("codec", "source/codec", codec, codec_git, a.codec_commit))
    originals = {}
    paths = [f"review-grid/{n:04}.txt" for n in range(1101)]
    for name, _, repo, source, head in owners:
        call(root, "git", "import", source, "--from-commit", head, "--preserve-signed",
             "--compact-blobs", "--group-metadata", "--checkout", "--into", repo)
        (repo / "review-grid").mkdir()
        for n, path in enumerate(paths):
            (repo / path).write_text(f"{name} released record {n}\n", encoding="utf-8")
        originals[name] = commit(repo, f"Seed literal {name} review paths")
    project.mkdir()
    call(project, "project", "init", "literal-independent-review")
    updated = {}
    selected = paths[:1100]
    expected = []
    all_changes = []
    for name, mount, repo, _, _ in owners:
        call(project, "project", "component", "add", name, "--repo", repo, "--mount", mount)
    old = call(project, "project", "snapshot", "create")["snapshot"]["id"]
    for i, (name, mount, repo, git_source, _) in enumerate(owners):
        changed = paths[i * 13:1100:37] + [paths[-1]]
        for path in changed:
            (repo / path).write_text(f"{name} updated record {path}\n", encoding="utf-8")
        updated[name] = commit(repo, f"Advance selected and omitted {name} paths")
        expected.extend(f"{mount}/{path}" for path in changed[:-1])
        all_changes.extend(f"{mount}/{path}" for path in changed)
        fmt = subprocess.check_output(["git", "-C", git_source, "rev-parse", "--show-object-format"],
                                      text=True).strip()
        exact_git = root / f"review-{name}.git"
        call(repo, "git", "export", "--from", "@", "--algorithm", fmt, "--packed", "--into", exact_git)
        names = subprocess.check_output(
            ["git", "-C", exact_git, "diff-tree", "--no-commit-id", "-r", "--name-only",
             "-z", "HEAD^", "HEAD"]
        ).split(b"\0")
        assert sorted(data.decode() for data in names if data) == sorted(changed)
        one_owner = ("\r\n".join(selected) + "\r\n").encode()
        own = call(repo, "diff", "--from", originals[name], "--to", updated[name], "--name-only",
                   "--paths-from", "-", "--paths-byte-budget", str(len(one_owner)), source=one_owner)
        assert own["paths"] == sorted(changed[:-1]) and own["payload_verified"] is False
    now = call(project, "project", "snapshot", "create", "--pin", "app=@", "--pin", "codec=@")["snapshot"]["id"]
    split = {name: [f"{mount}/{path}" for path in selected] for name, mount, *_ in owners}
    picked = split["app"] + split["codec"]
    assert len(picked) == 2200 and len(set(picked)) == 2200
    manifest = root / "work-review-paths.txt"
    literal = ("\r\n".join(picked) + "\r\n").encode()
    manifest.write_bytes(literal)
    common = ("project", "snapshot", "diff", old, now, "--name-only")
    denied = call(project, *common, "--paths-from", manifest, "--paths-byte-budget",
                  str(len(literal) - 1), denied=True)
    assert "path manifest exceeds --paths-byte-budget" in denied
    assert call(project, *common)["diff"]["paths"] == sorted(all_changes)
    response = call(project, *common, "--paths-from", manifest, "--paths-byte-budget",
                    str(len(literal)))["diff"]
    assert response["paths"] == sorted(expected) and response["payload_verified"] is False
    codec.rename(root / "codec-offline")
    one = ("\n".join(split["app"]) + "\n").encode()
    app_only = call(project, *common, "--paths-from", "-", source=one)["diff"]
    assert app_only["paths"] == sorted(path for path in expected if path.startswith("source/app/"))
    assert app_only["from"] == old and app_only["to"] == now
    assert call(project, "project", "snapshot", "show")["snapshot"]["id"] == now
    print(json.dumps({
        "ravel_git": a.engine_commit, "qoi_git": a.codec_commit,
        "from": old, "to": now, "explicit_selected_paths": len(picked),
        "input_crlf_bytes": len(literal), "whole_changed_paths": len(all_changes),
        "selected_changed_paths": len(expected), "exact_scoped_with_other_owner_offline": len(app_only["paths"]),
        "independent_git_matched_both_histories": True, "standalone_manifest_matched_both": True,
        "one_byte_short_refused": True, "payload_verified": False,
    }, sort_keys=True))
