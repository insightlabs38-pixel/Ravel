#!/usr/bin/env python3
"""Verify named histories with a distinct Git root, two tags and real corpus bytes."""
import argparse
import csv
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import tempfile

helpers = runpy.run_path(str(Path(__file__).with_name("packed-restore-holdout.py")))
allocated, argv, digest, execute, sample_peak, timed, tree_material = (
    helpers[name] for name in ("allocated", "argv", "digest", "execute", "sample_peak", "timed", "tree_material")
)


def native(tool, at, *args):
    return execute(argv(tool, at, *args))


def seed(tool, source, pin, root):
    git = root / "source.git"
    subprocess.run(["git", "clone", "--quiet", "--bare", "--no-local", "--single-branch",
                    "--no-tags", "-b", "develop", source, git], check=True)
    env = {**os.environ, "GIT_AUTHOR_NAME": "Named holdout", "GIT_AUTHOR_EMAIL": "named@example.test",
           "GIT_COMMITTER_NAME": "Named holdout", "GIT_COMMITTER_EMAIL": "named@example.test",
           "GIT_AUTHOR_DATE": "2026-12-19T00:00:00Z", "GIT_COMMITTER_DATE": "2026-12-19T00:00:00Z"}

    def gitcall(*args, body=None):
        return subprocess.check_output(["git", "-C", git, *args], input=body, env=env).decode().strip()

    gitcall("update-ref", "refs/heads/develop", pin)
    gitcall("branch", "older", pin + "~16")
    blob = gitcall("hash-object", "-w", "--stdin", body=b"independent named lower root\n")
    tree = gitcall("mktree", body=f"100644 blob {blob}\tindependent.txt\n".encode())
    orphan = gitcall("commit-tree", tree, "-m", "Independent named ancestry")
    gitcall("update-ref", "refs/heads/independent", orphan)
    donor = root / "donor"
    native(tool, root, "git", "import", git, "--into", donor)
    shutil.rmtree(git)
    native(tool, donor, "tag", "release/named", "--target", "branch:independent", "-m", "Exact annotation",
           "--author-name", "Named holdout", "--author-email", "named@example.test")
    native(tool, donor, "tag", "checkpoint/older", "--target", "branch:older")
    expects = {}
    for ref in ("branch:develop", "branch:older", "branch:independent",
                "tag:release/named", "tag:checkpoint/older"):
        work = root / "expected"
        native(tool, donor, "materialize", ref, "--into", work)
        expects[ref] = (native(tool, donor, "show", ref), tree_material(work))
        shutil.rmtree(work)
    assert expects["tag:release/named"][0]["id"] == expects["branch:independent"][0]["id"]
    archive = root / "named.bundle"
    expected = native(tool, donor, "bundle", "write-refs", "--compact", "--into", archive)["archive"]
    observed = native(tool, donor, "verify", "--deep")["verification"]["objects"]
    shutil.rmtree(donor)
    return archive, expected, expects, observed


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for label in ("binary", "git_source"):
        parser.add_argument(label, type=Path)
    parser.add_argument("pin")
    parser.add_argument("scratch", type=Path)
    parser.add_argument("--rounds", type=int, default=4)
    args = parser.parse_args()
    if args.rounds < 4:
        parser.error("at least four alternating pairs required")
    tool, source, scratch = (getattr(args, p).resolve() for p in ("binary", "git_source", "scratch"))
    print("executable", digest(tool), "source", args.pin, "filesystem",
          subprocess.check_output(["findmnt", "-no", "FSTYPE", "-T", scratch], text=True).splitlines()[0],
          file=sys.stderr)
    results = csv.writer(sys.stdout, lineterminator="\n")
    results.writerow(("round", "profile", "ns", "cpu_s", "rss_kib", "retained_bytes",
                      "retained_inodes", "refs", "objects", "archive_bytes", "peak_sample_bytes"))

    with tempfile.TemporaryDirectory(dir=scratch, prefix="packed-named-") as space:
        root = Path(space)
        archive, expected, expects, verified = seed(tool, source, args.pin, root)
        stage = root / "chosen"
        stage.mkdir()
        dest = stage / "receiver"
        for pair in range(args.rounds + 1):
            sampling = pair == args.rounds
            models = ("loose", "packed") if pair % 2 == 0 else ("packed", "loose")
            for model in models:
                flags = ("--packed",) if model == "packed" else ()
                command = argv(tool, root, "bundle", "restore-refs", archive, "--into", dest, *flags)
                if sampling:
                    peak, _ = sample_peak(command, stage)
                    ns = cpu = rss = ""
                else:
                    receipt, ns, cpu, rss = timed(command)
                    assert receipt["archive"] == expected
                    if flags:
                        assert receipt["pack"]["entries"] == verified["blobs"]
                        assert receipt["minimum_repository_schema"] == 17
                    peak = ""
                verification = native(tool, dest, "verify", "--deep")["verification"]
                assert verification["objects"] == verified
                assert verification["branches"] == 3 and verification["tags"] == 2
                physical, inodes, _ = allocated(dest)
                copy = stage / "copy.bundle"
                repeat = native(tool, dest, "bundle", "write-refs", "--compact", "--into", copy)
                assert repeat["archive"] == expected and digest(copy) == digest(archive)
                copy.unlink()
                for ref, (exact, byte_receipt) in expects.items():
                    assert native(tool, dest, "show", ref) == exact
                    material = stage / "materialized"
                    native(tool, dest, "materialize", ref, "--into", material)
                    assert tree_material(material) == byte_receipt
                    shutil.rmtree(material)
                results.writerow(("peak" if sampling else pair + 1, model, ns, cpu, rss,
                                  physical, inodes, len(expected["refs"]), expected["objects"],
                                  archive.stat().st_size, peak))
                sys.stdout.flush()
                shutil.rmtree(dest)
                assert not any(stage.iterdir())


if __name__ == "__main__":
    main()
