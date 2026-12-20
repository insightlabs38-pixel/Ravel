#!/usr/bin/env python3
"""Compare exact guarded inventory above the advisory capture's width."""
import argparse
import json
import resource
from pathlib import Path
import subprocess
import tempfile
import time


def low_fd():
    _, hard = resource.getrlimit(resource.RLIMIT_NOFILE)
    assert hard >= 48
    resource.setrlimit(resource.RLIMIT_NOFILE, (48, hard))


def fixture(new, old, scratch, width, checkpoint, pack_blobs):
    with tempfile.TemporaryDirectory(prefix="ravel-wide-root-", dir=scratch) as tmp:
        root = Path(tmp)
        pool = root / "bank"

        def invoke(bin, at, *args, reduced_fd=False, failure=None):
            result = subprocess.run(
                [bin, "--at", at, "--json", *args], capture_output=True,
                preexec_fn=low_fd if reduced_fd else None, text=True, check=False,
            )
            if failure is not None:
                assert result.returncode != 0 and failure in result.stderr, (args, result)
                return
            assert result.returncode == 0, (args, result)
            return json.loads(result.stdout)

        pool_id = invoke(new, root, "pool", "init", "--guarded", pool)["pool"]["id"]

        def make(n):
            member = root / f"owner-{n:03}"
            member.mkdir()
            invoke(new, member, "init", "--pool", pool)
            (member / "body").write_text(f"payload independently owned by {n}\n")
            invoke(new, member, "add", "body")
            invoke(new, member, "commit", "-m", f"owner {n}", "--author-name", "Fixture",
                   "--author-email", "fixture@example.test")
            return member

        def inventory(rc, *opts):
            return invoke(rc, root, "pool", "maintenance-plan", pool, "--expect-pool",
                          pool_id, *opts, reduced_fd=True)["maintenance_inventory"]

        owners = [make(n) for n in range(8)]
        small = inventory(new)
        receipt = small["frozen_root_capture"]["root_set"]
        old_small = inventory(old, "--expect-root-set", receipt)
        assert old_small["frozen_root_capture"]["root_set"] == receipt
        assert old_small["retained_objects_observed"] == small["retained_objects_observed"] == 24
        owners.extend(make(n) for n in range(8, width))
        member = owners[-1]
        (member / "index-only").write_text("staged for the last repository, not in its tip\n")
        staged_blob = invoke(new, member, "add", "index-only")["staged"][0]["object"]
        start = time.monotonic()
        wide = inventory(new)
        elapsed = (time.monotonic() - start) * 1000
        wide_receipt = wide["frozen_root_capture"]["root_set"]
        assert wide_receipt != receipt
        assert wide["registered"] == wide["observed"] == width
        assert wide["retained_objects_observed"] == width * 3 + 1
        assert wide["frozen_root_capture"]["writer_reservation_us"] == 0
        assert inventory(new, "--expect-root-set", wide_receipt)["frozen_root_capture"]["root_set"] == wide_receipt
        invoke(old, root, "pool", "maintenance-plan", pool, "--expect-pool", pool_id,
               "--expect-root-set", wide_receipt, reduced_fd=True, failure="enrollment exceeds its observation bound")
        result = {
            "members": width, "retained_objects": width * 3 + 1, "root_set": wide_receipt,
            "file_descriptor_limit": 48, "old_width_refused": True, "small_exact_receipt": receipt,
            "same_small_receipt": True, "writer_reservation_us": 0, "observe_ms": round(elapsed, 3),
        }
        if checkpoint:
            image = root / "recovery-image"
            restored = root / "recovered-pool"
            pins = [invoke(new, owner, "show", "@")["id"] for owner in owners]
            exported = invoke(new, root, "pool", "checkpoint", pool, "--into", image,
                              "--expect-pool", pool_id, "--expect-root-set", wide_receipt,
                              "--packed", reduced_fd=True)["checkpoint"]
            assert exported["objects"] == width * 3 + 1 and exported["repositories"] == width
            identity = exported["checkpoint"]
            check = invoke(new, root, "pool", "check-recovery", pool, image, "--expect-pool",
                           pool_id, "--expect-checkpoint", identity, reduced_fd=True)["recovery_check"]
            assert check["exact_root_set"]
            invoke(old, root, "pool", "verify-checkpoint", image,
                   reduced_fd=True, failure="format or scope bounds")
            invoke(new, root, "pool", "recover-checkpoint", image, "--into", restored,
                   "--guarded-live", "--expect-checkpoint", identity, failure="original pool path still exists")
            assert not restored.exists()
            pool.rename(root / "source-offline")
            packed_options = ["--pack-blobs"] if pack_blobs else []
            restored_receipt = invoke(
                new, root, "pool", "recover-checkpoint", image, "--into", restored,
                "--guarded-live", "--expect-checkpoint", identity, *packed_options, reduced_fd=True,
            )["checkpoint"]
            if pack_blobs:
                loose = root / "loose-control"
                invoke(new, root, "pool", "recover-checkpoint", image, "--into", loose,
                       "--guarded-live", "--expect-checkpoint", identity, reduced_fd=True)
                assert restored_receipt["installed_pool_format"] == 4
                assert restored_receipt["reused_image_blob_pack"]
                assert not (restored / "objects" / staged_blob[:2] / staged_blob[2:]).exists()
                before_pack = int(subprocess.check_output(["du", "-s", "-B1", loose]).split()[0])
                after_pack = int(subprocess.check_output(["du", "-s", "-B1", restored]).split()[0])
                result.update(reused_image_blob_pack=True, same_guarded_format=True,
                              loose_pool_allocated_bytes=before_pack, packed_pool_allocated_bytes=after_pack)
            for owner in owners:
                invoke(new, owner, "pool", "rebind", restored, "--expect", pool_id)
            final = invoke(new, root, "pool", "maintenance-plan", restored, "--expect-pool",
                           pool_id, "--expect-root-set", wide_receipt,
                           reduced_fd=True)["maintenance_inventory"]
            if pack_blobs:
                assert final["retained_objects_observed"] == width * 2
                assert final["packed"]["retained_packed_only_observed"] == width + 1
                assert final["packed"]["distinct_retained_objects_observed"] == width * 3 + 1
            else:
                assert final["retained_objects_observed"] == width * 3 + 1
            assert [invoke(old, owner, "show", "@")["id"] for owner in owners] == pins
            assert invoke(old, member, "verify", "--deep")["verification"]["staged"] == 1
            result.update(checkpoint=identity, verified_rebindings=width,
                          older_image_reader_refused=True, offline_source_recovery=True, staged_retained=True)
        print(json.dumps(result, sort_keys=True))


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("new", type=Path)
    ap.add_argument("old", type=Path)
    ap.add_argument("scratch", type=Path)
    ap.add_argument("--members", type=int, default=128)
    ap.add_argument("--checkpoint", action="store_true", help="Verify and recover the entire wide pool offline")
    ap.add_argument("--pack-blobs", action="store_true", help="Also compare packed-Blob guarded recovery against loose")
    ns = ap.parse_args()
    if ns.pack_blobs and not ns.checkpoint:
        ap.error("--pack-blobs requires --checkpoint")
    if not 17 <= ns.members <= 4096:
        ap.error("select a wider fixture within the current registry budget")
    fixture(*(p.resolve(strict=True) for p in (ns.new, ns.old, ns.scratch)), ns.members, ns.checkpoint, ns.pack_blobs)
