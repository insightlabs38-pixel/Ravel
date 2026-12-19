#!/usr/bin/env python3
"""Check split and rejoin of a real immutable history without moving ordinary refs."""
import argparse
import hashlib
import json
from pathlib import Path
import runpy
import shutil
import subprocess
import tempfile

helper = runpy.run_path(str(Path(__file__).with_name("packed-restore-holdout.py")))
argv, digest, execute, tree_material = (helper[k] for k in ("argv", "digest", "execute", "tree_material"))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("binary", "git_source", "scratch"):
        parser.add_argument(name, type=Path)
    parser.add_argument("revision")
    args = parser.parse_args()
    tool, source, scratch = (getattr(args, name).resolve()
                             for name in ("binary", "git_source", "scratch"))
    with tempfile.TemporaryDirectory(dir=scratch, prefix="ravel-real-hunks-") as temp:
        root = Path(temp)
        git = root / "source.git"
        subprocess.run(["git", "clone", "--quiet", "--bare", "--single-branch", "--no-tags",
                        "--no-local", "-b", "develop", source, git], check=True)
        subprocess.run(["git", "-C", git, "update-ref", "refs/heads/develop", args.revision], check=True)
        native = root / "native"
        execute(argv(tool, root, "git", "import", git, "--into", native))
        shutil.rmtree(git)

        def call(*command):
            return execute(argv(tool, native, *command))
        author = ("--author-name", "Hunk Fixture", "--author-email", "hunk@example.test")
        filename = "src/project_bisect.rs"
        at = native / filename
        initialized = root / "untouched"
        call("materialize", "@", "--into", initialized)
        original = (initialized / filename).read_bytes().splitlines(keepends=True)
        shutil.rmtree(initialized)
        at.parent.mkdir(parents=True, exist_ok=True)
        assert len(original) > 210
        first = original[:45] + [b"// First independent edit.\n"] + original[45:]
        second = original[:195] + [b"// Second independent edit.\n"] + original[195:]
        proposed = first[:196] + [b"// Second independent edit.\n"] + first[196:]
        before = call("show", "@")
        call("change", "create", "real-mixed", "--description", "Two independent source edits")
        at.write_bytes(b"".join(proposed))
        frozen = call("change", "revise", "real-mixed", "--path", filename, "-m",
                      "Edit an actual pinned source file", *author)["revision"]
        plan = call("change", "hunks", frozen["id"], filename)["plan"]
        assert len(plan["hunks"]) == 2
        assert plan["hunks"][0]["base_line"] == 46
        assert plan["hunks"][0]["inserted"] == ["// First independent edit.\n"]
        # The visible working file now disagrees completely; neither split
        # output may use it as an input.
        at.write_bytes(b"worktree deliberately irrelevant\n")
        parts = call("change", "split", "real-mixed", "--revision", frozen["id"],
                     "--first", "first-real", "--remainder", "second-real",
                     "--hunk-file", filename, "--hunk", plan["hunks"][0]["id"], *author)["split"]
        a, b = (parts[name]["current"] for name in ("first", "remainder"))
        for selection, expected in ((a, first), (b, second)):
            out = root / "one-part"
            call("materialize", selection["proposed"], "--into", out)
            assert (out / filename).read_bytes() == b"".join(expected)
            shutil.rmtree(out)
        merged = call("change", "combine", a["id"], b["id"], "--into", "rejoined-real",
                      "--merge-content", *author)["combined"]
        # Use full independent materialization, not just the touched file.
        expected, observed = root / "expected", root / "observed"
        call("materialize", frozen["proposed"], "--into", expected)
        child = call("change", "show", "rejoined-real")["change"]["current"]["proposed"]
        call("materialize", child, "--into", observed)
        manifest = tree_material(expected)
        assert manifest == tree_material(observed)
        assert call("show", "@") == before
        assert at.read_bytes() == b"worktree deliberately irrelevant\n"
        assert call("verify", "--deep")["verification"]["pending_worktree"] is None
        print(json.dumps({"git_source": args.revision, "binary_sha256": digest(tool),
                          "source_file": filename, "original_lines": len(original),
                          "proposed_sha256": hashlib.sha256(b"".join(proposed)).hexdigest(),
                          "rejoined_tree_manifest": manifest,
                          "hunks": len(plan["hunks"]), "combined_paths": merged["paths"]},
                         sort_keys=True))


if __name__ == "__main__":
    main()
