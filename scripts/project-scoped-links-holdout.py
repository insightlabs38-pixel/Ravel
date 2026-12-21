#!/usr/bin/env python3
"""Reproduce checked local Workspace path exports against a pinned ripgrep tree."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import tempfile

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("ravel", type=Path)
p.add_argument("ripgrep_git", type=Path)
p.add_argument("ripgrep_commit")
p.add_argument("qoi_git", type=Path)
p.add_argument("qoi_commit")
a = p.parse_args()
bin_path, ripgrep, qoi = (x.resolve(strict=True) for x in (a.ravel, a.ripgrep_git, a.qoi_git))


def execute(*cmd, check=True):
    row = subprocess.run(cmd, check=False, capture_output=True, timeout=180)
    if check and row.returncode:
        raise RuntimeError(f"{list(map(str, cmd))}: {row.stderr.decode(errors='replace')}")
    return row


def git(*cmd):
    return execute("git", "-C", ripgrep, *cmd).stdout


def call(root, *cmd):
    return json.loads(execute(bin_path, "--json", "--at", root, *cmd).stdout)


link = "HomebrewFormula"
target = git("show", f"{a.ripgrep_commit}:{link}").decode()
expected = {}
for encoded in git("ls-tree", "-r", "--name-only", "-z", a.ripgrep_commit, target).split(b"\0"):
    if encoded:
        file = encoded.decode()
        expected[file] = sha256(git("show", f"{a.ripgrep_commit}:{file}")).hexdigest()
assert target == "pkg/brew" and expected

with tempfile.TemporaryDirectory(prefix="ravel-workspace-scoped-links-") as tmp:
    root = Path(tmp)
    project = root / "project"
    project.mkdir()
    call(project, "project", "init", "selected-real-links")
    for name, source, pin in (("search", ripgrep, a.ripgrep_commit), ("codec", qoi, a.qoi_commit)):
        owner = root / name
        call(root, "git", "import", source, "--from-commit", pin, "--into", owner,
             "--compact-blobs", "--group-metadata")
        call(project, "project", "component", "add", name, "--repo", owner, "--mount", f"owners/{name}")
    pin = call(project, "project", "snapshot", "create")["snapshot"]["id"]
    call(project, "project", "workspace", "create", "review", "--from", pin)
    (root / "codec").rename(root / "codec-offline")

    base = (bin_path, "--json", "--at", project, "project", "workspace", "materialize", "review")
    absent = root / "absent"
    rejection = execute(*base, "--into", absent, "--safe-links",
                        "--select", f"owners/search/{link}", check=False)
    assert rejection.returncode and not absent.exists()
    selection = root / "paths"
    selection.write_text(f"owners/search/{link}\nowners/search/{target}\n", encoding="utf-8")
    output = root / "projection"
    proof = call(project, "project", "workspace", "materialize", "review",
                 "--into", output, "--safe-links", "--paths-from", selection)["workspace_export"]
    owner = output / "owners/search"
    physical = owner / link
    assert physical.is_symlink() and physical.readlink().as_posix() == target
    assert proof["snapshot"] == pin and len(proof["components"]) == 1
    assert proof["components"][0]["checked_links"] == 1 and not (output / "owners/codec").exists()
    assert {str(f.relative_to(owner)): sha256(f.read_bytes()).hexdigest()
            for f in (owner / target).rglob("*") if f.is_file()} == expected
    assert all(sha256((physical / Path(file).relative_to(target)).read_bytes()).hexdigest() == digest
               for file, digest in expected.items())
    print(json.dumps({
        "ripgrep_git": a.ripgrep_commit, "qoi_git": a.qoi_commit, "snapshot": pin,
        "target": target, "git_expected_files": expected, "physical_link": True,
        "omitted_owner_offline": True, "unselected_target_refused_before_publication": True,
        "scope": proof["manifest_selection"], "checked_links": 1,
    }, sort_keys=True))
