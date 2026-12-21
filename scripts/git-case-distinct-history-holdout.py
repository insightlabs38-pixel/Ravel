#!/usr/bin/env python3
"""Round-trip exact case-distinct history on pinned real offline Git graphs."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("ravel", type=Path)
p.add_argument("engine_git", type=Path)
p.add_argument("engine_commit")
p.add_argument("codec_git", type=Path)
p.add_argument("codec_commit")
a = p.parse_args()
binary = a.ravel.resolve(strict=True)
env = dict(os.environ, GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull,
           GIT_AUTHOR_NAME="Fixture", GIT_AUTHOR_EMAIL="fixture@example.test",
           GIT_COMMITTER_NAME="Fixture", GIT_COMMITTER_EMAIL="fixture@example.test",
           GIT_AUTHOR_DATE="2026-12-19T00:00:00Z", GIT_COMMITTER_DATE="2026-12-19T00:00:00Z")

def git(at, *args, stdin=None):
    return subprocess.check_output(["git", "-C", at, *args], env=env, input=stdin, timeout=300)

def r(at, *words, rejected=False):
    out = subprocess.run([binary, "--json", "--at", at, *words], capture_output=True, timeout=300)
    if rejected:
        assert out.returncode and b"case-alias" in out.stderr.lower(), out.stderr
        return
    if out.returncode:
        raise RuntimeError(f"{words!r}: {out.stderr.decode(errors='replace')}")
    return json.loads(out.stdout)

results = {}
for name, donor, pin in (("ravel", a.engine_git, a.engine_commit),
                          ("qoi", a.codec_git, a.codec_commit)):
    with tempfile.TemporaryDirectory(prefix=f"ravel-git-history-{name}-") as folder:
        parent = Path(folder)
        source = parent / "fixture.git"
        algo = git(donor.resolve(strict=True), "rev-parse", "--show-object-format").decode().strip()
        git(parent, "init", "--bare", f"--object-format={algo}", "-b", "main", str(source))
        git(source, "fetch", "--no-tags", "--no-write-fetch-head", donor.resolve(strict=True),
            f"{pin}:refs/heads/main")
        base_tree = git(source, "rev-parse", f"{pin}^{{tree}}").decode().strip()
        upper = git(source, "hash-object", "-w", "--stdin", stdin=b"upper exact first output\n").decode().strip()
        lower = git(source, "hash-object", "-w", "--stdin", stdin=b"lower exact second output\n").decode().strip()
        listing = git(source, "ls-tree", "-z", base_tree)
        listing += f"100644 blob {upper}\tModeNotes.txt\0".encode()
        listing += f"100644 blob {lower}\tmodenotes.txt\0".encode()
        tree = git(source, "mktree", "-z", stdin=listing).decode().strip()
        older = git(source, "commit-tree", tree, "-p", pin, "-m", "Retain case-distinct entries").decode().strip()
        newest = git(source, "commit-tree", base_tree, "-p", older, "-m", "Return to portable tip").decode().strip()
        git(source, "update-ref", "refs/heads/main", newest, pin)
        git(source, "update-ref", "refs/heads/history", older)
        expected_history = git(source, "rev-list", "--topo-order", "--parents", "HEAD")
        native = parent / "native"
        deny = parent / "refused"
        r(parent, "git", "import", source, "--from-commit", older, "--checkout", "--into", deny,
          "--preserve-signed", rejected=True)
        assert not deny.exists()
        snapshot = r(parent, "git", "import", source, "--checkout", "--into", native,
                     "--preserve-signed")["import"]
        assert snapshot["preserved_case_aliases"] == 1
        assert not (native / "ModeNotes.txt").exists()
        assert r(native, "verify", "--deep")["verification"]["deep"]
        selected = parent / "chosen-spelling"
        r(native, "materialize", "history", "--exact-case", "--path", "ModeNotes.txt",
          "--into", selected)
        assert (selected / "ModeNotes.txt").read_bytes() == b"upper exact first output\n"
        source.rename(parent / "original-offline.git")
        restored = parent / "returned.git"
        r(native, "git", "export", "--algorithm", algo, "--into", restored, "--packed")
        assert git(restored, "rev-list", "--topo-order", "--parents", "HEAD") == expected_history
        assert git(restored, "rev-parse", "history").decode().strip() == older
        assert git(restored, "rev-parse", "history:ModeNotes.txt").decode().strip() == upper
        assert git(restored, "rev-parse", "history:modenotes.txt").decode().strip() == lower
        git(restored, "fsck", "--full", "--strict")
        results[name] = {"source": pin, "case_distinct_commit": older, "exact_restored_tip": newest,
                         "git_algorithm": algo, "upper_blob": upper, "lower_blob": lower,
                         "parent_rows": len(expected_history.splitlines()),
                         "active_incompatible_checkout_refused": True, "portable_tip_checked_out": True,
                         "selected_exact_spelling_recovered": True,
                         "strict_fsck_with_source_offline": True}
print(json.dumps({"cohorts": results}, sort_keys=True))
