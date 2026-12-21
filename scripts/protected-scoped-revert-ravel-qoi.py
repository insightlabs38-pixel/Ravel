#!/usr/bin/env python3
"""Qualify an exact partial Project rollback on real Ravel and QOI histories."""
import argparse
from hashlib import sha256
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
binary, engine_git, codec_git = (
    file.resolve(strict=True) for file in (a.ravel, a.engine_git, a.codec_git)
)


def run(at, *args, rejected=False, pretty=False):
    output = subprocess.run(
        [binary, "--at", at, *(() if pretty else ("--json",)), *args],
        capture_output=True, timeout=300,
    )
    if rejected:
        assert output.returncode != 0, args
        return
    if output.returncode:
        raise RuntimeError(f"{args}: {output.stderr.decode(errors='replace')}")
    return output.stdout.decode() if pretty else json.loads(output.stdout)


def commit(repo, text):
    return run(repo, "commit", "-m", text, "--author-name", "Fixture",
               "--author-email", "fixture@example.test")["commit"]


with tempfile.TemporaryDirectory(prefix="ravel-protected-scope-revert-") as directory:
    root = Path(directory)
    app, codec, project = (root / name for name in ("app", "codec", "project"))
    for name, owner, foreign, commit_id in (
        ("asset", app, engine_git, a.engine_commit), ("codec", codec, codec_git, a.codec_commit)
    ):
        run(root, "git", "import", foreign, "--from-commit", commit_id, "--preserve-signed",
            "--compact-blobs", "--group-metadata", "--checkout", "--into", owner)
        (owner / "release-marker.txt").write_text(f"{name} original\n", encoding="utf-8")
        run(owner, "add", "release-marker.txt")
    (app / "rollback-pipeline.toml").write_text(
        """schema = 1
name = "pinned-rollback"
isolated_jobs = 2
[[tasks]]
name = "page"
argv = ["/bin/sh", "-ec", "cat app/release-marker.txt codec/release-marker.txt > report.txt"]
inputs = ["app/release-marker.txt", "codec/release-marker.txt"]
inputs_only = true
outputs = ["report.txt"]
""", encoding="utf-8")
    run(app, "add", "rollback-pipeline.toml")
    app_before = commit(app, "Record old app and exact pipeline")
    codec_before = commit(codec, "Record old codec")
    project.mkdir()
    run(project, "project", "init", "scoped-release")
    run(project, "project", "component", "add", "codec", "--repo", codec, "--mount", "codec")
    run(project, "project", "component", "add", "app", "--repo", app, "--mount", "app", "--requires", "codec")
    old = run(project, "project", "snapshot", "create")["snapshot"]
    support = root / "support"
    support.mkdir()
    run(support, "init")
    (support / "data.txt").write_bytes(b"component added after the rollback target")
    run(support, "add", "data.txt")
    support_pin = commit(support, "Add an independent support component")
    run(project, "project", "component", "add", "support", "--repo", support, "--mount", "support")
    pipeline = run(app, "pipeline", "validate", "rollback-pipeline.toml")["pipeline"]
    prior = run(project, "project", "manifest")["manifest_id"]
    toml = run(project, "project", "manifest", pretty=True)
    manifest = root / "protected.toml"
    manifest.write_text(f'required_pipeline = "{pipeline}"\n{toml}', encoding="utf-8")
    run(project, "project", "apply", manifest, "--expect", prior)

    def qualify(intent):
        return run(project, "pipeline", "run", "rollback-pipeline.toml", "--proposal",
                   intent["operation"], "--component", "app", "--trusted-host")["run"]["id"]

    def publish(intent, run_id):
        run(project, "project", "snapshot", "attest", intent["operation"], "--run", run_id)
        return run(project, "project", "snapshot", "resume", intent["operation"])["snapshot"]

    for name, owner in (("asset", app), ("codec", codec)):
        (owner / "release-marker.txt").write_text(f"{name} newer\n", encoding="utf-8")
        run(owner, "add", "release-marker.txt")
    app_new = commit(app, "Advance app independently")
    codec_new = commit(codec, "Advance codec independently")
    next_intent = run(project, "project", "snapshot", "prepare", "--expect", old["id"],
                      "--pin", "app=@", "--pin", "codec=@")["intent"]
    next_run = qualify(next_intent)
    current = publish(next_intent, next_run)
    (app / "release-marker.txt").write_text("uncommitted app marker\n", encoding="utf-8")
    subset = run(project, "project", "snapshot", "prepare-revert", old["id"],
                 "--expect", current["id"], "--component", "app")["intent"]
    assert subset["revert_of"] == old["id"] and len(subset["revert_components"]) == 1
    assert subset["snapshot"]["manifest"] == current["manifest"] != old["manifest"]
    assert {p["commit"] for p in subset["snapshot"]["pins"]} == {app_before, codec_new, support_pin}
    assert codec_before not in {p["commit"] for p in subset["snapshot"]["pins"]}
    run(project, "project", "snapshot", "resume", subset["operation"], rejected=True)
    run(project, "project", "snapshot", "attest", subset["operation"], "--run", next_run, rejected=True)
    assert run(project, "project", "snapshot", "show")["snapshot"]["id"] == current["id"]
    changed_run = qualify(subset)
    artifact_id = run(project, "pipeline", "artifacts", changed_run, "--project")["artifacts"][0]["artifact"]["id"]
    served = root / "qualified-output"
    run(project, "pipeline", "export-artifact", artifact_id, "--project", "--into", served)
    payload = (served / "report.txt").read_bytes()
    assert payload == b"asset original\ncodec newer\n"
    result = publish(subset, changed_run)
    assert result["id"] == subset["snapshot"]["id"]
    assert result["parents"] == [current["id"]]
    assert run(app, "show", "@")["id"] == app_new and run(codec, "show", "@")["id"] == codec_new
    assert (app / "release-marker.txt").read_text() == "uncommitted app marker\n"
    run(project, "project", "doctor", result["id"], "--deep")
    print(json.dumps({
        "ravel_git": a.engine_commit, "qoi_git": a.codec_commit, "ancestor_snapshot": old["id"],
        "expected_snapshot": current["id"], "published_scoped_revert": result["id"],
        "restored_app_commit": app_before, "preserved_codec_commit": codec_new,
        "preserved_new_component_commit": support_pin, "historical_manifest": old["manifest"],
        "preserved_current_policy_manifest": current["manifest"],
        "tested_run": changed_run, "output_artifact": artifact_id, "output_sha256": sha256(payload).hexdigest(),
        "unchecked_and_wrong_run_refused": True, "native_refs_and_dirty_worktree_unchanged": True,
    }, sort_keys=True))
