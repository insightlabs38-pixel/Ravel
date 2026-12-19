#!/usr/bin/env python3
"""Run explicit native migration from an actual detached local Git source."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile

tool, donor, scratch = [Path(i).resolve(strict=True) for i in sys.argv[1:]]
compatible = "4ee6dbe422f05025a26388a8a863ba4b99e43bb7"
ambient = "3e85c6c148fdce38a99ceeb9d2780dc7b03b4a4f"
with tempfile.TemporaryDirectory(dir=scratch, prefix="ravel-git-detached-") as tmp:
    root = Path(tmp)
    git, native, exported = (root / x for x in ("source.git", "native", "exported.git"))
    subprocess.run(["git", "clone", "--quiet", "--bare", "--no-local", donor, git], check=True)
    git_cli = ["git", "--git-dir", git]
    assert subprocess.check_output([*git_cli, "rev-parse", "compat-holdout"]).decode().strip() == compatible
    assert subprocess.check_output([*git_cli, "rev-parse", "full-holdout"]).decode().strip() == ambient
    subprocess.run([*git_cli, "update-ref", "--no-deref", "HEAD", ambient], check=True)
    assert subprocess.run([*git_cli, "symbolic-ref", "-q", "HEAD"], capture_output=True).returncode == 1
    source_head = (git / "HEAD").read_bytes()
    source_refs = subprocess.check_output([*git_cli, "show-ref"])

    def cli(at, *cmd, fails=False):
        r = subprocess.run([tool, "--json", "--at", at, *map(str, cmd)], capture_output=True)
        assert bool(r.returncode) == fails, (cmd, r.returncode, r.stdout, r.stderr)
        return json.loads(r.stderr if fails else r.stdout)

    unspecified = root / "would-use-ambient"
    note = cli(root, "git", "import", git, "--into", unspecified, fails=True)
    assert "detached Git HEAD" in note["message"] and not unspecified.exists()
    inspected = cli(root, "git", "inspect", git, "--branch", "compat-holdout")["inspection"]
    assert inspected["result"] == "metadata_checks_clear" and inspected["selected_refs"] == [
        {"reference": "refs/heads/compat-holdout", "tip": compatible}]
    imported = cli(root, "git", "import", git, "--branch", "compat-holdout", "--into", native)["import"]
    assert imported["head"] == "compat-holdout" and imported["mapped_objects"] == inspected["checked_objects"]
    verified = cli(native, "verify", "--deep")["verification"]["objects"]
    assert verified["commits"] == 290
    compare = cli(native, "git", "compare", git, "--branch", "compat-holdout", "--against", "@")["compare"]
    assert compare["relation"] == "equal" and compare["git_tip"] == compatible
    cli(native, "git", "export", "--into", exported)
    assert subprocess.check_output(["git", "--git-dir", exported, "rev-parse", "HEAD"]).decode().strip() == compatible
    assert (git / "HEAD").read_bytes() == source_head
    assert subprocess.check_output([*git_cli, "show-ref"]) == source_refs
    print(json.dumps({"ambient_detached_head": ambient, "selected_branch_head": compatible,
                      "verified_commits": verified["commits"], "exact_round_trip": True,
                      "read_only_and_native_agreed": True, "source_head_and_refs_unchanged": True},
                     sort_keys=True))
