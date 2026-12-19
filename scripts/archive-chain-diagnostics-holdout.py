#!/usr/bin/env python3
"""Check diagnostics and scratch cleanup against a real three-step local archive."""
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile

tool = Path(sys.argv[1]).resolve(strict=True)
scratch = Path(sys.argv[2]).resolve(strict=True)

with tempfile.TemporaryDirectory(dir=scratch, prefix="ravel-backup-chain-fault-") as tmp:
    base = Path(tmp)
    repo = base / "repo"
    verify = base / "verify"
    repo.mkdir()
    verify.mkdir()

    def run(*args, error=None):
        process = subprocess.run([tool, "--at", repo, "--json", *args], capture_output=True)
        if error:
            assert process.returncode != 0 and not process.stdout, (args, process)
            produced = json.loads(process.stderr)
            assert all(x in produced["message"] for x in error), produced
            return produced
        assert process.returncode == 0, (args, process.stderr)
        return json.loads(process.stdout)

    run("init")
    archives = []
    previous = None
    for i in range(4):
        (repo / "data").write_bytes(bytes([i + 5]) * (512 << 10))
        run("add", "data")
        run("commit", "-m", f"fixture {i}", "--author-name", "Fixture", "--author-email", "fixture@example.test")
        head = run("show", "@")["id"]
        output = base / f"part-{i}.ravel"
        flags = ["--base", previous] if previous else []
        if i % 2 == 0:
            flags.append("--compact")
        run("bundle", "write", "--into", str(output), *flags)
        archives.append(output)
        previous = head

    inputs = [p.read_bytes() for p in archives]
    good = ["bundle", "verify", str(archives[1]), "--base", str(archives[0]),
            "--then", str(archives[2]), "--then", str(archives[3]), "--scratch", str(verify)]
    receipt = run(*good)
    assert receipt["chain"]["increments"][-1]["commit"] == previous
    assert not list(verify.iterdir())

    damaged = base / "damaged-final.ravel"
    damaged.write_bytes(inputs[-1][:-1])
    bad = list(good)
    bad[bad.index(str(archives[3]))] = str(damaged)
    failed = run(*bad, error=["increment 3 of 3", "damaged-final.ravel"])
    assert not list(verify.iterdir())
    bad = list(good)
    bad[bad.index(str(archives[0]))] = str(damaged)
    first = run(*bad, error=["base archive", "damaged-final.ravel"])
    assert not list(verify.iterdir())
    assert run(*good) == receipt
    assert inputs == [p.read_bytes() for p in archives]
    print(json.dumps({"archive_parts": 4, "exact_head": previous, "late_error": failed["code"],
                      "base_error": first["code"], "reported_failed_increment": 3,
                      "successful_retry": True, "scratch_empty_after_each_operation": True,
                      "input_bytes_unchanged": True, "binary_sha256": hashlib.sha256(tool.read_bytes()).hexdigest()},
                     sort_keys=True))
