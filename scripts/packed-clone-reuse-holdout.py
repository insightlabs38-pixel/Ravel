#!/usr/bin/env python3
"""Measure matched fresh packed receives from one immutable local source."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("ravel", type=Path)
p.add_argument("remote", type=Path)
p.add_argument("native_tip")
p.add_argument("scratch", type=Path)
p.add_argument("--byte-budget", type=int, default=8 << 30)
p.add_argument("--order", default="stream,reuse,reuse,stream")
args = p.parse_args()
binary, remote = args.ravel.resolve(), args.remote.resolve()
base = [binary, "--json", "remote", "clone", remote, "--expect-head", args.native_tip,
        "--packed", "--no-checkout", "--byte-budget", str(args.byte_budget)]
expected = None
order = args.order.split(",")
assert set(order) == {"stream", "reuse"}

for number, arm in enumerate(order):
    with tempfile.TemporaryDirectory(prefix="ravel-pack-clone-pair-", dir=args.scratch) as temp:
        root = Path(temp)
        destination = root / "received"
        command = [*base, "--into", destination]
        if arm == "reuse":
            command.append("--reuse-pack")
        with (root / "result.json").open("wb") as out, (root / "stderr.txt").open("wb") as err:
            start = time.monotonic_ns()
            child = subprocess.Popen(command, stdout=out, stderr=err)
            _, status, usage = os.wait4(child.pid, 0)
            child.returncode = os.waitstatus_to_exitcode(status)
            elapsed = time.monotonic_ns() - start
        assert child.returncode == 0, (command, (root / "stderr.txt").read_text())
        receipt = json.loads((root / "result.json").read_text())
        verified = json.loads(subprocess.check_output([
            binary, "--json", "--at", destination, "verify", "--deep",
        ], text=True))["verification"]
        equal = (receipt["transfer"], verified)
        if expected is None:
            expected = equal
        assert equal == expected
        assert receipt.get("reused_blob_pack", False) == (arm == "reuse")
        if arm == "reuse":
            name = receipt["pack"]["pack"] + ".pack"
            subprocess.check_call(["cmp", "-s", remote / "data/.ravel/pool/packs" / name,
                                   destination / ".ravel/pool/packs" / name])
        assert receipt["transfer"]["commit"] == args.native_tip and verified["deep"]
        assert [entry.name for entry in destination.iterdir()] == [".ravel"]
        allocated = int(subprocess.check_output(
            ["du", "-sB1", destination / ".ravel/pool"], text=True).split()[0])
        print(json.dumps({"arm": arm, "number": number, "elapsed_ms": elapsed // 1_000_000,
                          "user_seconds": usage.ru_utime, "system_seconds": usage.ru_stime,
                          "peak_rss_kib_linux": usage.ru_maxrss, "allocated_pool_bytes": allocated,
                          "exact_native_tip": args.native_tip, "pack": receipt["pack"]["pack"],
                          "decoded_bytes": receipt["transfer"]["payload_bytes"],
                          "independent_deep_verification": True}, sort_keys=True), flush=True)
