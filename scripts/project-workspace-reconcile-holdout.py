#!/usr/bin/env python3
"""Carry committed workspace changes across a new published dependency pin."""
import argparse
import json
from pathlib import Path
import subprocess
import tempfile

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("ravel", type=Path)
parser.add_argument("engine_git", type=Path)
parser.add_argument("engine_git_commit")
parser.add_argument("codec_git", type=Path)
parser.add_argument("codec_git_commit")
args = parser.parse_args()
ravel, engine_git, codec_git = (p.resolve(strict=True) for p in
                                 [args.ravel, args.engine_git, args.codec_git])


def cli(at, *words, verify=True):
    result = subprocess.run([ravel, "--at", at, "--json", *words],
                            capture_output=True, timeout=300)
    if not verify:
        return result
    if result.returncode:
        raise RuntimeError(f"{words!r}: " + result.stderr.decode(errors="replace"))
    return json.loads(result.stdout)


def edit(repository, file, payload):
    names = [str(file)]
    (repository / file).write_bytes(payload)
    cli(repository, "add", *names)
    return cli(repository, "commit", "-m", "independent workspace fixture edit",
               "--author-name", "Fixture", "--author-email", "fixture@example.test")["commit"]


with tempfile.TemporaryDirectory(prefix="ravel-workspace-reconcile-holdout-") as folder:
    root = Path(folder)
    project = root / "project"
    project.mkdir()
    cli(project, "project", "init", "workspace-holdout")
    exact = (("codec", codec_git, args.codec_git_commit),
             ("engine", engine_git, args.engine_git_commit))
    for name, git, commit in exact:
        checkout = root / name
        cli(root, "git", "import", git, "--from-commit", commit, "--preserve-signed",
            "--compact-blobs", "--group-metadata", "--into", checkout)
        edge = ("--requires", "codec") if name == "engine" else ()
        cli(project, "project", "component", "add", name, "--repo", checkout,
            "--mount", f"src/{name}", *edge)
    old = cli(project, "project", "snapshot", "create")["snapshot"]
    checkout = root / "work"
    cli(project, "project", "workspace", "provision", "work",
        "--from", old["id"], "--into", checkout, "--component", "engine")
    engine = checkout / "engine"
    local = edit(engine, Path("workspace-note.txt"), b"workspace committed edit\n")
    (engine / "workspace-note.txt").write_bytes(b"not committed\n")
    new_codec = edit(root / "codec", Path("provider-note.txt"), b"independent dependency change\n")
    changed = cli(project, "project", "snapshot", "create",
                  "--expect", old["id"], "--pin", "codec=@")["snapshot"]

    strict = cli(project, "project", "workspace", "propose", "work",
                 "--expect", changed["id"], verify=False)
    assert strict.returncode != 0
    reconciled = cli(project, "project", "workspace", "propose", "work",
                     "--expect", changed["id"], "--reconcile-from", old["id"])["intent"]
    assert reconciled["workspace_base"] == old["id"]
    assert cli(project, "project", "snapshot", "show", "main")["snapshot"]["id"] == changed["id"]
    saved = cli(project, "project", "snapshot", "pending", reconciled["operation"])["intent"]
    assert saved["workspace_base"] == old["id"]
    assert (engine / "workspace-note.txt").read_bytes() == b"not committed\n"
    joined = cli(project, "project", "snapshot", "resume", reconciled["operation"])["snapshot"]
    targets = {row["commit"] for row in joined["pins"]}
    assert targets == {new_codec, local}
    final = root / "materialized"
    cli(project, "project", "workspace", "create", "exact", "--from", joined["id"])
    cli(project, "project", "workspace", "materialize", "exact", "--into", final)
    assert (final / "src/engine/workspace-note.txt").read_bytes() == b"workspace committed edit\n"
    assert (final / "src/codec/provider-note.txt").read_bytes() == b"independent dependency change\n"
    original_engine = cli(root / "engine", "show", "@")["id"]
    assert original_engine != local
    cli(project, "project", "doctor", joined["id"], "--deep")
    result = {"source_git": dict(engine=args.engine_git_commit, codec=args.codec_git_commit),
              "base_snapshot": old["id"], "published_dependency_snapshot": changed["id"],
              "reconciled_snapshot": joined["id"], "component_commits": sorted(targets),
              "original_checkout_head_untouched": True, "workspace_dirty_bytes_excluded": True,
              "retained_old_workspace_provenance": True, "ordinary_stale_proposal_refused": True,
              "exact_deep_project_verification": True}
    print(json.dumps(result, sort_keys=True))
