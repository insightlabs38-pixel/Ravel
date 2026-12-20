#!/usr/bin/env python3
"""Review a real imported history and opaque asset with both owners offline."""
import argparse
import json
import shutil
import subprocess
import tempfile
from pathlib import Path

p = argparse.ArgumentParser(description=__doc__)
for name in ("ravel", "ripgrep_bare", "opaque", "scratch"):
    p.add_argument(name, type=lambda s: Path(s).resolve(strict=True))
a = p.parse_args()
pin = "4ee6dbe422f05025a26388a8a863ba4b99e43bb7"
git = ["git", "--git-dir", a.ripgrep_bare]
assert subprocess.check_output([*git, "rev-parse", "refs/heads/compat-holdout"]).decode().strip() == pin
assert a.opaque.stat().st_size >= 9 << 20
author = ("--author-name", "Fixture", "--author-email", "fixture@example.invalid")


def call(at, *words, ok=True):
    out = subprocess.run([a.ravel, "--json", "--at", at, *map(str, words)], capture_output=True)
    assert out.returncode == 0 if ok else out.returncode != 0, (words, out.stderr.decode())
    return json.loads(out.stdout) if ok else out


with tempfile.TemporaryDirectory(dir=a.scratch,prefix="ravel-native-review-") as tmp:
    root = Path(tmp)
    owners, inspect = root/"owners", root/"scratch"
    owners.mkdir()
    inspect.mkdir()
    project, app, assets = (owners/name for name in ("project", "app", "assets"))
    project.mkdir()
    assets.mkdir()
    call(owners, "git", "import", a.ripgrep_bare, "--branch", "compat-holdout", "--into", app)
    native_log = call(app, "log", "--limit", "400")["commits"]
    assert len(native_log) >= 250
    call(assets, "init")
    opaque = assets/"package.bin"
    shutil.copyfile(a.opaque, opaque)
    call(assets, "add", opaque.name)
    call(assets, "commit", *author, "-m", "Opaque working release package")
    call(project, "project", "init", "offline-review")
    for name, source, mount in (("app", app, "source/app"), ("assets", assets, "res")):
        call(project, "project", "component", "add", name, "--repo", source, "--mount", mount)
    base = call(project, "project", "snapshot", "create")["snapshot"]["id"]
    (app/"Cargo.toml").write_bytes(subprocess.check_output([*git, "show", f"{pin}:Cargo.toml"])
                                  + b"\n# newly selected change\n")
    with opaque.open("r+b") as f:
        f.seek(4 << 20)
        byte = f.read(1)
        f.seek(-1,1)
        f.write(bytes([byte[0]^0xff]))
    for path, change in ((app, "Cargo.toml"), (assets, opaque.name)):
        latest = call(path, "change", "create", "review", "--description", "Exact new input")["change"]["current"]["id"]
        call(path, "change", "revise", "review", "--expect", latest, *author, "-m", "Record selected input",
             "--path", change)
    draft = call(project, "project", "change-set", "create", "portable", "--description",
                 "Two owner review", "--base", base, "--select", "app=review", "--select", "assets=review")
    live = call(project, "project", "change-set", "diff", "portable", "--patch")["review"]
    capsule = root/"source.review"
    lifted = call(project, "project", "change-set", "export-review", "portable", "--into", capsule)["review_capsule"]
    assert lifted["selection"] == draft["change_set"]["selection"]
    assert call(project, "project", "snapshot", "show")["snapshot"]["id"] == base
    owners.rename(root/"offline-owners")

    words = ("project", "change-set", "read-review")
    result = call(root, *words, capsule, "--scratch", inspect, "--patch")
    assert result["scope"] == "offline_draft_review" and result["review"] == live
    assert result["review"]["paths"] == 2 and not list(inspect.iterdir()) and not owners.exists()
    summary = call(root,*words,capsule,"--scratch",inspect)["review"]
    assert summary["paths"] == 2 and not summary["patch"] and not list(inspect.iterdir())
    with capsule.open("r+b") as f:
        f.seek(-1,2)
        x = f.read(1)
        f.seek(-1,2)
        f.write(bytes([x[0]^1]))
    bad = call(root,*words,capsule,"--scratch",inspect,ok=False)
    assert b"checksum mismatch" in bad.stderr and not bad.stdout and not list(inspect.iterdir())
    print(json.dumps({"git_pin":pin,"native_commits":len(native_log),"base":base,
                      "opaque_bytes":a.opaque.stat().st_size,
                      "receipt":lifted, "mounted_rows":2, "owners_offline":True,
                      "bad_footer_rejected_without_output":True},sort_keys=True))
