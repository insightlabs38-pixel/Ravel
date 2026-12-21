#!/usr/bin/env python3
"""Measure path-family archive framing over independently pinned Git histories."""
import argparse
import json
from pathlib import Path
import random
import shutil
import subprocess
import tempfile

from ravel_path_family_frames import measure


def parse_spec(text):
    name, raw, commit, *files = text.split(":")
    assert name and files
    return name, Path(raw).resolve(strict=True), commit, files


ap = argparse.ArgumentParser(description=__doc__)
ap.add_argument("ravel", type=Path)
ap.add_argument("--source", action="append", required=True, type=parse_spec,
                help="MOUNT:LOCAL_GIT:EXACT_GIT_COMMIT:PATH[:PATH...]")
ap.add_argument("--mixed-binary", action="append", default=[], type=Path,
                help="Real successive independent executable bytes for a binary-family control")
ap.add_argument("--physical-prototype", action="store_true")
args = ap.parse_args()
ravel = args.ravel.resolve(strict=True)


def native(at, *words):
    result = subprocess.run([ravel, "--at", at, "--json", *words],
                            capture_output=True, timeout=300)
    if result.returncode:
        raise RuntimeError(f"{words!r}: {result.stderr.decode(errors='replace')}")
    return json.loads(result.stdout)


def commit(at, message):
    native(at, "commit", "-m", message, "--author-name", "Fixture",
           "--author-email", "fixture@example.test")


with tempfile.TemporaryDirectory(prefix="ravel-path-families-") as temp:
    root = Path(temp)
    composition = root / "project"
    expected = {}
    retained = []
    composition.mkdir()
    native(composition, "project", "init", "independent-family-holdout")
    for name, source, pin, paths in args.source:
        owner = root / f"repo-{name}"
        native(root, "git", "import", source, "--from-commit", pin,
               "--into", owner, "--preserve-signed", "--preserve-encoding",
               "--compact-blobs", "--group-metadata")
        native(composition, "project", "component", "add", name, "--repo", owner, "--mount", name)
        retained.append({"mount": name, "git_tip": pin})
        for path in paths:
            expected[f"{name}/{path}"] = subprocess.check_output(
                ["git", "-C", source, "show", f"{pin}:{path}"], timeout=30)
    if args.mixed_binary:
        assert len(args.mixed_binary) >= 2
        owner = root / "binary-repository"
        owner.mkdir()
        native(owner, "init")
        (owner / "build").mkdir()
        high_entropy = bytearray(random.Random(6201).randbytes(2 << 20))
        for i, executable in enumerate(args.mixed_binary):
            shutil.copyfile(executable, owner / "build/tool")
            high_entropy[10001 + i] ^= 1 << (i % 7)
            (owner / "build/entropy-control").write_bytes(high_entropy)
            native(owner, "add", "build/tool", "build/entropy-control")
            commit(owner, f"Recorded binary revision {i}")
        native(composition, "project", "component", "add", "binary", "--repo", owner, "--mount", "binary")
        expected["binary/build/entropy-control"] = bytes(high_entropy)
        expected["binary/build/tool"] = (owner / "build/tool").read_bytes()
        retained.append({"mount": "binary", "real_executable_revisions": len(args.mixed_binary),
                         "seeded_entropy_control": len(high_entropy)})
    snapshot = native(composition, "project", "snapshot", "create")["snapshot"]["id"]
    raw, compact = root / "raw.ravel", root / "compact.ravel"
    result = native(composition, "project", "bundle-refs", "--raw", "--into", raw)["exchange"]
    native(composition, "project", "bundle-refs", "--compact", "--into", compact)
    # Reopen only archive and source-independent expected bytes in the model.
    isolated = root / "archive-only"
    isolated.mkdir()
    for child in root.iterdir():
        if child.is_dir() and child != isolated:
            child.rename(isolated / child.name)
    selection = []
    for path in expected:
        selection += ["--path", path]
    selected = root / "selected"
    native(root, "project", "recover-bundle-paths", raw, "--into", selected,
           "--expect-project", result["project"], "--expect-snapshot", snapshot,
           "--byte-budget", str(sum(map(len, expected.values())) + (1 << 20)), *selection)
    assert all((selected / rel).read_bytes() == body for rel, body in expected.items())
    study = measure(raw, expected)
    if args.physical_prototype:
        from ravel_family_frame_prototype import physical_prototype
        study["physical_prototype"] = physical_prototype(raw, expected, root)
        verified = native(root, "project", "check-bundle", root / "restored.ravel")
        assert verified
        study["physical_prototype"]["native_complete_archive_check"] = True
    study["native_compact_baseline_bytes"] = compact.stat().st_size
    study["real_sources"] = retained
    study["archived_saved_bodies_matched_independent_source_bytes"] = True
    print(json.dumps(study, sort_keys=True))
