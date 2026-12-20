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


def fixture(new, old, scratch, width):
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

        for n in range(8):
            make(n)
        small = inventory(new)
        receipt = small["frozen_root_capture"]["root_set"]
        old_small = inventory(old, "--expect-root-set", receipt)
        assert old_small["frozen_root_capture"]["root_set"] == receipt
        assert old_small["retained_objects_observed"] == small["retained_objects_observed"] == 24
        for n in range(8, width):
            member = make(n)
        (member / "index-only").write_text("staged for the last repository, not in its tip\n")
        invoke(new, member, "add", "index-only")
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
        print(json.dumps({
            "members": width, "retained_objects": width * 3 + 1, "root_set": wide_receipt,
            "file_descriptor_limit": 48, "old_width_refused": True, "small_exact_receipt": receipt,
            "same_small_receipt": True, "writer_reservation_us": 0, "observe_ms": round(elapsed, 3),
        }, sort_keys=True))


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("new", type=Path)
    ap.add_argument("old", type=Path)
    ap.add_argument("scratch", type=Path)
    ap.add_argument("--members", type=int, default=128)
    ns = ap.parse_args()
    if not 17 <= ns.members <= 4096:
        ap.error("select a wider fixture within the current registry budget")
    fixture(*(p.resolve(strict=True) for p in (ns.new, ns.old, ns.scratch)), ns.members)
