#!/usr/bin/env python3
"""Check an exact ordered insertion in a real immutable CMake presets array."""
import copy
import hashlib
import json
import pathlib
import subprocess
import sys
import tempfile

args = sys.argv[1:]
disjoint = "--disjoint" in args
deletion = "--delete" in args
assert not (disjoint and deletion)
for flag in ["--disjoint", "--delete"]:
    if flag in args:
        args.remove(flag)
stock, candidate, preset, scratch = [pathlib.Path(x).resolve(strict=True) for x in args]
pin = "c331e9ca30b539cb5104150cabd654b6d6cd011c"
blob = "b5afeb3c0f2f9a4fe49890ab718c565962ad57ca"
raw = preset.read_bytes()
assert hashlib.sha1(b"blob " + str(len(raw)).encode() + b"\0" + raw).hexdigest() == blob
original = json.loads(raw)
ours = copy.deepcopy(original)
theirs = copy.deepcopy(original)
our_table = ours["configurePresets"]
their_table = theirs["configurePresets"]
def references(preset):
    if isinstance(preset, dict):
        for key, item in preset.items():
            if key in {"inherits", "configurePreset"}:
                yield from [item] if isinstance(item, str) else item
            else:
                yield from references(item)
    elif isinstance(preset, list):
        for item in preset:
            yield from references(item)


place = next(i for i, row in enumerate(their_table) if row["name"] == "x64-linux-gcc-release")
if deletion:
    used = set(references(original))
    place = next(i for i, row in enumerate(their_table)
                 if row["name"] not in used and row["name"] != "x64-linux-gcc-debug")
new = {"name": "ravel-fixture-ci", "inherits": their_table[place]["name"],
       "displayName": "Pinned synthetic CI preset"}
if deletion:
    their_table.pop(place)
else:
    their_table.insert(place, new)
anchor = next(row for row in our_table if row["name"] == "x64-linux-gcc-debug")
anchor.setdefault("cacheVariables", {})["GGML_NATIVE"] = "OFF"
expected = copy.deepcopy(theirs)
checked = next(row for row in expected["configurePresets"] if row["name"] == anchor["name"])
checked["cacheVariables"] = anchor["cacheVariables"]
if disjoint:
    prefix = {"name": "ravel-fixture-independent", "hidden": True}
    our_table.insert(0, prefix)
    expected["configurePresets"].insert(0, prefix)
bad_order = copy.deepcopy(original)
if deletion:
    bad_order["configurePresets"][place]["displayName"] = "Independently edited before removal"
else:
    bad_order["configurePresets"].insert(place, {"name": "other-position", "hidden": True})

with tempfile.TemporaryDirectory(dir=scratch, prefix="ravel-keyed-insert-holdout-") as t:
    root = pathlib.Path(t)
    donor, repo = root / "donor", root / "native"
    donor.mkdir()

    def git(*cmd):
        return subprocess.check_output(
            ["git", "-C", str(donor), "-c", "user.name=Fixture",
             "-c", "user.email=fixture@example.invalid", "-c", "commit.gpgSign=false", *cmd],
            stderr=subprocess.PIPE).decode().strip()

    def save(edit):
        (donor / "CMakePresets.json").write_text(json.dumps(edit, separators=(",", ":")) + "\n")
        git("add", "CMakePresets.json")
        git("commit", "--quiet", "-m", "keyed insertion test")
        return git("rev-parse", "HEAD")

    git("init", "--quiet", "-b", "main")
    base = save(original)
    left = save(ours)
    git("switch", "--quiet", "-c", "theirs", base)
    right = save(theirs)
    git("switch", "--quiet", "-c", "ambiguous", base)
    ambiguous = save(bad_order)
    git("switch", "--quiet", "main")
    subprocess.run([str(stock), "git", "import", str(donor), "--checkout", "--into", str(repo)],
                   check=True, capture_output=True)

    def run(tool, *command, failure=None):
        result = subprocess.run([str(tool), "--at", str(repo), "--json", *command],
                                capture_output=True)
        if failure is not None:
            assert result.returncode and failure in result.stderr and not result.stdout, result
            return
        assert result.returncode == 0, (result.stdout, result.stderr)
        return json.loads(result.stdout)

    base, left, right, ambiguous = [
        run(stock, "git", "map", gid)["native"] for gid in (base, left, right, ambiguous)
    ]
    assert len({base, left, right, ambiguous}) == 4
    args = ("merge-json-plan", "CMakePresets.json", "--base", base)
    rule = ("--array-pointer", "/configurePresets", "--array-key", "name")
    before = run(stock, "show", "@")
    run(stock, *args, "--ours", left, "--theirs", right, *rule, failure=b"membership or order changed")
    assert run(candidate, *args, "--ours", left, "--theirs", right)["plan"]["conflicts"][0]["reason"] == "array_changed"
    for a, b in [(left, right), (right, left)]:
        result = run(candidate, *args, "--ours", a, "--theirs", b, *rule)
        assert result["applied"] is False
        assert result["plan"]["merged"] == expected and not result["plan"]["conflicts"]
    if deletion:
        failed = run(candidate, *args, "--ours", ambiguous, "--theirs", right, *rule)["plan"]
        assert failed["merged"] is None
        assert failed["conflicts"][0]["reason"] == "delete_modify"
        assert failed["conflicts"][0]["pointer"] == f"/configurePresets/{place}"
    else:
        run(candidate, *args, "--ours", ambiguous, "--theirs", right, *rule, failure=b"changed ambiguously")
    assert run(candidate, "show", "@") == before
    assert run(candidate, "verify", "--deep")["verification"]["objects"]["commits"] == 4
    original_worktree = (repo / "CMakePresets.json").read_bytes()
    merge = subprocess.run([str(candidate), "--at", str(repo), "--json", "merge", right],
                           capture_output=True)
    assert merge.returncode != 0, merge
    run(candidate, "merge", "--resolve-json", "CMakePresets.json", *rule)
    assert run(candidate, "show", "@") == before
    assert (repo / "CMakePresets.json").read_bytes() == original_worktree
    run(candidate, "merge", "--continue", "-m", "Resolved exact keyed array",
        "--author-name", "Fixture", "--author-email", "fixture@example.invalid")
    assert json.loads((repo / "CMakePresets.json").read_bytes()) == expected
    assert run(candidate, "show", "@")["parents"] == [left, right]
    assert run(candidate, "verify", "--deep")["verification"]["objects"]["commits"] == 5
    print(json.dumps({
        "source_commit": pin, "source_blob": blob,
        "original_rows": len(original["configurePresets"]),
        "exact_result": hashlib.sha256(json.dumps(expected, sort_keys=True).encode()).hexdigest(),
        **({"insertion_base_gaps": [0, place]} if disjoint else
           {"deleted_index": place, "delete_modify_refused": True} if deletion else
           {"inserted_index": place}),
        "side_swap_equal": True,
        **({} if deletion else {"competing_order_refused": True}),
        "ordinary_defaults_unchanged": True,
        "applied_after_explicit_continue": True,
    }, sort_keys=True))
