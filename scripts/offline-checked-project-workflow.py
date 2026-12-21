#!/usr/bin/env python3
"""Offline Git admission, independently writable checked links, protected CI, and cold restore."""
import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import subprocess
import tempfile

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("ravel", type=Path)
p.add_argument("ripgrep_git", type=Path)
p.add_argument("ripgrep_commit")
p.add_argument("ravel_git", type=Path)
p.add_argument("ravel_commit")
a = p.parse_args()
binary, ripgrep, engine = (item.resolve(strict=True) for item in (a.ravel, a.ripgrep_git, a.ravel_git))
env = os.environ.copy()
env.update(GIT_AUTHOR_NAME="Fixture", GIT_AUTHOR_EMAIL="fixture@example.test",
           GIT_COMMITTER_NAME="Fixture", GIT_COMMITTER_EMAIL="fixture@example.test",
           GIT_COMMITTER_DATE="2026-12-20T12:00:00+00:00")


def execute(*cmd, check=True):
    result = subprocess.run(cmd, env=env, capture_output=True, timeout=240)
    if check and result.returncode:
        raise RuntimeError(f"{list(map(str, cmd))}: {result.stderr.decode(errors='replace')}")
    return result


def git(repo, *cmd):
    return execute("git", "-C", repo, *cmd).stdout


def call(at, *cmd):
    return json.loads(execute(binary, "--at", at, "--json", *cmd).stdout)


def commit(repo, path, message):
    call(repo, "add", path)
    return call(repo, "commit", "-m", message, "--author-name", "Fixture",
                "--author-email", "fixture@example.test")["commit"]


