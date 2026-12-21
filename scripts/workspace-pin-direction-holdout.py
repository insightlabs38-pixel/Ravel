#!/usr/bin/env python3
"""Check independent Workspace pin directions on actual Ravel and QOI histories."""
import argparse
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

with tempfile.TemporaryDirectory(prefix="ravel-workspace-directions-") as folder:
    root = Path(folder)
    project = root / "project"
    project.mkdir()

    def run(at, *words, human=False):
        args = [binary, "--at", at] + ([] if human else ["--json"])
        out = subprocess.run([*args, *words], capture_output=True, timeout=300)
        if out.returncode:
            raise RuntimeError(f"{words!r}: " + out.stderr.decode(errors="replace"))
        return out.stdout.decode() if human else json.loads(out.stdout)

    def edit(owner, name):
        (owner / name).write_text(f"committed {name}\n")
        run(owner, "add", name)
        return run(owner, "commit", "-m", name,
                   "--author-name", "Fixture", "--author-email", "fixture@example.test")["commit"]

    run(project, "project", "init", "direction-fixture")
    for name, source, exact in (("codec", a.codec_git, a.codec_commit),
                                ("engine", a.engine_git, a.engine_commit)):
        owner = root / name
        run(root, "git", "import", source.resolve(strict=True), "--from-commit", exact,
            "--preserve-signed", "--compact-blobs", "--group-metadata", "--checkout", "--into", owner)
        run(project, "project", "component", "add", name, "--repo", owner, "--mount", name)
    original = run(project, "project", "snapshot", "create")["snapshot"]
    engine = root / "engine"
    exact = run(engine, "show", "@")["id"]
    selected = edit(engine, "published.txt")
    snapshot = run(project, "project", "snapshot", "create", "--expect", original["id"],
                   "--pin", "engine=@")["snapshot"]
    run(project, "project", "workspace", "create", "view", "--from", snapshot["id"])
    run(engine, "branch", "previous", "--from", f"commit:{exact}")

    evidence = {}
    def state(expected, exact_head):
        report = run(project, "project", "workspace", "status", "view")
        rows = {item["name"]: item for item in report["components"]}
        assert rows["codec"]["head_relation"] == "pinned"
        assert rows["engine"]["head_relation"] == expected
        assert rows["engine"]["head"] == exact_head
        assert rows["engine"]["pinned"] == selected
        assert report["workspace"]["snapshot"] == snapshot["id"]
        assert run(project, "project", "snapshot", "show", "main")["snapshot"]["id"] == snapshot["id"]
        evidence[expected] = exact_head

    state("pinned", selected)
    local = edit(engine, "newer.txt")
    state("ahead", local)
    run(engine, "switch", "previous")
    state("behind", exact)
    summary = run(project, "project", "smartlog", "main", human=True)
    assert "behind the pin" in summary
    assert "--pin" not in summary
    independent = edit(engine, "divergent.txt")
    state("diverged", independent)

    work = root / "physical"
    run(project, "project", "workspace", "provision", "only-engine", "--from", snapshot["id"],
        "--component", "engine", "--into", work)
    partial = run(project, "project", "workspace", "status", "only-engine")
    rows = {item["name"]: item for item in partial["components"]}
    assert rows["codec"]["pinned_only"] and "head_relation" not in rows["codec"]
    assert rows["engine"]["head_relation"] == "pinned"
    run(project, "project", "doctor", snapshot["id"], "--deep")
    print(json.dumps({"native_pinned_head": selected, "observations": evidence,
                      "selected_snapshot": snapshot["id"], "qoi_pin_untouched": True,
                      "nonprovisioned_head_never_inferred": True,
                      "detached_snapshot_deep_verified": True,
                      "engine_git": a.engine_commit, "codec_git": a.codec_commit}, sort_keys=True))
