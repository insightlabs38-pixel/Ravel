#!/usr/bin/env python3
"""Create and update independent QOI Gitlinks above a pinned ripgrep history."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile

binary, source, qoi = (Path(p).resolve(strict=True) for p in sys.argv[1:4])
base = sys.argv[4]
assert sys.argv[5:] in ([], ["--check-diff"]), "optional argument: --check-diff"
check_diff = bool(sys.argv[5:])



def git(at, *args):
    return subprocess.check_output(["git", "-C", at, *args], timeout=90).decode()


def ravel(at, *args):
    return json.loads(
        subprocess.check_output([binary, "--json", "--at", at, *args], timeout=180)
    )


with tempfile.TemporaryDirectory(prefix="ravel-gitlink-batch-") as scratch:
    root = Path(scratch)
    donor, native, result, projected = (root / x for x in ("donor", "native", "returned", "projected"))
    git(root, "clone", "--no-hardlinks", qoi, donor)
    old = git(donor, "rev-parse", "HEAD^").strip()
    new = git(donor, "rev-parse", "HEAD").strip()
    algorithm = git(source, "rev-parse", "--show-object-format").strip()
    assert git(donor, "rev-parse", "--show-object-format").strip() == algorithm
    ravel(
        root, "git", "import", source, "--from-commit", base, "--preserve-signed",
        "--preserve-encoding", "--preserve-gitlinks", "--into", native
    )
    parent = ravel(native, "git", "gitlinks")["commit"]
    ravel(native, "branch", "review")
    plan = root / "review.json"

    def apply(tip, edits, title):
        plan.write_text(json.dumps({"schema": 1, "algorithm": algorithm, "edits": edits}), encoding="utf-8")
        return ravel(
            native, "git", "edit-gitlinks", plan, "--branch", "review", "--expect-native", tip,
            "-m", title, "--author-name", "Fixture", "--author-email", "fixture@example.test"
        )["gitlink_batch"]["native_commit"]

    def add(path, pin):
        return {"op": "add", "path": path, "new": pin, "donor": "donor"}

    first = apply(parent, [add("dependencies/qoi", old), add("retired/qoi", old)], "Prepare dependency history")
    current = apply(first, [
        {"op": "repin", "path": "dependencies/qoi", "expect": old, "new": new, "donor": "donor"},
        {"op": "remove", "path": "retired/qoi", "expect": old},
        add("neighbors/qoi", new),
    ], "Update independent dependencies atomically")
    delta = None
    if check_diff:
        changed = ravel(native, "diff", "--from", f"commit:{first}", "--to", f"commit:{current}")
        delta = {row["path"]: row["gitlink"] for row in changed["paths"]}
        old_pin = {"algorithm": algorithm, "commit": old}
        new_pin = {"algorithm": algorithm, "commit": new}
        assert delta == {
            "dependencies/qoi": {"before": old_pin, "after": new_pin},
            "neighbors/qoi": {"before": None, "after": new_pin},
            "retired/qoi": {"before": old_pin, "after": None},
        }
    expected = git(donor, "show", f"{new}:qoi.h").encode()
    (donor / "qoi.h").write_bytes(b"local change is not part of the pin")
    ravel(
        native, "git", "materialize", "branch:review", "--bind", f"dependencies/qoi={donor}",
        "--path", "dependencies/qoi/qoi.h", "--into", projected
    )
    assert (projected / "dependencies/qoi/qoi.h").read_bytes() == expected
    donor.rename(root / "offline")
    ravel(native, "verify", "--deep")
    ravel(native, "git", "export", "--algorithm", algorithm, "--packed", "--into", result)
    assert git(result, "rev-parse", "main").strip() == base
    assert git(result, "rev-parse", "review^^").strip() == base
    for name in ["dependencies/qoi", "neighbors/qoi"]:
        assert git(result, "ls-tree", "review", name).strip() == f"160000 commit {new}\t{name}"
    assert not git(result, "ls-tree", "review", "retired/qoi")
    assert git(result, "ls-tree", "review^", "retired/qoi").strip() == f"160000 commit {old}\tretired/qoi"
    git(result, "fsck", "--full", "--strict")
    print(json.dumps({
        "algorithm": algorithm, "exact_original_git_tip": base, "previous_qoi_pin": old,
        "new_qoi_pin": new, "native_update": current, "fresh_strict_fsck": True,
        "exports_with_donor_offline": True, "ignores_dirty_donor_bytes": True,
        "retains_old_gitlink_in_history": True,
        "verified_semantic_diff": delta,
        "checked_history_objects": len(git(result, "rev-list", "--objects", "review").splitlines()),
    }, sort_keys=True))
