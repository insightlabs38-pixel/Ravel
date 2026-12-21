#!/usr/bin/env python3
"""Verify two mixed-format Git histories from one native Project handoff."""
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import time

binary, ravel_git, qoi_git = (Path(p).resolve(strict=True) for p in sys.argv[1:4])
want_ravel = sys.argv[4]
assert len(want_ravel) == 64
assert sys.argv[5:] in ([], ["--adopt"])
adopt = bool(sys.argv[5:])


def git(repo, *args):
    return subprocess.check_output(["git", "-C", repo, *args], timeout=180)


def native(at, *args):
    return subprocess.run([binary, "--json", "--at", at, *args],
                          capture_output=True, timeout=300)


def cli(at, *args):
    result = native(at, *args)
    assert result.returncode == 0, result.stderr.decode()
    return json.loads(result.stdout)


def capture(repo, revision, algorithm):
    assert git(repo, "rev-parse", "--show-object-format").decode().strip() == algorithm
    heads = git(repo, "rev-list", "--topo-order", "--parents", revision)
    return {
        "git_algorithm": algorithm,
        "git_head": git(repo, "rev-parse", revision).decode().strip(),
        "commits": len(heads.splitlines()),
        "ordered_ancestry_sha256": hashlib.sha256(heads).hexdigest(),
    }