with tempfile.TemporaryDirectory(prefix="ravel-offline-checked-workflow-") as tmp:
    root = Path(tmp)
    owner = {}
    bundle_proofs = {}
    for name, original, pin in (("search", ripgrep, a.ripgrep_commit), ("engine", engine, a.ravel_commit)):
        donor = root / f"{name}.git"
        execute("git", "clone", "--quiet", "--bare", "--no-local", "--no-tags", original, donor)
        git(donor, "update-ref", "refs/heads/review/main", pin)
        prior = git(donor, "rev-parse", f"{pin}~2").decode().strip()
        git(donor, "update-ref", "refs/heads/review/previous", prior)
        git(donor, "tag", "-a", "reviewed", "-m", f"Exact reviewed {name} input", pin)
        capture = execute(binary, "--at", root, "--json", "git", "capture-ref-set", donor,
                          "--head", "review/main", "--branch", "review/previous", "--tag", "reviewed")
        manifest = root / f"{name}.json"
        manifest.write_bytes(capture.stdout)
        archive = root / f"{name}.bundle"
        git(donor, "bundle", "create", archive, "refs/heads/review/main", "refs/heads/review/previous",
            "refs/tags/reviewed")
        donor.rename(root / f"{name}-sender-offline")
        output = root / name
        bundle = call(root, "git", "import-bundle", archive, "--ref-set", manifest,
                      "--into", output)["git_bundle_import"]
        assert (bundle["branches"], bundle["tags"]) == (2, 1)
        bundle_proofs[name] = {"git_tip": pin, "heads": 2, "tags": 1,
                               "independent_manifest_sha256": sha256(capture.stdout).hexdigest()}
        owner[name] = output

    config = "workflow-proof.toml"
    (owner["search"] / config).write_text(
        """schema = 1
name = 'offline-checked-project-proof'

[[tasks]]
name = 'compose'
argv = ['/bin/sh', '-ec', 'cat sources/search/HomebrewFormula/ripgrep-bin.rb sources/engine/README.md > evidence.txt']
outputs = ['evidence.txt']
""", encoding="utf-8")
    baseline_search = commit(owner["search"], config, "Add reviewed exact Project proof pipeline")
    project = root / "review"
    project.mkdir()
    call(project, "project", "init", "offline-checked-workflows")
    for name in owner:
        call(project, "project", "component", "add", name, "--repo", owner[name], "--mount", f"sources/{name}")

    pipeline = call(owner["search"], "pipeline", "validate", config)["pipeline"]
    manifest = call(project, "project", "manifest")["manifest_id"]
    config_body = execute(binary, "--at", project, "project", "manifest").stdout
    policy = root / "required.toml"
    policy.write_bytes(f'required_pipeline = "{pipeline}"\n'.encode() + config_body)
    call(project, "project", "apply", policy, "--expect", manifest)

    def proof(operation):
        run = call(project, "pipeline", "run", config, "--proposal", operation,
                   "--component", "search", "--trusted-host")["run"]
        assert run["state"] == "succeeded", run
        call(project, "project", "snapshot", "attest", operation, "--run", run["id"])
        snapshot = call(project, "project", "snapshot", "resume", operation)["snapshot"]["id"]
        return snapshot, run["id"]

    bootstrap = call(project, "project", "snapshot", "prepare")["intent"]["operation"]
    old, baseline_run = proof(bootstrap)
    provision = call(project, "project", "workspace", "provision", "editor", "--from", old,
                     "--component", "search", "--into", root / "editing")["workspace"]
    assert set(provision["components"]) == {"search"}
    work = Path(provision["components"]["search"])
    target = "pkg/brew/ripgrep-bin.rb"
    actual = work / "HomebrewFormula/ripgrep-bin.rb"
    old_bytes = git(ripgrep, "show", f"{a.ripgrep_commit}:{target}")
    assert (work / "HomebrewFormula").is_symlink() and actual.read_bytes() == old_bytes
    edited = old_bytes + b"\n# reviewed offline workspace edit\n"
    (work / target).write_bytes(edited)
    assert actual.read_bytes() == edited
    edit = commit(work, target, "Update formula in independent checked workspace")
    op = call(project, "project", "workspace", "propose", "editor", "--expect", old,
              "--component", "search")["intent"]["operation"]

    denied = execute(binary, "--at", project, "project", "snapshot", "resume", op, check=False)
    assert denied.returncode and call(project, "project", "snapshot", "show")["snapshot"]["id"] == old
    latest, result_run = proof(op)
    assert latest != old and result_run != baseline_run
    assert call(owner["search"], "show", "@")["id"] == baseline_search
    artifacts = call(project, "pipeline", "artifacts", result_run, "--project")["artifacts"]
    assert len(artifacts) == 1
    artifact = artifacts[0]["artifact"]["id"]
    lineage = call(project, "project", "artifact-lineage", artifact)["artifact_lineage"]
    assert any(row["run"] == result_run and row["history"] == latest for row in lineage["runs"])
    upstream = next(row for row in lineage["sources"] if row["history"] == latest)
    assert upstream["recorded_snapshot"] and len(upstream["pins"]) == 2
    assert any(row["component"] == "search" and row["commit"] == edit for row in upstream["pins"])
    call(project, "pipeline", "artifact-pin", "verified-output", artifact, "--project")
    output_pack = root / "artifact-archive"
    call(project, "pipeline", "backup-artifact-pins", "--pin", "verified-output",
         "--into", output_pack, "--project")
    source_archive = root / "source.rvproject"
    call(project, "project", "bundle-refs", "--primary", "main", "--include-ref", "main",
         "--into", source_archive)
    for path in (*owner.values(), project, root / "editing"):
        path.rename(path.with_name(path.name + "-offline"))
    call(root, "pipeline", "verify-artifact-pin-backup", output_pack)
    artifact_output = root / "recovered-output"
    call(root, "pipeline", "recover-artifact-pin", output_pack, "--pin", "verified-output",
         "--expect-artifact", artifact, "--into", artifact_output)
    expected_output = edited + git(engine, "show", f"{a.ravel_commit}:README.md")
    assert (artifact_output / "evidence.txt").read_bytes() == expected_output
    call(root, "project", "verify-bundle-refs", source_archive)
    fresh = root / "recovered-project"
    call(root, "project", "restore-refs", source_archive, "--packed", "--into", fresh)
    assert call(fresh, "project", "snapshot", "show")["snapshot"]["id"] == latest
    call(fresh, "project", "doctor", latest, "--deep")
    call(fresh, "project", "workspace", "create", "inspection", "--from", latest)
    output = root / "selected-with-link"
    call(fresh, "project", "workspace", "materialize", "inspection", "--safe-links",
         "--select", "sources/search/HomebrewFormula", "--select", "sources/search/pkg/brew",
         "--into", output)
    assert (output / "sources/search/HomebrewFormula").is_symlink()
    assert (output / "sources/search/HomebrewFormula/ripgrep-bin.rb").read_bytes() == edited
    print(json.dumps({
        "git_bundles": bundle_proofs, "old_snapshot": old, "new_snapshot": latest,
        "source_owner_head_unchanged": baseline_search, "local_workspace_commit": edit,
        "exact_run": result_run, "verified_artifact": artifact,
        "offline_artifact_sha256": sha256(expected_output).hexdigest(),
        "both_original_owners_and_runtime_offline": True,
        "unattested_publication_refused": True, "fresh_attestation_published": True,
        "cold_exact_source_and_artifact_recovery": True, "physical_link_recovered": True,
    }, sort_keys=True))
