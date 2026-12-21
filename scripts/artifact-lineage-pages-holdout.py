#!/usr/bin/env python3
"""Page retained exact artifact links across several hundred native cache Runs."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import tempfile

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("ravel", type=Path)
p.add_argument("--runs", type=int, default=300)
a = p.parse_args()
assert a.runs > 256
binary = a.ravel.resolve(strict=True)
readme = Path(__file__).resolve().parents[1] / "README.md"

with tempfile.TemporaryDirectory(prefix="ravel-artifact-pages-") as folder:
    root = Path(folder)

    def r(*args):
        return json.loads(subprocess.check_output([binary, "--json", "--at", root, *args], timeout=60))

    r("init")
    original = readme.read_bytes()
    (root / "input.md").write_bytes(original)
    (root / "pipeline.toml").write_text("""
schema=1
name='artifact-page-holdout'
isolated_jobs=2
[[tasks]]
name='copy'
argv=['/bin/cp','input.md','result.md']
inputs=['input.md']
outputs=['result.md']
deterministic_host_cache=true
""")
    r("add", "pipeline.toml", "input.md")
    r("commit", "-m", "Exact lineage pagination input", "--author-name", "Fixture",
      "--author-email", "fixture@example.test")

    def build():
        record = r("pipeline", "run", "pipeline.toml", "--from", "main", "--trusted-host",
                   "--host-cache-scope", "explicit-lineage-holdout")["run"]
        assert record["state"] == "succeeded"
        return record["id"]

    initial = [build() for _ in range(a.runs)]
    output, = r("pipeline", "artifacts", initial[0])["artifacts"]
    artifact = output["artifact"]["id"]
    lineage = lambda *extra: r("pipeline", "artifact-lineage", artifact, "--limit", "23", *extra)["artifact_lineage"]
    first = lineage()
    assert first["more_run_links"] and first["next_runs_after"]
    concurrent = build()
    seen = [item["run"] for item in first["runs"]]
    pages = 1
    cursor = first["next_runs_after"]
    while cursor:
        page = lineage("--after-run", cursor)
        seen.extend(item["run"] for item in page["runs"])
        pages += 1
        assert len(seen) <= a.runs
        cursor = page.get("next_runs_after")
    assert seen == list(reversed(initial)) and concurrent not in seen
    assert lineage()["runs"][0]["run"] == concurrent
    assert first["runs"][0]["reuse"]["producer"] == initial[0], first["runs"][0]
    into = root / "verified-output"
    r("pipeline", "export-artifact", artifact, "--into", into)
    assert (into / "result.md").read_bytes() == original
    print(json.dumps({
        "artifact": artifact, "stable_run_links": len(seen), "pages": pages,
        "exact_output_sha256": sha256(original).hexdigest(),
        "input": "Ravel README.md", "oldest_producing_run": initial[0],
        "initial_latest_run": initial[-1], "newer_run": concurrent,
        "cache_reuse_provenance_checked": True, "newer_run_did_not_shift_continuation": True,
        "output_verified_independently": True,
    }, sort_keys=True))
