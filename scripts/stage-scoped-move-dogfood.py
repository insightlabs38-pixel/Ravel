#!/usr/bin/env python3
"""Stage real file moves from one frozen Git import without consuming its missing siblings."""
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
    cfg = p.parse_args()
    ravel, source, scratch = (getattr(cfg, name).resolve() for name in ("ravel", "source", "scratch"))
    with tempfile.TemporaryDirectory(dir=scratch, prefix="ravel-stage-move-") as d:
        root = Path(d)
        git, native = root / "fixture.git", root / "checkout"
        subprocess.run(["git", "clone", "--quiet", "--no-local", "--bare", "--single-branch",
                        "--no-tags", "-b", "develop", source, git], check=True)
        subprocess.run(["git", "-C", git, "update-ref", "refs/heads/develop", cfg.commit], check=True)
        commits = int(subprocess.check_output(["git", "-C", git, "rev-list", "--count", "develop"]))
        assert commits >= 100
        execute(argv(ravel, root, "git", "import", git, "--into", native))
        def cli(*command):
            return execute(argv(ravel, native, *command))
        pre = root / "pre"
        first = cli("materialize", "--path", "scripts", "--path", "src/main.rs", "--into", pre)
        (pre / "scripts").rename(native / "scripts")
        base_commit = first["sparse_export"]["source_commit"]
        assert not (native / "src/main.rs").exists()
        selected = sorted(q for q in (native / "scripts").iterdir() if q.is_file())
        assert len(selected) >= 9
        tombstones = sorted(q.relative_to(native).as_posix() for q in selected[:9])
        for q in selected[:4]:
            q.rename(q.with_name("fixture-moved-" + q.name))
        for q in selected[4:9]:
            q.unlink()
        before = tree_material(native / "scripts")
        report = cli("add", "--recursive", "--include-deletions", "scripts")
        assert report["removed"] == tombstones, report["removed"]
        assert tree_material(native / "scripts") == before
        cli("commit", "-m", "Scope-preserving stage and exact moves",
            "--author-name", "Fixture", "--author-email", "fixture@example.test")
        post = root / "post"
        second = cli("materialize", "--path", "scripts", "--path", "src/main.rs", "--into", post)
        assert second["sparse_export"]["source_commit"] != base_commit
        assert tree_material(post / "scripts") == before
        assert (post / "src/main.rs").read_bytes() == (pre / "src/main.rs").read_bytes()
        assert not (native / "src/main.rs").exists()
        cli("verify", "--deep")
        print(f"{commits} Git commits, four exact moves, five further removals; omitted tracked source exact")


if __name__ == "__main__":
    main()
