#!/usr/bin/env python3
"""Verify native family framing with two unrelated, exact local Git histories."""
import argparse
import ctypes
from hashlib import file_digest, sha256
import json
import os
from pathlib import Path
import shutil
import select
import subprocess
import tempfile
import time
import sys

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("ravel", type=Path)
p.add_argument("--source", action="append", required=True, metavar="NAME:GIT:PIN:PATH[:PATH...]")
p.add_argument("--large", type=Path, action="append", help="Add successive optionally oversized revisions from local files")
p.add_argument("--process-cut", action="store_true", help="Watch private staging creation and cut each conversion on Linux")
p.add_argument("--expect-automatic", choices=["raw", "compact", "family_framed"],
               help="also check the ordinary default archive's exact representation and restore")
p.add_argument("--paired-writes", action="store_true", help="also reverse the compact/automatic write order once")
args = p.parse_args()
ravel = args.ravel.resolve(strict=True)


def call(at, *words, ok=True):
    run = subprocess.run([ravel, "--json", "--at", at, *words],
                         stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=300)
    if ok:
        assert run.returncode == 0, (words, run.stderr.decode(errors="replace"))
        return json.loads(run.stdout)
    assert run.returncode != 0, words
    return run.stderr.decode(errors="replace").strip()


def cut_on_staging(at, base, command):
    """Observe the first real staging creation, without sleeps or workflow polling."""
    assert sys.platform == "linux"
    staging = at / f"cut-{command}"
    staging.mkdir()
    into = staging / "not-yet-visible"
    libc = ctypes.CDLL(None, use_errno=True)
    fd = libc.inotify_init1(os.O_CLOEXEC)
    if fd < 0:
        raise OSError(ctypes.get_errno(), "inotify_init1")
    proc = None
    try:
        if libc.inotify_add_watch(fd, os.fsencode(staging), 0x00000100) < 0:  # IN_CREATE
            raise OSError(ctypes.get_errno(), "inotify_add_watch")
        proc = subprocess.Popen([ravel, "--json", "--at", at, "project", command, base,
                                 "--into", into], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        ready, _, _ = select.select([fd], [], [], 75)
        assert ready and os.read(fd, 4096), "conversion did not create private staging"
        proc.kill()
        assert proc.wait(timeout=20) < 0, "conversion completed before the deliberate cut"
        assert not into.exists(), "cut published a partial destination"
        assert list(staging.iterdir()), "cut did not leave the observed private stage"
    finally:
        if proc is not None and proc.poll() is None:
            proc.kill()
            proc.wait(timeout=20)
        os.close(fd)


def digest(path):
    with path.open("rb") as f:
        return file_digest(f, "sha256").hexdigest()


with tempfile.TemporaryDirectory(prefix="ravel-native-frames-") as t:
    root = Path(t)
    project = root / "project"
    project.mkdir()
    call(project, "project", "init", "family-archive-native-holdout")
    expected = {}
    originals = []
    pins = {}
    for spec in args.source:
        name, source, pin, *paths = spec.split(":")
        source = Path(source).resolve(strict=True)
        pins[name] = pin
        owner = root / name
        originals.append(owner)
        call(root, "git", "import", source, "--from-commit", pin, "--into", owner,
             "--preserve-signed", "--preserve-encoding", "--compact-blobs", "--group-metadata")
        call(project, "project", "component", "add", name, "--repo", owner, "--mount", name)
        for path in paths:
            body = subprocess.check_output(["git", "-C", source, "show", f"{pin}:{path}"], timeout=30)
            expected[f"{name}/{path}"] = sha256(body).hexdigest()
    if args.large:
        directory = root / "payload"
        originals.append(directory)
        directory.mkdir()
        call(directory, "init")
        payload = directory / "opaque"
        for i, version in enumerate(args.large):
            shutil.copyfile(version.resolve(strict=True), payload)
            expected["payload/opaque"] = digest(payload)
            call(directory, "add", "opaque")
            call(directory, "commit", "-m", f"Independent file revision {i}", "--author-name", "Fixture",
                 "--author-email", "fixture@example.test")
        call(project, "project", "component", "add", "payload", "--repo", directory, "--mount", "payload")
    snapshot = call(project, "project", "snapshot", "create")["snapshot"]["id"]
    source = root / "raw.project"
    compact = root / "native-compact.project"
    framed = root / "family.project"
    reconstructed = root / "original.project"
    exported = root / "selected"
    checked = call(project, "project", "bundle-refs", "--raw", "--into", source)["exchange"]
    start = time.monotonic()
    call(project, "project", "bundle-refs", "--compact", "--into", compact)
    compact_time = time.monotonic() - start
    automatic = root / "ordinary.project"
    auto_written = None
    paired_times = []
    if args.expect_automatic:
        start = time.monotonic()
        auto_written = call(project, "project", "bundle-refs", "--into", automatic)
        auto_time = time.monotonic() - start
        layout = call(project, "project", "inspect-bundle", automatic)["project_archive_inspection"]
        representation = "family_framed" if layout.get("family_framed") else (
            "compact" if layout["compact"] else "raw"
        )
        assert representation == args.expect_automatic, layout
        assert layout["encoded_archive_bytes"] == automatic.stat().st_size
        assert auto_written == {"schema": 1, "exchange": checked}
        auto_written = {**auto_written, "representation": representation, "inspection": layout}
        if args.paired_writes:
            paired_times.append({"order": ["compact", "automatic"], "compact": compact_time, "automatic": auto_time})
            pair = {"order": ["automatic", "compact"]}
            for kind in pair["order"]:
                extra = root / f"paired-{kind}"
                flags = ("--compact",) if kind == "compact" else ()
                start = time.monotonic()
                result = call(project, "project", "bundle-refs", "--into", extra, *flags)
                pair[kind] = time.monotonic() - start
                assert result["exchange"] == checked
                reference = automatic if kind == "automatic" else compact
                assert digest(extra) == digest(reference)
                extra.unlink()
            paired_times.append(pair)
    initial = digest(source)
    original_bytes = source.stat().st_size
    unavailable = root / "unavailable"
    unavailable.mkdir()
    for owner in [project] + originals:
        owner.rename(unavailable / owner.name)
    budget = ("--byte-budget", str(2 << 30))
    if args.process_cut:
        cut_on_staging(root, source, "frame-bundle")
        assert digest(source) == initial
    conversion = call(root, "project", "frame-bundle", source, "--into", framed, *budget)
    refused = root / "not-published"
    refusal = call(root, "project", "frame-bundle", source, "--into", refused,
                   "--placement-work", "1", ok=False)
    assert "planning budget" in refusal and not refused.exists()
    original_frame = digest(framed)
    call(root, "project", "frame-bundle", source, "--into", framed, *budget, ok=False)
    assert digest(framed) == original_frame
    source.rename(unavailable / source.name)
    if args.process_cut:
        cut_on_staging(root, framed, "unframe-bundle")
        assert digest(framed) == original_frame
    unpack = call(root, "project", "unframe-bundle", framed, "--into", reconstructed, *budget)
    assert digest(reconstructed) == initial and reconstructed.stat().st_size == original_bytes
    if auto_written:
        observed = call(root, "project", "inspect-bundle", automatic)["project_archive_inspection"]
        assert observed["snapshot"] == snapshot and not observed["payload_verified"]
        assert observed.get("family_framed", False) == (args.expect_automatic == "family_framed")
        auto_proof = call(root, "project", "check-bundle", automatic)["project_archive_stream_check"]
        assert auto_proof["archive"]["snapshot"] == snapshot
        restored = root / "ordinary-restored"
        call(root, "project", "restore-refs", automatic, "--packed", "--into", restored)
        verified = call(restored, "project", "doctor", "main", "--deep")["verification"]
        assert verified["snapshot"] == snapshot
    whole = call(root, "project", "check-bundle", reconstructed)["project_archive_stream_check"]
    assert whole["archive"]["project"] == checked["project"]
    assert whole["archive"]["snapshot"] == snapshot
    assert whole["archive"]["refs"] == checked["refs"]
    select = ("--expect-project", checked["project"], "--expect-snapshot", snapshot)
    for path in expected:
        select += ("--path", path)
    selected_archive = automatic if args.expect_automatic == "family_framed" else framed
    narrow = call(root, "project", "recover-bundle-paths", selected_archive, "--into", exported, *select, *budget)
    proof = narrow["project_archive_workspace_path_export"]
    assert not proof["full_archive_verified"]
    assert {x: digest(exported / x) for x in expected} == expected
    assert set(path.relative_to(exported).as_posix() for path in exported.rglob("*") if path.is_file()) == set(expected)
    actual = proof["family_frame_work"]["decoded_bytes"]
    refusal = call(root, "project", "recover-bundle-paths", selected_archive, "--into", refused, *select, *budget,
                   "--decode-byte-budget", str(actual - 1), ok=False)
    assert ("budget" in refusal or "admission" in refusal) and not refused.exists()
    call(root, "project", "recover-bundle-paths", selected_archive, "--into", refused, *select, *budget,
         "--decode-byte-budget", str(actual))
    assert {x: digest(refused / x) for x in expected} == expected
    print(json.dumps({
        "native_sha256": initial,
        "framed_sha256": original_frame,
        "binary_sha256": digest(ravel),
        "pins": pins,
        "original_bytes": original_bytes,
        "original_native_archive_unavailable": True,
        "ordinary_backup": auto_written,
        "paired_write_seconds": paired_times,
        "selected_from_ordinary_archive": selected_archive == automatic,
        "large_revision_hashes": [digest(path) for path in args.large or []],
        "compact_bytes": compact.stat().st_size,
        "framed_bytes": framed.stat().st_size,
        "full_native_stream_byte_identical": True,
        "owner_repositories_unavailable": True,
        "no_clobber_and_budget_refusals": True,
        "observed_process_cuts": 2 if args.process_cut else 0,
        "framing": conversion["project_archive_frame"],
        "reconstruction": unpack["project_archive_frame"],
        "selected": {**proof["family_frame_work"], "files": expected},
    }, sort_keys=True))
