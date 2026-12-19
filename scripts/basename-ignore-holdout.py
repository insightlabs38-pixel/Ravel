#!/usr/bin/env python3
"""Compare native ignore receipts over a real ripgrep history with generated output trees."""
import argparse
import csv
import hashlib
import json
import tarfile
from pathlib import Path
import subprocess
import sys
import tempfile
import time

parser = argparse.ArgumentParser(description=__doc__)
for name in ("baseline", "candidate", "ripgrep_bare", "scratch"):
    parser.add_argument(name, type=lambda s: Path(s).resolve(strict=True))
args = parser.parse_args()
pin = "4ee6dbe422f05025a26388a8a863ba4b99e43bb7"
assert (
    subprocess.check_output(
        ["git", "--git-dir", args.ripgrep_bare, "rev-parse", "compat-holdout"],
        text=True,
    ).strip() == pin
)
assert args.baseline.read_bytes() != args.candidate.read_bytes()
report = csv.writer(sys.stdout, lineterminator="\n")
report.writerow(("case", "dirs", "files_per_dir", "round", "arm", "wall_ns", "receipt"))
with tempfile.TemporaryDirectory(dir=args.scratch, prefix="ravel-name-ignore-") as tmp:
    top = Path(tmp)
    native = top / "repo"
    def run(exe, *command, ok=True):
        result = subprocess.run(
            [exe, "--json", "--at", top if not native.exists() else native, *command],
            capture_output=True, check=ok,
        )
        return result

    run(args.baseline, "git", "import", args.ripgrep_bare, "--branch", "compat-holdout",
        "--into", native)
    # Git archive recreates the real source tree, including its pre-existing
    # symlink. This is an ignore/status comparison, not native link support.
    with tempfile.TemporaryFile() as data:
        subprocess.run(["git", "-C", args.ripgrep_bare, "archive", pin],
                       stdout=data, check=True)
        data.seek(0)
        with tarfile.open(fileobj=data) as tree:
            tree.extractall(native, filter="data")
    rule_path = native / ".ravelignore"
    src = native / "Cargo.toml"
    assert src.is_file()
    with src.open("ab") as modified:
        modified.write(b"\n# intentional working edit\n")

    for case, count, files_per_dir in (
        ("no-match-control", 0, 0), ("ordinary-monorepo", 96, 24), ("wide", 1100, 2),
    ):
        literals = []
        for ix in range(count):
            literal = f"output/module-{ix:04d}/target"
            out = native / literal
            out.mkdir(parents=True, exist_ok=True)
            (out.parent / "not-a-target").write_text("visible\n")
            for child in range(files_per_dir):
                (out / f"generated-{child:04d}").write_text("ignore\n")
            literals.append(literal)
        explicit = "".join(f"/{p}/\n" for p in literals)
        generic = "**/target/\n"
        def sample(exe, config, *flags):
            rule_path.write_text(config)
            start = time.perf_counter_ns()
            done = run(exe, "status", *flags, ok=False)
            return done, time.perf_counter_ns() - start

        unfiltered, _ = sample(args.baseline, "")
        unfiltered.check_returncode()
        full = json.loads(unfiltered.stdout)
        heads = set(literals)
        hidden = lambda name: any(
            name[:cut] in heads for cut, char in enumerate(name) if char == "/"
        )
        known_status = [
            row for row in full["paths"]
            if row["working"] != "untracked" or not hidden(row["path"])
        ]
        assert sum(row["path"] == "Cargo.toml" and row["working"] == "modified"
                   for row in known_status) == 1
        if count > 1024:
            rejected, _ = sample(args.baseline, explicit, "--ignored")
            assert rejected.returncode != 0 and b"1024 rules" in rejected.stderr
            shown, _ = sample(args.candidate, generic, "--ignored")
            shown.check_returncode()
            result = json.loads(shown.stdout)
            assert {row["path"] for row in result["paths"] if row["working"] == "ignored"} == heads
            assert [row for row in result["paths"] if row["working"] != "ignored"] == known_status
            report.writerow((case, count, files_per_dir, 0, "candidate",
                             "", hashlib.sha256(shown.stdout).hexdigest()))
            continue
        expected, _ = sample(args.baseline, explicit, "--ignored")
        expected.check_returncode()
        assert [row for row in json.loads(expected.stdout)["paths"]
                if row["working"] != "ignored"] == known_status
        for pair in range(8):
            arms = (("rooted", args.baseline, explicit), ("basename", args.candidate, generic))
            for arm, exe, rules in (arms if pair % 2 == 0 else arms[::-1]):
                done, elapsed = sample(exe, rules, "--ignored")
                done.check_returncode()
                assert expected.stdout == done.stdout
                report.writerow((case, count, files_per_dir, pair, arm,
                                 elapsed, hashlib.sha256(done.stdout).hexdigest()))
        ordinary, _ = sample(args.candidate, generic)
        ordinary.check_returncode()
        assert json.loads(ordinary.stdout)["paths"] == known_status
