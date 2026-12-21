#!/usr/bin/env python3
"""Qualify a checked declared-path CI build from ripgrep with another owner offline."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import tempfile

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("ravel", type=Path)
p.add_argument("baseline", type=Path)
p.add_argument("ripgrep", type=Path)
p.add_argument("ripgrep_pin")
p.add_argument("qoi", type=Path)
p.add_argument("qoi_pin")
a = p.parse_args()
new, old, ripgrep, qoi = (part.resolve(strict=True) for part in (a.ravel, a.baseline, a.ripgrep, a.qoi))
formula = "pkg/brew/ripgrep-bin.rb"
alias = "HomebrewFormula"
script = (
    "test -L search/HomebrewFormula && "
    "test \"$(readlink search/HomebrewFormula)\" = pkg/brew && "
    "test ! -e search/README.md && test ! -e other && "
    "cp search/HomebrewFormula/ripgrep-bin.rb checked.rb"
)


def cli(root, *args, binary=new, checked=True):
    result = subprocess.run([binary, "--at", root, "--json", *args],
                            capture_output=True, timeout=240)
    if not checked:
        return result
    if result.returncode:
        raise RuntimeError(f"{args}: {result.stderr.decode(errors='replace')}")
    return json.loads(result.stdout)


with tempfile.TemporaryDirectory(prefix="ravel-projected-real-links-") as directory:
    root = Path(directory)
    search = root / "search"
    other = root / "other"
    for name, source, pin in ((search, ripgrep, a.ripgrep_pin), (other, qoi, a.qoi_pin)):
        cli(root, "git", "import", source, "--from-commit", pin, "--into", name,
            "--compact-blobs", "--group-metadata", "--checkout", "--checkout-safe-links")

    def write_plan(name, target):
        (search / name).write_text(
            f"""schema=1
name="focused-links"
isolated_jobs=2

[[tasks]]
name="formula"
argv={json.dumps(["/bin/sh", "-ec", script])}
inputs={json.dumps(["search/" + alias, "search/" + target])}
outputs=["checked.rb"]
inputs_only=true

[[tasks]]
name="other"
argv=["/bin/false"]
inputs=["other/qoi.h"]
outputs=["never"]
inputs_only=true
""", encoding="utf-8")

    def commit(*paths):
        cli(search, "add", *paths)
        return cli(search, "commit", "-m", "Qualified link projection", "--author-name",
                   "Fixture", "--author-email", "fixture@example.test")["commit"]

    write_plan("qualified.toml", "pkg/brew")
    write_plan("partial.toml", formula)
    commit("qualified.toml", "partial.toml")
    project = root / "project"
    project.mkdir()
    cli(project, "project", "init", "typed-projected-links")
    for name, repo in (("search", search), ("other", other)):
        cli(project, "project", "component", "add", name, "--repo", repo, "--mount", name)
    baseline = cli(project, "project", "snapshot", "create")["snapshot"]["id"]
    previous = subprocess.check_output(
        ["git", "-C", ripgrep, "show", f"{a.ripgrep_pin}:{formula}"], timeout=60)
    assert (search / formula).read_bytes() == previous
    edited = previous + b"\n# exact projected checkout qualification\n"
    (search / formula).write_bytes(edited)
    pin = commit(formula)
    target = cli(project, "project", "snapshot", "create", "--expect", baseline,
                 "--pin", f"search=commit:{pin}")["snapshot"]["id"]
    other.rename(root / "other-offline")

    def run(name, binary, checked=True):
        return cli(project, "pipeline", "run", name, "--snapshot", target, "--component",
                   "search", "--trusted-host", "--focus-from", baseline, binary=binary, checked=checked)

    assert run("qualified.toml", old, False).returncode
    assert run("partial.toml", new, False).returncode
    run = run("qualified.toml", new)["run"]
    assert run["state"] == "succeeded" and not run["full_coverage"]
    assert run["history"] == target
    projected = run["impact"]["source_projection"]
    assert projected["declared_paths"] == ["search/HomebrewFormula", "search/pkg/brew"]
    expected_bytes = (len("pkg/brew") +
                      sum(len(f.read_bytes()) for f in (search / "pkg/brew").rglob("*") if f.is_file()))
    assert projected["source_bytes"] == expected_bytes
    output, = cli(project, "pipeline", "artifacts", run["id"], "--project")["artifacts"]
    assert output["task"] == "formula"
    recovered = root / "artifact"
    cli(project, "pipeline", "export-artifact", output["artifact"]["id"],
        "--into", recovered, "--project")
    assert (recovered / "checked.rb").read_bytes() == edited
    assert cli(project, "project", "snapshot", "show")["snapshot"]["id"] == target
    print(json.dumps({
        "ripgrep_git_pin": a.ripgrep_pin, "qoi_git_pin": a.qoi_pin,
        "qualified_snapshot": target, "focused_run": run["id"],
        "source_projection": projected, "artifact": output["artifact"]["id"],
        "output_sha256": sha256(edited).hexdigest(), "checks_real_directory_symlink": True,
        "old_source_policy_refused": True, "incomplete_target_refused": True,
        "no_unselected_owner_or_readme": True, "full_coverage": False,
    }, sort_keys=True))
