#!/usr/bin/env python3
"""Compare exact local Project exports on real and opaque native histories."""
import argparse
import csv
import hashlib
import importlib.util
import itertools
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location(
    "fixture", Path(__file__).with_name("project-compact-holdout.py"))
fixture = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fixture)


def inventory(root):
    digest = hashlib.sha256()
    rows = []
    for path in sorted(root.rglob("*")):
        if path.is_file():
            rows.append((path.relative_to(root).as_posix(),
                         stat.S_IMODE(path.stat().st_mode), fixture.digest(path)))
    for row in rows:
        digest.update(repr(row).encode() + b"\n")
    return len(rows), digest.hexdigest()


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for arg in ("baseline", "candidate", "source"):
        p.add_argument(arg, type=Path)
    p.add_argument("pin")
    p.add_argument("asset", type=Path)
    p.add_argument("scratch", type=Path)
    p.add_argument("--pairs", type=int, default=6)
    p.add_argument("--prior-atomic", type=Path)
    a = p.parse_args()
    stock, trial, source, asset, scratch = [x.resolve(strict=True) for x in
                                            [a.baseline, a.candidate, a.source, a.asset, a.scratch]]
    modes = [("baseline", stock), ("atomic", trial)]
    if a.prior_atomic:
        modes.append(("atomic-marker", a.prior_atomic.resolve(strict=True)))
    orders = list(itertools.permutations(modes))
    tested = [(name, fixture.digest(path)) for name, path in modes]
    if len({digest for _, digest in tested}) != len(tested):
        raise ValueError("materialization comparison requires distinct benchmark binaries")
    print("binaries", tested,
          "commit", a.pin, "asset", fixture.digest(asset),
          "filesystem", subprocess.check_output(["findmnt", "-T", scratch, "-n", "-o", "FSTYPE"],
                                                text=True).strip(), file=sys.stderr)
    out = csv.writer(sys.stdout, lineterminator="\n")
    out.writerow(("family", "scope", "pair", "mode", "files", "tree_sha256",
                  "snapshot", "elapsed_ns", "cpu_s", "rss_kib"))
    for family in ("history", "opaque"):
        with tempfile.TemporaryDirectory(dir=scratch, prefix="local-project-materialization-") as tmp:
            root = Path(tmp)
            app, lib, project = fixture.setup(trial, source, a.pin, asset, root, family)
            fixture.cli(trial, project, "project", "workspace", "create", "review", "--from", "main")
            # Git import did not populate files; a newly written working file
            # must still be excluded from the exact historical checkout.
            (app / "untracked-no-copy").write_bytes(b"dirty working bytes\n")
            original_refs = fixture.cli(trial, project, "project", "snapshot", "show", "main")
            expected = {}
            common = ("project", "workspace", "materialize", "review")
            for pair in range(1, a.pairs + 1):
                scopes = ("full", "selected")
                if pair % 2 == 0:
                    scopes = scopes[::-1]
                for scope in scopes:
                    options = ("--component", "app") if scope == "selected" else ()
                    for label, binary in orders[(pair - 1) % len(orders)]:
                        dest = root / "output"
                        result, wall, cpu, rss = fixture.timed(fixture.command(
                            binary, project, *common, "--into", dest, *options))
                        count, digest = inventory(dest)
                        assert not (dest / ".ravel-project").exists()
                        assert not (dest / "app/untracked-no-copy").exists()
                        assert (dest / "lib/stable").is_file() == (scope == "full")
                        report = result["materialized" if scope == "full" else "sparse_export"]
                        witness = (count, digest, report)
                        if scope in expected:
                            assert witness == expected[scope], (family, scope, expected[scope], witness)
                        expected[scope] = witness
                        assert report["files"] == count
                        out.writerow((family, scope, pair, label, count, digest, report["snapshot"],
                                      wall, "%.6f" % cpu, rss))
                        sys.stdout.flush()
                        shutil.rmtree(dest)
            assert fixture.cli(trial, project, "project", "snapshot", "show", "main") == original_refs
            assert (app / "untracked-no-copy").read_bytes() == b"dirty working bytes\n"


if __name__ == "__main__":
    main()
