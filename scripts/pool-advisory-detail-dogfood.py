#!/usr/bin/env python3
"""Inspect a freshly made, two-member pool without changing any physical object."""
import argparse
from pathlib import Path
import runpy
import subprocess
import tempfile

helpers = runpy.run_path(str(Path(__file__).with_name("packed-restore-holdout.py")))
argv, execute, tree_material = (helpers[k] for k in ("argv", "execute", "tree_material"))


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("ravel", "source", "scratch"):
        p.add_argument(name, type=Path)
    p.add_argument("commit")
    args = p.parse_args()
    ravel, source, scratch = (getattr(args, n).resolve() for n in ("ravel", "source", "scratch"))
    with tempfile.TemporaryDirectory(dir=scratch, prefix="ravel-advisory-detail-") as work:
        root = Path(work)
        pool = root / "pool"
        execute(argv(ravel, root, "pool", "init", pool))
        def archived(path):
            return subprocess.check_output(["git", "-C", source, "show", f"{args.commit}:{path}"])
        for index, file in enumerate(("src/pool.rs", "src/materialize.rs")):
            repo = root / f"member-{index}"
            repo.mkdir()
            def cli(*command):
                return execute(argv(ravel, repo, *command))
            cli("init", "--pool", pool)
            (repo / "same").write_bytes(archived("Cargo.toml"))
            (repo / "distinct").write_bytes(archived(file))
            cli("add", "same", "distinct")
            cli("commit", "-m", "Complete member fixture", "--author-name", "Fixture",
                "--author-email", "fixture@example.test")
            abandoned = repo / "abandoned"
            abandoned.write_bytes(archived(("src/index.rs", "src/main.rs")[index]))
            staged = cli("add", "abandoned")["staged"]
            cli("unstage", "abandoned")
            if index == 0:
                abandoned_ids = []
            abandoned_ids.append(staged[0]["object"])
        objects = pool / "objects"
        before = tree_material(objects)
        command = ("pool", "audit", pool, "--deep", "--freeze-roots")
        ordinary = execute(argv(ravel, root, *command))
        assert ordinary["advisory"]
        assert ordinary["audit"]["objects_unseen_in_observed_roots"] == 2
        assert "largest_unseen_loose_files" not in ordinary["audit"]
        detailed = execute(argv(ravel, root, *command, "--top-unseen", "2"))
        assert detailed["advisory"]
        observed = detailed["audit"]["largest_unseen_loose_files"]
        assert set(abandoned_ids) == {entry["object"] for entry in observed}
        expected = []
        for ident in abandoned_ids:
            file = objects / ident[:2] / ident[2:]
            always = file.stat()
            alloc = getattr(always, "st_blocks", None)
            if alloc is not None:
                alloc *= 512
            expected.append((-(alloc if alloc is not None else always.st_size), ident,
                             always.st_size, alloc))
        assert observed == [
            {"object": oid, "file_bytes": size, "allocated_bytes": alloc}
            for _, oid, size, alloc in sorted(expected)
        ]
        assert tree_material(objects) == before
        print("two complete peers, exact on-disk ranking of two unseen loose files; no object changed")


if __name__ == "__main__":
    main()
