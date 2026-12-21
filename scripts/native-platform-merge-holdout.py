#!/usr/bin/env python3
"""Reconcile two host variants of the repository's real static-site Pipeline."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import tempfile
import tomllib

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("ravel", type=Path)
a = p.parse_args()
binary = a.ravel.resolve(strict=True)
source = Path(__file__).resolve().parents[1] / "examples/static/pipeline.toml"
fallback = ["cp", "source.html", "index.html"]
linux = ["/bin/cp", "--", "source.html", "index.html"]
windows = ["powershell", "-NoProfile", "-NonInteractive", "-Command",
           "[IO.File]::Copy((Join-Path (Get-Location) 'source.html'), (Join-Path (Get-Location) 'index.html'))"]
base_row = f"argv_by_platform = {{ linux = {json.dumps(fallback)} }}\n"
linux_row = f"argv_by_platform = {{ linux = {json.dumps(linux)} }}\n"
windows_row = f"argv_by_platform = {{ linux = {json.dumps(fallback)}, windows = {json.dumps(windows)} }}\n"
original = source.read_text()
assert original.count("outputs =") == 1


with tempfile.TemporaryDirectory(prefix="ravel-platform-variants-") as path:
    repo = Path(path)
    config = repo / "pipeline.toml"
    specimen = b"<html><p>Portable Pipeline action from merged program variants.</p></html>\n"
    (repo / "source.html").write_bytes(specimen)

    def r(*args, expected=True):
        run = subprocess.run([binary, "--at", repo, "--json", *args],
                             capture_output=True, timeout=120)
        if (run.returncode == 0) != expected:
            raise RuntimeError(f"{args!r}: {run.stderr.decode(errors='replace')}")
        return json.loads(run.stdout) if expected else run.stderr.decode(errors="replace")

    def save(row, message):
        config.write_text(original.replace("outputs =", row + "outputs ="))
        r("add", "pipeline.toml", "source.html")
        return r("commit", "-m", message, "--author-name", "Fixture",
                 "--author-email", "fixture@example.test")["commit"]

    r("init")
    base = save(base_row, "Record the portable baseline")
    r("branch", "windows")
    ours = save(linux_row, "Revise Linux invocation")
    r("switch", "windows")
    theirs = save(windows_row, "Declare Windows invocation")
    r("switch", "main")
    plan = r("pipeline", "merge-plan", "pipeline.toml", "--base", f"commit:{base}",
             "--ours", f"commit:{ours}", "--theirs", f"commit:{theirs}")["merge"]
    assert plan["conflicts"] == []
    assert tomllib.loads(plan["toml"])["tasks"][0]["argv_by_platform"] == {
        "linux": linux, "windows": windows}
    assert "stopped at 1 conflict" in r("merge", "windows", expected=False)
    before = config.read_bytes()
    r("merge", "--resolve-pipeline", "pipeline.toml")
    assert config.read_bytes() == before
    r("merge", "--continue", "--message", "Merge independent native execution variants",
      "--author-name", "Fixture", "--author-email", "fixture@example.test")
    merged = r("show", "@")["id"]
    assert config.read_text() == plan["toml"]
    checked = r("pipeline", "validate", "pipeline.toml", "--from", "main")
    assert checked["pipeline"] == plan["pipeline"]
    receipt = r("pipeline", "run", "pipeline.toml", "--from", "main", "--trusted-host")["run"]
    assert receipt["history"] == merged and receipt["pipeline"] == plan["pipeline"]
    assert receipt["state"] == "succeeded" and receipt["full_coverage"]
    assert receipt["native_programs"]["os"] == "linux"
    artifact, = r("pipeline", "artifacts", receipt["id"])["artifacts"]
    destination = repo / "artifact"
    r("pipeline", "export-artifact", artifact["artifact"]["id"], "--into", destination)
    assert (destination / "index.html").read_bytes() == specimen
    r("verify", "--deep")
    print(json.dumps({
        "pipeline_source": "examples/static/pipeline.toml", "pipeline": plan["pipeline"],
        "base": base, "linux_edit": ours, "windows_edit": theirs, "merged": merged,
        "artifact": artifact["artifact"]["id"], "exact_output_sha256": sha256(specimen).hexdigest(),
        "run_os": "linux", "both_argument_vectors_preserved": True,
        "text_conflict_resolved_from_exact_commits": True,
    }, sort_keys=True))
