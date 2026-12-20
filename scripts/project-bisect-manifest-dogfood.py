#!/usr/bin/env python3
"""Create an adjacent Project bisect failure caused only by a moved mount."""
import argparse
import json
import subprocess
import tempfile
from pathlib import Path

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("binary", type=Path)
parser.add_argument("scratch", type=Path)
parser.add_argument("--expect-manifest-change", action="store_true")
args = parser.parse_args()
bin = args.binary.resolve(strict=True)
scratch = args.scratch.resolve(strict=True)
expect_change = args.expect_manifest_change

with tempfile.TemporaryDirectory(prefix="ravel-bisect-manifest-", dir=scratch) as run:
    root = Path(run)
    app, dep, project = (root / directory for directory in ("app", "dep", "project"))
    for directory in (app, dep, project):
        directory.mkdir()

    def call(at, *args, json_mode=True, code=0):
        out = subprocess.run(
            [bin, "--at", at, *(["--json"] if json_mode else []), *args],
            capture_output=True,
        )
        assert out.returncode == code, (args, out.returncode, out.stdout, out.stderr)
        return json.loads(out.stdout) if json_mode else out.stdout

    config = "schema=1\nname='layout'\n[[tasks]]\nname='check'\nargv=['/bin/sh','-c','test -f support/reference']\n"
    (app / "pipeline.toml").write_text(config)
    (dep / "reference").write_text("known release input\n")
    for path, filename in ((app, "pipeline.toml"), (dep, "reference")):
        call(path, "init")
        call(path, "add", filename)
        call(path, "commit", "-m", "Exact input", "--author-name", "Fixture", "--author-email", "fixture@example.invalid")
    call(project, "project", "init", "layout-regression")
    for name, path, mount in (("app", app, "app"), ("dep", dep, "support")):
        call(project, "project", "component", "add", name, "--repo", str(path), "--mount", mount)
    first = call(project, "project", "snapshot", "create")["snapshot"]["id"]
    before = call(project, "project", "manifest")
    dep_id = next(c["id"] for c in before["manifest"]["components"] if c["name"] == "dep")
    toml = call(project, "project", "manifest", json_mode=False)
    assert toml.count(b'mount = "support"') == 1
    edited = root / "moved.toml"
    edited.write_bytes(toml.replace(b'mount = "support"', b'mount = "support-v2"'))
    after = call(project, "project", "apply", str(edited), "--expect", before["manifest_id"])
    second = call(project, "project", "snapshot", "create")["snapshot"]["id"]
    shown = [call(project, "project", "snapshot", "show", sid)["snapshot"] for sid in (first, second)]
    assert shown[0]["pins"] == shown[1]["pins"]
    # A later unpublished manifest is not one of the two analyzed inputs.
    edited.write_bytes(toml.replace(b'mount = "support"', b'mount = "current-only"'))
    later = call(project, "project", "apply", str(edited), "--expect", after["manifest_id"])

    def observe(snapshot, code):
        return call(project, "pipeline", "run", "pipeline.toml", "--snapshot", snapshot,
                    "--component", "app", "--trusted-host", code=code)["run"]["id"]

    passed, failed = observe(first, 0), observe(second, 1)
    flags = ("project", "bisect", "--good", first, "--bad", second,
             "--task", "check", "--run", passed, "--run", failed)
    report = call(project, *flags)["bisect"]
    assert report["status"] == "adjacent_observed_boundary", report
    assert report["latest_good"] == first and report["earliest_bad"] == second and report["next"] is None
    assert report["changed_components"] == [], report
    if expect_change:
        change = report["manifest_change"]
        assert change["before"] == before["manifest_id"] and change["after"] == after["manifest_id"]
        assert change["components"] == [{"component": dep_id, "kind": "modified", "fields": ["mount"],
                                         "before_mount": "support", "after_mount": "support-v2"}]
        human = call(project, *flags, json_mode=False).decode()
        assert "support -> support-v2" in human and "current-only" not in human
        assert change["after"] != later["manifest_id"] and change["project_fields"] == []
    else:
        assert "manifest_change" not in report
    print(json.dumps({"report": report, "old_manifest": before["manifest_id"],
                      "new_manifest": after["manifest_id"], "current_manifest": later["manifest_id"], "moved_component": dep_id}, indent=2))
