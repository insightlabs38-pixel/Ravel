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
archive_flags = sys.argv[6:]
assert archive_flags in ([], ["--compact"]), "optional argument: --compact"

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
        "--expect-snapshot", snap, "--component", "engine", "--into", result,
        "--byte-budget", "1048576",
    ]
    for path in paths:
        args.extend(["--path", path])
    proof = ravel(root, *args)["project_archive_path_export"]
    expected = {
        path: subprocess.check_output(["git", "-C", ravel_source, "show", f"{ravel_commit}:{path}"])
        for path in paths
    }
    assert proof["selection"]["snapshot"] == snap and not proof["full_archive_verified"]
    assert ("decoded_compact_bytes" in proof) == bool(archive_flags)
    assert sorted(str(p.relative_to(result)) for p in result.rglob("*") if p.is_file()) == sorted(paths)
    assert all((result / path).read_bytes() == source for path, source in expected.items())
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
