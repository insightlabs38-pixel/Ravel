#!/usr/bin/env python3
"""Compare two released checkout routes and exact multi-pack source reuse."""
import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import tempfile
import time

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("before", type=Path)
p.add_argument("candidate", type=Path)
p.add_argument("engine_git", type=Path)
p.add_argument("engine_commit")
p.add_argument("codec_git", type=Path)
p.add_argument("codec_commit")
a = p.parse_args()
before, candidate = (path.resolve(strict=True) for path in (a.before, a.candidate))
assert sha256(before.read_bytes()).digest() != sha256(candidate.read_bytes()).digest()
engine_git, codec_git = (path.resolve(strict=True) for path in (a.engine_git, a.codec_git))


def run(binary, at, *args, reject=False):
    out = subprocess.run([binary, "--json", "--at", at, *args], capture_output=True, timeout=360)
    if reject:
        assert out.returncode, args
        return
    if out.returncode:
        raise RuntimeError(f"{args!r}: {out.stderr.decode(errors='replace')}")
    return json.loads(out.stdout)


def inventory(root):
    content = sha256()
    for parent, dirs, files in os.walk(root):
        dirs[:] = sorted(x for x in dirs if x != ".ravel")
        for name in sorted(files):
            file = Path(parent) / name
            assert file.is_file() and not file.is_symlink()
            with file.open("rb") as source:
                body = sha256(source.read()).hexdigest()
            row = (file.relative_to(root).as_posix(), file.stat().st_mode & 0o111, body)
            content.update(json.dumps(row).encode() + b"\n")
    return content.hexdigest()


def add_body(owner, payload):
    (owner / "additional-history.txt").write_bytes(payload)
    run(candidate, owner, "add", "additional-history.txt")
    return run(candidate, owner, "commit", "-m", "Independent pack extension",
               "--author-name", "Fixture", "--author-email", "fixture@example.test")["commit"]


with tempfile.TemporaryDirectory(prefix="ravel-pack-forest-") as folder:
    root = Path(folder)
    owner, other, extension = (root / name for name in ("engine", "codec", "extension"))
    remote = root / "remote"
    for name, source, pin, checkout in (
        (owner, engine_git, a.engine_commit, ("--checkout",)),
        (other, codec_git, a.codec_commit, ()),
    ):
        run(candidate, root, "git", "import", source, "--from-commit", pin,
            "--preserve-signed", "--compact-blobs", "--group-metadata", *checkout, "--into", name)
    original = run(candidate, owner, "show", "@")["id"]
    seed = run(candidate, root, "remote", "init", remote, "--seed", owner, "--seed-commit", original)
    first = seed["seed"]["pack"]["pack"]
    payload = b"retained exact source extension\n" * (1 << 19)
    new = add_body(owner, payload)
    extension.mkdir()
    run(candidate, extension, "init")
    add_body(extension, payload)
    retained = root / "retained.rvp"
    irrelevant = root / "qoi.rvp"
    run(candidate, extension, "pack", "from-revision", "--compact", "--into", retained)
    run(candidate, other, "pack", "from-revision", "--compact", "--into", irrelevant)
    attachment = run(candidate, remote / "data", "pack", "attach", retained)
    second = attachment["attachment"]["pack"]
    ignored = run(candidate, remote / "data", "pack", "attach", irrelevant)["attachment"]["pack"]
    assert len({first, second, ignored}) == 3
    run(candidate, owner, "remote", "push", remote, "--expect", original)
    # Push keeps a loose copy. Remove only that disposable fixture's known
    # redundant name after extracting and comparing its single attached Blob.
    catalog = remote / "data/.ravel/pool/packs/state.sqlite"
    with sqlite3.connect(catalog.as_uri() + "?mode=ro", uri=True) as db:
        [(blob,)] = db.execute(
            "SELECT hex(b.blob) FROM packed_blobs b JOIN packs p ON p.seq=b.pack "
            "WHERE p.identity=?", (bytes.fromhex(second),))
    selected = blob.lower()
    recovered = root / "prepared-exact-extension"
    run(candidate, owner, "pack", "extract", retained, selected, "--into", recovered)
    assert recovered.read_bytes() == payload
    duplicate = remote / "data/.ravel/pool/objects" / selected[:2] / selected[2:]
    if duplicate.exists():
        assert duplicate.is_file() and not duplicate.is_symlink()
        duplicate.unlink()
    run(candidate, remote / "data", "verify", "--deep")

    for source in (owner, other, extension):
        source.rename(source.with_name(source.name + "-offline"))
    outcomes = []
    previous = None
    for index, arm in enumerate(("before", "auto", "loose", "auto", "before", "loose",
                                 "auto", "before", "loose")):
        binary = before if arm == "before" else candidate
        flags = ("--loose",) if arm == "loose" else ()
        out = root / f"receiver-{index}"
        started = time.monotonic_ns()
        actual = run(binary, root, "remote", "clone", remote, "--expect-head", new, "--into", out, *flags)
        elapsed = (time.monotonic_ns() - started) // 1_000_000
        checked = run(candidate, out, "verify", "--deep")["verification"]
        assert checked["deep"] and actual["transfer"]["commit"] == new
        footprint = int(subprocess.check_output(
            ["du", "-sB1", str(out / ".ravel/pool")], text=True).split()[0])
        row = (actual["transfer"], checked, inventory(out))
        if previous is not None:
            assert row == previous
        previous = row
        packed = [actual["pack"]["pack"], *(r["pack"] for r in actual["additional_packs"])] if arm == "auto" else []
        assert set(packed) == ({first, second} if arm == "auto" else set())
        assert actual.get("reused_blob_pack", False) == (arm == "auto")
        assert ignored not in packed
        shutil.rmtree(out)
        outcomes.append({"route": arm, "elapsed_ms": elapsed, "allocated_pool_bytes": footprint,
                         "decoded_bytes": actual["transfer"]["payload_bytes"], "pack_ids": packed,
                         "exact_worktree_receipt": row[2]})
    no_target = root / "one-byte-short"
    run(candidate, root, "remote", "clone", remote, "--expect-head", new, "--into", no_target,
        "--byte-budget", str(outcomes[0]["decoded_bytes"] - 1), reject=True)
    assert not no_target.exists()
    print(json.dumps({
        "engine_git": a.engine_commit, "unrelated_codec_git": a.codec_commit, "exact_native_tip": new,
        "source_pack_ids": [first, second], "omitted_pack_id": ignored, "pairs": outcomes,
        "all_source_owners_offline": True, "independent_deep_verification": True,
        "one_byte_short_no_destination": True,
    }, sort_keys=True))
