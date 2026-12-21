#!/usr/bin/env python3
"""Check two unrelated real Git histories in an offline Project archive."""
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

binary, ravel_source, qoi_source = (Path(p).resolve(strict=True) for p in sys.argv[1:4])
ravel_commit, qoi_commit = sys.argv[4:6]
options = set(sys.argv[6:])
assert options <= {"--compact", "--mounted", "--seekable-research", "--family-frame-research"}, "optional arguments: --compact, --mounted, --seekable-research, --family-frame-research"
archive_flags = ["--compact"] if "--compact" in options else ["--raw"]
mounted = "--mounted" in options

seekable_research = "--seekable-research" in options
family_frame_research = "--family-frame-research" in options
assert not family_frame_research or (mounted and "--compact" not in options and not seekable_research)
assert not seekable_research or (mounted and "--compact" not in options), "seekable research needs a raw mounted archive"

paths = ("Cargo.toml", "src/project_exchange.rs", "scripts/portable_demo.py")


def ravel(at, *args):
    return json.loads(
        subprocess.check_output([binary, "--json", "--at", at, *args], timeout=180)
    )


with tempfile.TemporaryDirectory(prefix="ravel-archive-real-paths-") as temp:
    root = Path(temp)
    project = root / "project"
    project.mkdir()
    ravel(project, "project", "init", "archive-real-history")
    for name, source, revision in (
        ("engine", ravel_source, ravel_commit), ("image", qoi_source, qoi_commit)
    ):
        ravel(
            root, "git", "import", source, "--from-commit", revision, "--preserve-signed",
            "--preserve-encoding", "--compact-blobs", "--group-metadata", "--into", root / name
        )
        ravel(project, "project", "component", "add", name, "--repo", root / name, "--mount", name)
    snap = ravel(project, "project", "snapshot", "create")["snapshot"]["id"]
    archive = root / "saved"
    archived = ravel(project, "project", "bundle-refs", "--into", archive, *archive_flags)["exchange"]
    for created in ("engine", "image", "project"):
        shutil.rmtree(root / created)
    result = root / "out"
    args = [
        "project", "recover-bundle-paths", archive, "--expect-project", archived["project"],
        "--expect-snapshot", snap, "--into", result, "--byte-budget", "1048576",
    ]
    expected_pins = {
        (f"engine/{path}" if mounted else path): (ravel_source, ravel_commit, path)
        for path in paths
    }
    if mounted:
        expected_pins["image/qoi.h"] = (qoi_source, qoi_commit, "qoi.h")
    else:
        args.extend(["--component", "engine"])
    for path in expected_pins:
        args.extend(["--path", path])
    reply = ravel(root, *args)
    if mounted:
        proof = reply["project_archive_workspace_path_export"]
        assert [row["mount"] for row in proof["workspace"]["components"]] == ["engine", "image"]
        assert proof["workspace"]["selected_paths"] == sorted(expected_pins)
        assert proof["workspace"]["snapshot"] == snap
    else:
        proof = reply["project_archive_path_export"]
        assert proof["selection"]["snapshot"] == snap
    expected = {
        name: subprocess.check_output(["git", "-C", source, "show", f"{rev}:{path}"])
        for name, (source, rev, path) in expected_pins.items()
    }
    assert not proof["full_archive_verified"]
    assert ("decoded_compact_bytes" in proof) == bool(archive_flags)
    assert sorted(str(p.relative_to(result)) for p in result.rglob("*") if p.is_file()) == sorted(expected_pins)
    assert all((result / path).read_bytes() == source for path, source in expected.items())
    if family_frame_research:
        from ravel_path_family_frames import measure
        print(json.dumps(measure(archive, expected), sort_keys=True))
        raise SystemExit(0)
    if seekable_research:
        # Optional research dependency; ordinary archive qualification stays
        # dependency-free apart from the existing native Ravel/Git tools.
        from ravel_seekable_layout_geometry import measure
        print(json.dumps(measure(archive, expected), sort_keys=True))
        raise SystemExit(0)
    print(json.dumps({
        "project_archive_bytes": archive.stat().st_size,
        "full_native_archive_objects": archived["objects"],
        "ravel_git_commit": ravel_commit,
        "qoi_git_commit": qoi_commit,
        "snapshot": snap,
        "scanned_record_headers": proof["scanned_records"],
        "verified_selected_bytes": proof["verified_payload_bytes"],
        "decoded_compact_bytes": proof.get("decoded_compact_bytes"),

        "files": {path: hashlib.sha256(content).hexdigest() for path, content in expected.items()},
        "all_files_exact_and_original_project_copies_removed": True,
    }, sort_keys=True))
