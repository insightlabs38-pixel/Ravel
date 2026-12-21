#!/usr/bin/env python3
"""Exercise an exact semantic merge of real dependency records and publish it natively."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import tempfile
import tomllib

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("ravel", type=Path)
p.add_argument("ravel_git", type=Path)
p.add_argument("git_pin")
a = p.parse_args()
binary, git_root = (p.resolve(strict=True) for p in (a.ravel, a.ravel_git))
original = subprocess.check_output(
    ["git", "-C", git_root, "show", f"{a.git_pin}:Cargo.lock"], timeout=25
)
raw = tomllib.loads(original.decode("utf-8"))
rows = sorted((dict(package, identity=f"{package['name']}@{package['version']}:"
                   f"{package.get('source', 'workspace')}") for package in raw["package"]),
              key=lambda rec: rec["identity"])
assert len(rows) >= 150 and len({r["identity"] for r in rows}) == len(rows)
new_left, new_right = map(rows.__getitem__, [41, 107])
left_drop, right_drop = map(rows.__getitem__, [85, 140])
left_edit, right_edit = map(rows.__getitem__, [15, 120])

def selected(add, remove, edit):
    return {"packages": [
        dict(row, local_qualification="checked") if row is edit else row
        for row in rows if row not in remove and (row not in [new_left, new_right] or row in add)
    ]}

base = selected([], [], None)
left = selected([new_left], [left_drop], left_edit)
right = selected([new_right], [right_drop], right_edit)
expected = {"packages": [
    dict(row, local_qualification="checked") if row in [left_edit, right_edit] else row
    for row in rows if row not in [left_drop, right_drop]
]}


def git_file_merge(scratch, pretty):
    fmt = {"indent": 2} if pretty else {"separators": (",", ":")}
    paths = []
    for name, doc in (("ours", left), ("base", base), ("theirs", right)):
        file = scratch / name
        file.write_text(json.dumps(doc, sort_keys=True, **fmt) + "\n", encoding="utf-8")
        paths.append(file)
    result = subprocess.run(["git", "merge-file", "-p", *paths], capture_output=True, timeout=25)
    if result.returncode:
        assert result.returncode < 128 and b"<<<<<<<" in result.stdout
        return "textual_conflict"
    return "exact" if json.loads(result.stdout) == expected else "nonmatching_clean_text"


with tempfile.TemporaryDirectory(prefix="ravel-keyed-mixed-") as tmp:
    root = Path(tmp)
    git_comparison = {fmt: git_file_merge(root, fmt == "pretty") for fmt in ("compact", "pretty")}
    assert git_comparison["compact"] == "textual_conflict"
    native = root / "native"
    native.mkdir()
    config = native / "dependencies.json"

    def call(*cmd, denied=False):
        result = subprocess.run([binary, "--at", native, "--json", *cmd],
                                capture_output=True, timeout=45)
        if denied:
            assert result.returncode
            return json.loads(result.stdout or result.stderr)
        elif result.returncode:
            raise RuntimeError(f"{cmd}: {result.stderr.decode(errors='replace')}")
        return json.loads(result.stdout)

    def commit(doc, description):
        config.write_text(json.dumps(doc, sort_keys=True, separators=(",", ":")) + "\n",
                          encoding="utf-8")
        call("add", "dependencies.json")
        return call("commit", "-m", description, "--author-name", "Fixture",
                    "--author-email", "fixture@example.test")["commit"]

    call("init")
    common = commit(base, "Dependency observations")
    call("branch", "review")
    ours = commit(left, "First verified add, drop and edit")
    call("switch", "review")
    theirs = commit(right, "Second independent add, drop and edit")
    call("switch", "main")

    opts = ("--array-pointer", "/packages", "--array-key", "identity")
    forward = call("merge-json-plan", "dependencies.json", "--base", common, "--ours", ours,
                   "--theirs", theirs, *opts)["plan"]
    reverse = call("merge-json-plan", "dependencies.json", "--base", common, "--ours", theirs,
                   "--theirs", ours, *opts)["plan"]
    assert forward["merged"] == reverse["merged"] == expected and not forward["conflicts"]
    denied = call("merge", "review", denied=True)
    assert "conflict" in json.dumps(denied).lower()
    call("merge", "--resolve-json", "dependencies.json", *opts)
    call("merge", "--continue", "-m", "Merge exact dependency observations",
         "--author-name", "Fixture", "--author-email", "fixture@example.test")
    produced = call("show", "@")
    assert produced["parents"] == [ours, theirs]
    assert json.loads(config.read_text()) == expected
    call("verify", "--deep")
    print(json.dumps({
        "git_input": a.git_pin, "original_lockfile_sha256": sha256(original).hexdigest(),
        "base_package_rows": len(base["packages"]), "final_package_rows": len(expected["packages"]),
        "independent_additions": 2, "independent_deletions": 2, "ordinary_record_edits": 2,
        "matched_both_side_orders": True, "native_pending_merge_completed": True,
        "exact_git_textual_controls": git_comparison,
        "result_sha256": sha256(config.read_bytes()).hexdigest(),
    }, sort_keys=True))
