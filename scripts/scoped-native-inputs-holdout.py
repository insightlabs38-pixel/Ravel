#!/usr/bin/env python3
"""Run a tiny pinned projection across two actual independent repositories."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import tempfile

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("ravel", type=Path)
p.add_argument("engine_git", type=Path)
p.add_argument("engine_commit")
p.add_argument("codec_git", type=Path)
p.add_argument("codec_commit")
a = p.parse_args()
binary = a.ravel.resolve(strict=True)

with tempfile.TemporaryDirectory(prefix="ravel-scoped-native-holdout-") as folder:
    root = Path(folder)
    project = root / "project"
    project.mkdir()
    def run(at, *words, reject=False):
        out = subprocess.run([binary, "--at", at, "--json", *words], timeout=300,
                             capture_output=True)
        if not reject and out.returncode:
            raise RuntimeError(f"{words!r}: {out.stderr.decode(errors='replace')}")
        if reject:
            assert out.returncode != 0
        return json.loads(out.stdout)

    owner = {}
    run(project, "project", "init", "scoped-native-holdout")
    for name, source, pin in (("codec", a.codec_git, a.codec_commit),
                              ("engine", a.engine_git, a.engine_commit)):
        owner[name] = root / name
        run(root, "git", "import", source.resolve(strict=True), "--from-commit", pin,
            "--checkout", "--preserve-signed", "--compact-blobs", "--group-metadata",
            "--into", owner[name])
        run(project, "project", "component", "add", name, "--repo", owner[name],
            "--mount", name)
    spare = root / "unrelated-owner"
    spare.mkdir()
    run(spare, "init")
    (spare / "unrelated").write_bytes(b"independent optional owner")
    run(spare, "add", "unrelated")
    identity = ("--author-name", "Fixture", "--author-email", "fixture@example.test")
    run(spare, "commit", "-m", "Unselected component", *identity)
    run(project, "project", "component", "add", "unrelated", "--repo", spare, "--mount", "unused")
    engine = owner["engine"]
    config = engine / "focused.toml"
    (engine / "omitted.bin").write_bytes(b"\xab" * (32 << 20))
    expected = (engine / "README.md").read_bytes() + (owner["codec"] / "qoi.h").read_bytes()
    plan = """
