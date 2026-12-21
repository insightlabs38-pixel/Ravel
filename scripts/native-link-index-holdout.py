#!/usr/bin/env python3
"""Exercise exact staged links on a native grouped import of real ripgrep."""
import argparse
import json
from pathlib import Path
import sqlite3
import subprocess
import tempfile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ravel", type=Path)
    parser.add_argument("previous_ravel", type=Path)
    parser.add_argument("source_git", type=Path)
    parser.add_argument("work", type=Path, help="parent for the temporary import and export")
    parser.add_argument("receipt", type=Path)
    args = parser.parse_args()
    new, old, git = (p.resolve(strict=True) for p in (args.ravel, args.previous_ravel, args.source_git))

    def run(binary, *command, cwd=None, ok=True):
        call = subprocess.run([binary, *command], cwd=cwd, capture_output=True, check=False)
        if (call.returncode == 0) != ok:
            raise RuntimeError(f"{command!r}: {call.returncode} {call.stderr.decode(errors='replace')}")
        return call

    def r(root, *command):
        return json.loads(run(new, "--json", *command, cwd=root).stdout)

    def g(root, *command):
        return run("git", "-C", root, *command).stdout

    with tempfile.TemporaryDirectory(dir=args.work) as temporary:
        root = Path(temporary)
        native, exported, checked = (root / name for name in ("owner", "roundtrip.git", "materialized"))
        head = g(git, "rev-parse", "HEAD").strip().decode()
        assert g(git, "show", "HEAD:HomebrewFormula") == b"pkg/brew"
        r(root, "git", "import", git, "--from-commit", head, "--checkout",
          "--checkout-safe-links", "--compact-blobs", "--group-metadata", "--into", native)

        def schema():
            with sqlite3.connect(native / ".ravel/state.sqlite") as db:
                version = db.execute("PRAGMA user_version").fetchone()[0]
                groups = db.execute(
                    "SELECT name FROM sqlite_schema WHERE type='table' "
                    "AND name IN ('packed_metadata_storage','packed_metadata_groups') ORDER BY name"
                ).fetchall()
            return version, groups

        pre, packs = schema()
        assert pre in (18, 19) and len(packs) == 1
        run(old, "--at", native, "status")
        guide = native / "compatibility-note.txt"
        guide.write_bytes(b"Fresh native link target.\n")
        staged_link = native / "compatibility-note"
        staged_link.symlink_to(guide.name)
        r(native, "add", "--safe-links", guide.name, staged_link.name)
        refusal = run(old, "--at", native, "status", ok=False)
        assert b"unknown SQLite repository schema version" in refusal.stderr
        assert schema() == (20, packs)
        compatible_tip = r(native, "commit", "-m", "Record additive compatibility link",
                           "--author-name", "Fixture", "--author-email", "fixture@example.test")
        r(native, "verify", "--deep")
        r(native, "materialize", "main", "--safe-links", "--into", checked)
        assert (checked / staged_link.name).is_symlink()
        assert (checked / staged_link.name).readlink() == Path(guide.name)
        assert (checked / staged_link.name).read_bytes() == guide.read_bytes()
        assert (checked / "HomebrewFormula").readlink() == Path("pkg/brew")
        r(native, "git", "export", "--into", exported)
        g(exported, "fsck", "--full", "--strict")
        parent = g(exported, "rev-parse", "HEAD^").strip().decode()
        assert parent == head
        mode = g(exported, "ls-tree", "HEAD", staged_link.name).split()[0].decode()
        assert mode == "120000"
        assert g(exported, "show", f"HEAD:{staged_link.name}") == guide.name.encode()
        assert g(exported, "diff-tree", "--no-commit-id", "--name-only", "-r", "HEAD").splitlines() == [
            staged_link.name.encode(), guide.name.encode(),
        ]
        # Damage only the disposable imported repository. A lost grouped
        # declaration must be an error, not fallback to a supposed loose store.
        catalog = packs[0][0]
        assert catalog in ("packed_metadata_storage", "packed_metadata_groups")
        with sqlite3.connect(native / ".ravel/state.sqlite") as db:
            db.execute(f"DROP TABLE {catalog}")
        run(new, "--at", native, "branch", ok=False)
        result = {
            "git_source": "ripgrep",
            "git_parent_tip": parent,
            "prior_native_schema": pre,
            "typed_index_schema": schema()[0],
            "original_grouped_catalog_preserved": True,
            "removed_required_catalog_did_not_admit_loose_fallback": True,
            "older_binary_refused_before_index_access": True,
            "native_commit_receipt": compatible_tip,
            "ordinary_existing_link_unchanged": True,
            "new_link_git_mode": mode,
            "exact_git_fsck": "pass",
        }
        args.receipt.write_text(json.dumps(result, indent=2, sort_keys=True) + "\n",
                                encoding="utf-8")
        print(json.dumps(result, sort_keys=True))


if __name__ == "__main__":
    main()
