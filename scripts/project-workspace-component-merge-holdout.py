#!/usr/bin/env python3
"""Exercise native detached reconciliation on pinned Ravel and QOI histories."""
import argparse
import json
from pathlib import Path
import subprocess
import tempfile

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("ravel", type=Path)
parser.add_argument("engine_git", type=Path)
parser.add_argument("engine_commit")
parser.add_argument("codec_git", type=Path)
parser.add_argument("codec_commit")
args = parser.parse_args()
binary = args.ravel.resolve(strict=True)
identity = ("--author-name", "Workspace Fixture", "--author-email", "workspace@example.test")


def run(at, *command, rejected=None):
    result = subprocess.run([binary, "--at", at, "--json", *command],
                            capture_output=True, timeout=300)
    if rejected is not None:
        assert result.returncode and rejected.encode() in result.stderr, result.stderr
        return
    if result.returncode:
        raise RuntimeError(f"{command!r}: " + result.stderr.decode(errors="replace"))
    return json.loads(result.stdout)


def commit(at, name, contents):
    (at / name).write_bytes(contents)
    run(at, "add", name)
    return run(at, "commit", "-m", "Holdout committed input", *identity)["commit"]


with tempfile.TemporaryDirectory(prefix="ravel-workspace-component-merge-") as folder:
    root = Path(folder)
    project = root / "project"
    project.mkdir()
    owners = {name: root / name for name in ("engine", "codec")}
    run(project, "project", "init", "component-merge")
    for name, source, git_id in (("codec", args.codec_git, args.codec_commit),
                                 ("engine", args.engine_git, args.engine_commit)):
        run(root, "git", "import", source.resolve(strict=True), "--from-commit", git_id,
            "--preserve-signed", "--compact-blobs", "--group-metadata", "--into", owners[name])
        run(project, "project", "component", "add", name, "--repo", owners[name],
            "--mount", f"source/{name}")
    base = run(project, "project", "snapshot", "create")["snapshot"]
    workspace = root / "independent"
    run(project, "project", "workspace", "provision", "independent",
        "--from", base["id"], "--into", workspace)
    our_engine = commit(workspace / "engine", "local.txt", b"local committed bytes\n")
    our_codec = commit(workspace / "codec", "same.txt", b"local contender\n")
    their_engine = commit(owners["engine"], "published.txt", b"upstream committed bytes\n")
    their_codec = commit(owners["codec"], "same.txt", b"published contender\n")
    (workspace / "engine/local.txt").write_bytes(b"uncommitted workspace bytes\n")
    (owners["engine"] / "published.txt").write_bytes(b"uncommitted owner bytes\n")
    upstream = run(project, "project", "snapshot", "create", "--expect", base["id"],
                   "--pin", "engine=@", "--pin", "codec=@")["snapshot"]
    proposal = ("project", "workspace", "propose", "independent", "--expect", upstream["id"],
                "--reconcile-from", base["id"])
    run(project, *proposal, rejected="changed the same component")
    run(project, *proposal, "--merge-components", *identity, rejected="first: same.txt")
    assert run(project, "project", "snapshot", "show", "main")["snapshot"]["id"] == upstream["id"]

    intent = run(project, *proposal, "--component", "engine", "--merge-components", *identity)["intent"]
    assert intent["workspace_base"] == base["id"]
    assert run(project, "project", "snapshot", "show", "main")["snapshot"]["id"] == upstream["id"]
    snapshot = run(project, "project", "snapshot", "resume", intent["operation"])["snapshot"]
    pins = {pin["commit"] for pin in snapshot["pins"]}
    merged, = pins - {their_codec}
    assert their_codec in pins and our_codec not in pins
    history = run(owners["engine"], "show", f"commit:{merged}")
    assert history["parents"] == [their_engine, our_engine]
    assert run(owners["engine"], "show", "@")["id"] == their_engine
    assert run(workspace / "engine", "show", "@")["id"] == our_engine
    assert (workspace / "engine/local.txt").read_bytes() == b"uncommitted workspace bytes\n"
    assert (owners["engine"] / "published.txt").read_bytes() == b"uncommitted owner bytes\n"
    run(project, "project", "doctor", snapshot["id"], "--deep")
    destination = root / "view"
    run(project, "project", "workspace", "create", "result", "--from", snapshot["id"])
    run(project, "project", "workspace", "materialize", "result", "--into", destination)
    assert (destination / "source/engine/local.txt").read_bytes() == b"local committed bytes\n"
    assert (destination / "source/engine/published.txt").read_bytes() == b"upstream committed bytes\n"
    assert (destination / "source/codec/same.txt").read_bytes() == b"published contender\n"
    print(json.dumps({
        "engine_git": args.engine_commit, "codec_git": args.codec_commit,
        "base_snapshot": base["id"], "upstream_snapshot": upstream["id"],
        "final_snapshot": snapshot["id"], "engine_commit": merged,
        "engine_parents": history["parents"], "unchanged_published_codec": their_codec,
        "strict_default_refused": True, "unresolved_path_refused": True,
        "refs_and_dirty_checkout_bytes_before_publication_unchanged": True,
        "exact_materialization_and_deep_verification": True,
    }, sort_keys=True))