schema=1
name='exact-native-source-scope'
isolated_jobs=2
[isolated_checkout]
entries=30
bytes=131072
[[tasks]]
name='app'
argv=['/bin/sh','-ec','test ! -e engine/omitted.bin && test ! -e codec && cp engine/README.md app.out']
inputs=['engine/README.md']
inputs_only=true
outputs=['app.out']
[[tasks]]
name='codec'
argv=['/bin/sh','-ec','test ! -e engine && cp codec/qoi.h codec.out']
inputs=['codec/qoi.h']
inputs_only=true
outputs=['codec.out']
[[tasks]]
name='join'
needs=['app','codec']
argv=['/bin/sh','-ec','test ! -e codec/qoi.h && test ! -e engine/omitted.bin && cat app.out codec.out > result']
inputs_only=true
outputs=['result']
"""
    config.write_text(plan)
    run(engine, "add", "focused.toml", "omitted.bin")
    run(engine, "commit", "-m", "Pinned projected native build", *identity)
    snapshot = run(project, "project", "snapshot", "create")["snapshot"]["id"]
    (engine / "README.md").write_bytes(b"dirty worktree not a task input")
    records = []
    for ordinal in range(2):
        record = run(project, "pipeline", "run", "focused.toml", "--trusted-host",
                     "--snapshot", snapshot, "--component", "engine")["run"]
        assert record["state"] == "succeeded" and record["full_coverage"]
        assert not record.get("task_replays")
        assert all(row["state"] == "succeeded" for row in record["attempts"])
        records.append(record["id"])
        proof = run(project, "pipeline", "artifacts", record["id"], "--project")["artifacts"]
        final, = (item["artifact"] for item in proof if item["task"] == "join")
        out = root / f"output-{ordinal}"
        run(project, "pipeline", "export-artifact", final["id"], "--project", "--into", out)
        assert (out / "result").read_bytes() == expected
    assert records[0] != records[1]
    config.write_text(plan.replace("inputs_only=true", "inputs_only=false"))
    run(engine, "add", "focused.toml")
    run(engine, "commit", "-m", "Full checkout control", *identity)
    control = run(project, "project", "snapshot", "create", "--expect", snapshot,
                  "--pin", "engine=@")["snapshot"]["id"]
    failure = run(project, "pipeline", "run", "focused.toml", "--trusted-host",
                  "--snapshot", control, "--component", "engine", reject=True)["run"]
    assert failure["state"] == "failed"
    config.write_text(plan)
    reviewed_engine = b"reviewed exact engine update\n"
    (engine / "README.md").write_bytes(reviewed_engine)
    run(engine, "add", "focused.toml", "README.md")
    run(engine, "commit", "-m", "Independent Project input update", *identity)
    updated = run(project, "project", "snapshot", "create", "--expect", control,
                  "--pin", "engine=@")["snapshot"]["id"]
    spare.rename(root / "owner-now-offline")
    focused = run(project, "pipeline", "run", "focused.toml", "--trusted-host",
                  "--snapshot", updated, "--component", "engine", "--focus-from", snapshot)["run"]
    assert focused["state"] == "succeeded" and not focused["full_coverage"]
    focus = focused["impact"]["source_projection"]
    assert focus["declared_paths"] == ["codec/qoi.h", "engine/README.md"]
    assert focus["source_bytes"] == len(reviewed_engine) + (owner["codec"] / "qoi.h").stat().st_size
    assert not focused.get("task_replays")
    artifacts = run(project, "pipeline", "artifacts", focused["id"], "--project")["artifacts"]
    join, = (item["artifact"] for item in artifacts if item["task"] == "join")
    selected = root / "focused-output"
    run(project, "pipeline", "export-artifact", join["id"], "--project", "--into", selected)
    assert (selected / "result").read_bytes() == reviewed_engine + (owner["codec"] / "qoi.h").read_bytes()
    (root / "owner-now-offline").rename(spare)
    config.write_text(plan.replace("inputs=['engine/README.md']",
                                  "inputs=['engine/README.md','engine/omitted.bin']"))
    run(engine, "add", "focused.toml")
    run(engine, "commit", "-m", "Over-budget declared input control", *identity)
    wide = run(project, "project", "snapshot", "create", "--expect", updated,
               "--pin", "engine=@")["snapshot"]["id"]
    spare.rename(root / "owner-now-offline")
    before = run(project, "pipeline", "list", "--project")["runs"]
    rejected = subprocess.run([
        binary, "--at", project, "--json", "pipeline", "run", "focused.toml", "--trusted-host",
        "--snapshot", wide, "--component", "engine", "--focus-from", snapshot,
    ], timeout=300, capture_output=True)
    assert rejected.returncode and not rejected.stdout
    assert b"cannot admit focused source before checkout" in rejected.stderr, rejected.stderr
    assert run(project, "pipeline", "list", "--project")["runs"] == before
    print(json.dumps({
        "engine_git": a.engine_commit, "codec_git": a.codec_commit, "pinned_snapshot": snapshot,
        "distinct_fresh_runs": records, "full_checkout_budget_control_refused": True,
        "excluded_tracked_body_bytes": 32 << 20, "per_task_checkout_budget_bytes": 131072,
        "proven_exact_project_artifact_sha256": sha256(expected).hexdigest(),
        "dirty_source_bytes_not_used": True, "focused_capture": focus,
        "excluded_component_owner_offline_during_focused_capture": True,
        "oversize_union_rejected_before_task_checkout_or_run_creation": True,
    }, sort_keys=True))
