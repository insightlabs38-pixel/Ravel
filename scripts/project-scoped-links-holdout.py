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
p.add_argument("--provision", action="store_true")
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
    writable = None
    if a.provision:
        owner_source = root / "search"
        owner_before = call(owner_source, "show", "@")["id"]
        result = call(project, "project", "workspace", "provision", "working",
                      "--from", pin, "--component", "search", "--into", root / "working")["workspace"]
        assert result["snapshot"] == pin and set(result["components"]) == {"search"}
        checkout = Path(result["components"]["search"])
        assert (checkout / link).is_symlink()
        path, digest = next(iter(expected.items()))
        target_file = checkout / path
        relative = Path(path).relative_to(target)
        assert sha256((checkout / link / relative).read_bytes()).hexdigest() == digest
        body = target_file.read_bytes() + b"\n# checked independent Workspace edit\n"
        target_file.write_bytes(body)
        assert (checkout / link / relative).read_bytes() == body
        call(checkout, "add", path)
        contributor = call(checkout, "commit", "-m", "Edit from checked working tree",
                           "--author-name", "Fixture", "--author-email", "fixture@example.test")["commit"]
        plan = call(project, "project", "workspace", "propose", "working", "--plan", "--paths",
                    "--expect", pin)["workspace_proposal_plan"]
        carried = [row for row in plan["components"] if row["disposition"] == "carry"]
        assert len(carried) == 1 and carried[0]["checkout_commit"] == contributor
        assert carried[0]["changed_paths"] == [f"owners/search/{path}"]
        assert call(owner_source, "show", "@")["id"] == owner_before
        assert call(project, "project", "snapshot", "show")["snapshot"]["id"] == pin
        assert sha256((owner / path).read_bytes()).hexdigest() == digest
        writable = {"independent_commit": contributor, "owner_head_untouched": owner_before,
                    "published_snapshot_unchanged": True, "linked_read_sees_local_write": True,
                    "changed_mounted_path": carried[0]["changed_paths"][0]}
    print(json.dumps({
        "ripgrep_git": a.ripgrep_commit, "qoi_git": a.qoi_commit, "snapshot": pin,
        "target": target, "git_expected_files": expected, "physical_link": True,
        "omitted_owner_offline": True, "unselected_target_refused_before_publication": True,
        "scope": proof["manifest_selection"], "checked_links": 1,
        **({"writable_provision": writable} if writable is not None else {}),
    }, sort_keys=True))
