#!/usr/bin/env python3
"""Verify a bounded/resumed probe across a controlled regression on real Git ancestry."""
import json
import pathlib
import subprocess
import sys
import tempfile

ravel, source, scratch = [pathlib.Path(i).resolve(strict=True) for i in sys.argv[1:]]
pin = "4ee6dbe422f05025a26388a8a863ba4b99e43bb7"
pipeline = """schema = 1
name = 'native-probe-dogfood'
[[tasks]]
name = 'baseline'
argv = ['/bin/sh', '-c', 'test -f Cargo.toml && test -f README.md']
[[tasks]]
name = 'check'
needs = ['baseline']
argv = ['/bin/sh', '-c', 'grep -qx healthy probe-mode.txt']
"""
with tempfile.TemporaryDirectory(dir=scratch, prefix="ravel-repository-bisect-") as temp:
    d = pathlib.Path(temp)
    donor, native = d / "git", d / "native"
    subprocess.run(["git", "clone", "--quiet", "--no-hardlinks", "--single-branch",
                    "--branch", "compat-holdout", str(source), str(donor)], check=True)

    def git(*cmd):
        return subprocess.check_output(["git", "-C", str(donor), "-c", "user.name=Fixture",
                                       "-c", "user.email=fixture@example.invalid",
                                       "-c", "commit.gpgsign=false", *cmd]).decode().strip()

    def call(*cmd, succeeds=True):
        result = subprocess.run([str(ravel), "--at", str(native), "--json", *map(str, cmd)],
                                capture_output=True)
        assert (result.returncode == 0) == succeeds, (cmd, result.stdout, result.stderr)
        return json.loads(result.stdout)

    assert git("rev-parse", "HEAD") == pin
    # The planning fixture executes only ordinary tracked files. Keep the
    # original symlink in historical ancestry, but not in the 25 probe trees.
    assert git("ls-tree", "HEAD", "HomebrewFormula").startswith("120000 blob ")
    git("rm", "--quiet", "HomebrewFormula")
    (donor / "probe.toml").write_text(pipeline)
    refs = []
    for step in range(25):
        (donor / "probe-mode.txt").write_text("healthy\n" if step < 17 else "regressed\n")
        (donor / "probe-stepping.txt").write_text(f"{step}\n")
        git("add", "probe.toml", "probe-mode.txt", "probe-stepping.txt")
        git("commit", "--quiet", "-m", f"controlled fixture step {step}")
        refs.append(git("rev-parse", "HEAD"))
    count = int(git("rev-list", "--count", "HEAD"))
    assert count == 315
    imported = subprocess.run([str(ravel), "--json", "git", "import", str(donor),
                               "--branch", "compat-holdout", "--into", str(native)],
                              capture_output=True, check=True)
    assert json.loads(imported.stdout)["import"]["mapped_objects"] >= 1428
    ids = [call("git", "map", refs[i])["native"] for i in (0, 16, 17, 24)]
    good, want_good, want_bad, bad = ids
    assert call("verify", "--deep")["verification"]["objects"]["commits"] == count
    modified = native / "probe-mode.txt"
    modified.write_text("uncommitted workspace remains untouched\n")

    def run(rev, succeeds):
        return call("pipeline", "run", "probe.toml", "--from", rev, "--trusted-host",
                    succeeds=succeeds)["run"]["id"]

    evidence = [run(good, True), run(bad, False)]

    def probe(number):
        run_flags = [flag for id in evidence for flag in ("--run", id)]
        return call("pipeline", "bisect", "--good", good, "--bad", bad, "--task", "check",
                    *run_flags, "--probe", "trusted-host", "--pipeline", "probe.toml",
                    "--probe-budget", str(number))

    first = probe(2)
    assert first["probes"]["stop"] == "budget_reached"
    assert len(first["probes"]["runs"]) == 2
    evidence += first["probes"]["runs"]
    resumed = probe(6)
    final = resumed["bisect"]
    assert final["status"] == "adjacent_observed_boundary"
    assert final["latest_good"] == want_good and final["earliest_bad"] == want_bad
    evidence += resumed["probes"]["runs"]
    assert probe(1)["probes"]["runs"] == []
    assert call("git", "map", refs[-1])["native"] == bad
    assert modified.read_text() == "uncommitted workspace remains untouched\n"
    print(json.dumps({"real_ancestor": pin, "commits": count,
                      "bisect_window": final["commits"], "additional_runs": len(evidence) - 2,
                      "observed_pass": want_good, "observed_failure": want_bad,
                      "empty_replay_after_boundary": True}, sort_keys=True))