with tempfile.TemporaryDirectory(prefix="ravel-handoff-mixed-real-") as tmp:
    root = Path(tmp)
    sources = {
        "codec": (qoi_git, "HEAD", "sha1"),
        "engine": (ravel_git, want_ravel, "sha256"),
    }
    expected = {name: capture(*source) for name, source in sources.items()}
    project = root / "project"
    project.mkdir()
    cli(project, "project", "init", "mixed-history")
    for name, (repo, _, _) in sources.items():
        into = root / name
        cli(root, "git", "import", repo, "--from-commit", expected[name]["git_head"],
            "--into", into, "--preserve-signed", "--compact-blobs", "--group-metadata")
        role = "library" if name == "codec" else "service"
        edges = () if name == "codec" else ("--requires", "codec")
        cli(project, "project", "component", "add", name, "--repo", into,
            "--mount", f"source/{name}", "--role", role, *edges)
    snapshot = cli(project, "project", "snapshot", "create")["snapshot"]["id"]
    late = root / "engine"
    (late / "later.txt").write_text("This is not in the handoff.\n")
    cli(late, "add", "later.txt")
    cli(late, "commit", "-m", "New local successor", "--author-name", "Fixture",
        "--author-email", "fixture@example.test")
    (late / "later.txt").write_text("Nor are these dirty worktree bytes.\n")
    into = root / "handoff"
    args = ("project", "git-handoff", snapshot, "--component-format", "engine=sha256",
            "--component-format", "codec=sha1")
    assert native(project, *args, "--expect", "0" * 64, "--into", into).returncode
    assert not into.exists()
    started = time.monotonic()
    handoff_result = cli(project, *args, "--expect", snapshot, "--into", into)
    handoff = handoff_result["git_handoff"]
    elapsed = time.monotonic() - started
    assert handoff["complete_component_set"] and handoff["snapshot"] == snapshot
    assert json.loads((into / "handoff.json").read_text()) == handoff
    assert native(project, *args, "--into", into).returncode
    by_name = {row["name"]: row for row in handoff["components"]}
    assert handoff["schema"] == 2
    assert by_name["engine"]["role"] == "service"
    assert by_name["codec"]["role"] == "library"
    assert by_name["engine"]["requires"] == [by_name["codec"]["component"]]
    subset = root / "engine-only"
    subset_result = cli(project, *args[:-2], "--component", "engine",
                        "--expect", snapshot, "--into", subset)
    assert not subset_result["git_handoff"]["complete_component_set"]
    assert subset_result["git_handoff"]["components"][0]["requires"] == [by_name["codec"]["component"]]
    for name in ["project", "engine", "codec"]:
        (root / name).rename(root / f"{name}-offline")
    validated = []
    for row in handoff["components"]:
        repo = into / row["git_path"]
        wanted = expected[row["name"]]
        assert capture(repo, "HEAD", row["git_algorithm"]) == wanted
        assert row["git_head"] == wanted["git_head"]
        assert len(list((repo / "objects" / "pack").glob("*.pack"))) == 1
        git(repo, "fsck", "--full", "--strict")
        absent = subprocess.run(["git", "-C", repo, "cat-file", "-e", "HEAD:later.txt"],
                                capture_output=True, timeout=20)
        assert absent.returncode
        validated.append({"name": row["name"], **wanted, "git_objects": row["git_objects"]})
    assert len(validated) == 2
    output = {
        "components": validated, "native_snapshot": snapshot, "source_owners_offline": True,
        "exact_heads_and_ancestry": True, "strict_independent_git_fsck": True,
        "newer_commit_and_dirty_bytes_excluded": True,
        "stale_expected_snapshot_and_occupied_target_refused": True,
        "wall_seconds_single_run": round(elapsed, 3),
    }
    if adopt:
        receipt = handoff_result["receipt_id"]
        receiver = root / "receiver"
        adoption = ("project", "git-adopt", into, "--name", "independent-history",
                    "--into", receiver)
        assert native(root, *adoption, "--expect-receipt", "0" * 64).returncode
        assert not receiver.exists()
        moved_heads = {}
        for row in handoff["components"]:
            donor = into / row["git_path"]
            parent = git(donor, "rev-parse", "HEAD^").decode().strip()
            git(donor, "update-ref", "refs/heads/main", parent, row["git_head"])
            moved_heads[row["git_path"]] = parent
        started = time.monotonic()
        result = cli(root, *adoption, "--expect-receipt", receipt)["git_adoption"]
        adopt_elapsed = time.monotonic() - started
        assert result["source_receipt"] == receipt
        assert result["source_project"] == handoff["project"]
        assert result["new_project"] != handoff["project"]
        assert result["source_snapshot"] == snapshot
        assert result["new_snapshot"] != snapshot
        assert json.loads((receiver / ".ravel-project/GIT_ADOPTION.json").read_text()) == result
        for path, moved in moved_heads.items():
            assert git(into / path, "rev-parse", "HEAD").decode().strip() == moved
        into.rename(root / "handoff-offline")
        cli(receiver, "project", "doctor", result["new_snapshot"], "--deep")
        again = root / "handoff-after-adoption"
        reexport = cli(receiver, "project", "git-handoff", result["new_snapshot"],
                       "--component-format", "engine=sha256", "--into", again)["git_handoff"]
        for row in reexport["components"]:
            repo = again / row["git_path"]
            assert capture(repo, "HEAD", row["git_algorithm"]) == expected[row["name"]]
            git(repo, "fsck", "--full", "--strict")
        adopted_by_name = {row["name"]: row for row in reexport["components"]}
        assert adopted_by_name["engine"]["role"] == "service"
        assert adopted_by_name["engine"]["requires"] == [adopted_by_name["codec"]["component"]]
        assert adopted_by_name["codec"]["component"] != by_name["codec"]["component"]
        assert result["dependency_edges"] == 1 and result["omitted_dependency_edges"] == 0
        partial = cli(root, "project", "git-adopt", subset, "--name", "engine-only",
                      "--expect-receipt", subset_result["receipt_id"],
                      "--into", root / "partial-receiver")["git_adoption"]
        assert partial["dependency_edges"] == 0 and partial["omitted_dependency_edges"] == 1
        assert partial["components"][0]["omitted_source_dependencies"] == [by_name["codec"]["component"]]
        output["adoption"] = {
            "exact_reexport_with_initial_handoff_offline": True,
            "moved_bare_refs_ignored_and_left_unchanged": True,
            "fresh_native_project_and_snapshot": True, "native_deep_verification": True,
            "roles_and_dependency_edge_round_trip": True, "partial_omitted_dependency_reported": True,
            "wall_seconds_single_run": round(adopt_elapsed, 3),
            "exact_native_commit_ids": sum(row["exact_native_commit"] for row in result["components"]),
        }
    print(json.dumps(output, sort_keys=True))
