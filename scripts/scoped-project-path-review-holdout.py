#!/usr/bin/env python3
"""Review exact changed paths across real Ravel/QOI histories with an owner offline."""
import argparse
import json
from pathlib import Path
import subprocess
import tempfile
import time

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("ravel", type=Path)
p.add_argument("engine_git", type=Path)
p.add_argument("engine_commit")
p.add_argument("codec_git", type=Path)
p.add_argument("codec_commit")
a = p.parse_args()
binary, engine_git, codec_git = (
    file.resolve(strict=True) for file in (a.ravel, a.engine_git, a.codec_git)
)


def invoke(at, *args):
    result = subprocess.run(
        [binary, "--at", at, "--json", *args], capture_output=True, timeout=300
    )
    if result.returncode:
        raise RuntimeError(f"{args}: {result.stderr.decode(errors='replace')}")
    return json.loads(result.stdout)


def commit(owner, files):
    for path in files:
        with (owner / path).open("ab") as contents:
            contents.write(b"\n# Ravel literal-path review qualification\n")
    invoke(owner, "add", *files)
    return invoke(
        owner, "commit", "-m", "Qualify path inventory without loading bodies",
        "--author-name", "Fixture", "--author-email", "fixture@example.test"
    )["commit"]


with tempfile.TemporaryDirectory(prefix="ravel-scoped-path-review-") as tmp:
    root = Path(tmp)
    app, codec, project = (root / name for name in ("app", "codec", "project"))
    for owner, source, commit_id in (
        (app, engine_git, a.engine_commit), (codec, codec_git, a.codec_commit)
    ):
        invoke(root, "git", "import", source, "--from-commit", commit_id, "--preserve-signed",
               "--compact-blobs", "--group-metadata", "--checkout", "--into", owner)
    project.mkdir()
    invoke(project, "project", "init", "offline-review")
    for name, mount, owner in (("app", "repo/app", app), ("codec", "codec", codec)):
        invoke(project, "project", "component", "add", name, "--repo", owner, "--mount", mount)
    old = invoke(project, "project", "snapshot", "create")["snapshot"]["id"]
    selected = sorted(str(path.relative_to(app)) for path in (app / "scripts").glob("*.py")
                      if path.is_file() and not path.is_symlink())[:26]
    omitted = sorted(str(path.relative_to(app)) for path in (app / "docs").rglob("*.md")
                     if path.is_file() and not path.is_symlink())[:13]
    codec_changed = sorted(str(path.relative_to(codec)) for path in codec.iterdir()
                           if path.is_file() and not path.is_symlink())[:4]
    assert len(selected) >= 20 and len(omitted) == 13 and len(codec_changed) == 4
    app_tip = commit(app, selected + omitted)
    codec_tip = commit(codec, codec_changed)
    now = invoke(
        project, "project", "snapshot", "create", "--pin", "app=@", "--pin", "codec=@"
    )["snapshot"]["id"]
    args = ("project", "snapshot", "diff", old, now)

    def collect(*flags):
        start = time.monotonic()
        diff = invoke(project, *args, *flags)["diff"]
        return diff, (time.monotonic() - start) * 1000

    expected = sorted(["repo/app/" + path for path in selected + omitted]
                      + ["codec/" + path for path in codec_changed])
    detailed, _ = collect()
    names, _ = collect("--name-only")
    assert [row["path"] for row in detailed["paths"]] == expected
    assert names["paths"] == expected and names["payload_verified"] is False
    def git_paths(owner, original, mount):
        algorithm = subprocess.check_output(
            ["git", "-C", original, "rev-parse", "--show-object-format"], text=True
        ).strip()
        portable = root / f"review-{owner.name}.git"
        invoke(owner, "git", "export", "--from", "@", "--algorithm", algorithm, "--packed",
               "--into", portable)
        diff = subprocess.check_output(
            ["git", "-C", portable, "diff-tree", "--no-commit-id", "--name-only",
             "-r", "-z", "HEAD^", "HEAD"]
        )
        return [mount + "/" + path.decode() for path in diff.split(b"\0") if path]

    assert sorted(git_paths(app, engine_git, "repo/app") + git_paths(codec, codec_git, "codec")) == expected
    codec.rename(root / "offline-codec")
    focused, elapsed = collect("--name-only", "--path", "repo/app/scripts")
    assert focused["paths"] == ["repo/app/" + path for path in selected]
    assert focused["payload_verified"] is False
    assert invoke(project, "project", "snapshot", "show")["snapshot"]["id"] == now
    assert invoke(app, "show", "@")["id"] == app_tip
    print(json.dumps({
        "ravel_git": a.engine_commit, "qoi_git": a.codec_commit,
        "native_app_head": app_tip, "native_qoi_head": codec_tip,
        "from": old, "to": now, "full_exact_changed_paths": len(expected),
        "scoped_exact_changed_paths": len(selected),
        "omitted_paths_in_selected_owner": len(omitted),
        "offline_other_owner_changed_paths": len(codec_changed),
        "matches_detailed_review_before_other_owner_went_offline": True,
        "independent_git_diff_tree_changed_paths": len(expected),
        "payload_verified": False,
        "scoped_example_wall_ms": round(elapsed, 2),
    }, sort_keys=True))
