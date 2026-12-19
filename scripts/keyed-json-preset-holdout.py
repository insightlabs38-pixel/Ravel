#!/usr/bin/env python3
"""Compare exact merged values and order on public whisper.cpp CMake presets."""
import copy
import json
import pathlib
import subprocess
import sys
import tempfile

binary, preset, scratch = [pathlib.Path(x).resolve(strict=True) for x in sys.argv[1:]]
pin = "c331e9ca30b539cb5104150cabd654b6d6cd011c"
blob = "b5afeb3c0f2f9a4fe49890ab718c565962ad57ca"
assert subprocess.check_output(["git", "hash-object", str(preset)]).decode().strip() == blob
original = json.loads(preset.read_bytes())
ours = copy.deepcopy(original)
theirs = copy.deepcopy(original)
before = {row["name"]: row for row in original["configurePresets"]}
left = {row["name"]: row for row in ours["configurePresets"]}
right = {row["name"]: row for row in theirs["configurePresets"]}
left["x64-linux-gcc-debug"].setdefault("cacheVariables", {})["GGML_NATIVE"] = "OFF"
right["x64-linux-gcc-debug"]["displayName"] = "Linux GCC debug fixture"
right["x64-linux-gcc-release"]["description"] = "Released target in the fixture"
expected = copy.deepcopy(theirs)
debug = next(row for row in expected["configurePresets"] if row["name"] == "x64-linux-gcc-debug")
debug["cacheVariables"] = left[debug["name"]]["cacheVariables"]
with tempfile.TemporaryDirectory(dir=scratch, prefix="ravel-preset-holdout-") as t:
    root = pathlib.Path(t)
    donor, repo = root / "donor", root / "native"
    donor.mkdir()

    def git(*cmd):
        return subprocess.check_output(
            ["git", "-C", str(donor), "-c", "user.name=Fixture",
             "-c", "user.email=fixture@example.invalid", "-c", "commit.gpgSign=false", *cmd],
            stderr=subprocess.PIPE).decode().strip()

    def save(edit):
        (donor / "CMakePresets.json").write_text(json.dumps(edit, indent=2) + "\n")
        git("add", "CMakePresets.json")
        git("commit", "--quiet", "-m", "controlled preset holdout")
        return git("rev-parse", "HEAD")

    git("init", "--quiet", "-b", "main")
    base = save(original)
    own = save(ours)
    git("switch", "--quiet", "-c", "theirs", base)
    other = save(theirs)
    subprocess.run([str(binary), "git", "import", str(donor), "--into", str(repo)],
                   check=True, capture_output=True)

    def run(*command):
        result = subprocess.run([str(binary), "--at", str(repo), "--json", *command],
                                capture_output=True)
        assert result.returncode == 0, (result.stdout, result.stderr)
        return json.loads(result.stdout)

    revs = [run("git", "map", gid)["native"] for gid in (base, own, other)]
    plan = ("merge-json-plan", "CMakePresets.json", "--base", revs[0], "--ours", revs[1],
            "--theirs", revs[2])
    assert run(*plan)["plan"]["conflicts"][0]["reason"] == "array_changed"
    merged = run(*plan, "--array-pointer", "/configurePresets", "--array-key", "name")
    assert merged["applied"] is False
    assert merged["plan"]["merged"] == expected
    assert [row["name"] for row in merged["plan"]["merged"]["configurePresets"]] == list(before)
    assert run("verify", "--deep")["verification"]["objects"]["commits"] == 3
    print(json.dumps({"source_commit": pin, "source_blob": blob, "exact_rows": len(before),
                      "same_row_independent_edits": True, "baseline_conflicted": True,
                      "preserved_order": True, "applied": False}, sort_keys=True))
