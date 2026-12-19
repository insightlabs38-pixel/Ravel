#!/usr/bin/env python3
"""Compare byte-identical status reports on real and synthetic ordinary histories."""
import argparse
import csv
import hashlib
import io
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time


def run(*args, cwd=None):
    return subprocess.check_output(args, cwd=cwd, stderr=subprocess.PIPE)


def generate(root, family, source, revision):
    if family == "source":
        archive = run("git", "-C", source, "archive", revision)
        with tarfile.open(fileobj=io.BytesIO(archive)) as tree:
            tree.extractall(root, filter="data")
    else:
        files, size = (3072, 512) if family == "wide" else (6, 2 << 20)
        for i in range(files):
            folder = root / f"group-{i % 47:02d}" / "sources"
            folder.mkdir(parents=True, exist_ok=True)
            (folder / f"file-{i:05d}").write_bytes(
                hashlib.shake_256(f"ravel-exact-status:{i}".encode()).digest(size)
            )
    run("git", "init", "--quiet", "-b", "main", root)
    run("git", "-C", root, "-c", "core.autocrlf=false", "add", "--force", ".")
    run("git", "-C", root, "-c", "user.name=Status holdout",
        "-c", "user.email=status@example.test", "-c", "commit.gpgsign=false",
        "commit", "--quiet", "-m", "holdout")
    return sorted(p for p in root.rglob("*") if p.is_file() and ".git" not in p.parts)


def collect(command):
    begin = time.perf_counter_ns()
    output = run(*command)
    return output, (time.perf_counter_ns() - begin) / 1e6


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--before", required=True, type=Path)
    p.add_argument("--after", required=True, type=Path)
    p.add_argument("--git-source", required=True, type=Path)
    p.add_argument("--revision", required=True)
    p.add_argument("--scratch", type=Path)
    p.add_argument("--rounds", type=int, default=8)
    opts = p.parse_args()
    variants = (("before", opts.before.resolve()), ("after", opts.after.resolve()))
    if variants[0][1].samefile(variants[1][1]) or (
        hashlib.sha256(variants[0][1].read_bytes()).digest()
        == hashlib.sha256(variants[1][1].read_bytes()).digest()
    ):
        raise ValueError("baseline and candidate must be distinct byte images")
    report = csv.writer(sys.stdout)
    report.writerow(("family", "case", "round", "variant", "milliseconds", "report_sha256"))
    with tempfile.TemporaryDirectory(prefix="ravel-status-", dir=opts.scratch) as tmp:
        for family in ("source", "wide", "large"):
            base = Path(tmp) / family
            source, into = base / "source", base / "native"
            source.mkdir(parents=True)
            files = generate(source, family, opts.git_source, opts.revision)
            cli = variants[0][1]
            run(cli, "git", "import", source, "--into", into)
            pick = [into / p.relative_to(source) for p in files]
            for original, copied in zip(files, pick):
                copied.parent.mkdir(parents=True, exist_ok=True)
                if original.is_symlink():
                    raise ValueError("ordinary-file status fixture includes a symlink")
                shutil.copy2(original, copied)
            for case, flags in (
                ("clean", ("--tracked-only",)),
                ("dirty", ("--tracked-only",)),
                ("untracked", ("--ignored",)),
            ):
                if case == "dirty":
                    for file in pick[::max(1, len(pick) // 5)][:4]:
                        with file.open("r+b") as out:
                            x = out.read(1)
                            if x:
                                out.seek(0)
                                out.write(bytes((x[0] ^ 0x20,)))
                    pick[-1].unlink()
                if case == "untracked":
                    (into / ".ravelignore").write_text("ignored/\n")
                    (into / "ignored").mkdir()
                    (into / "ignored" / "hidden").write_text("not enumerated")
                    (into / "new-files").mkdir()
                    (into / "new-files" / "present").write_text("untracked")
                def command(exe):
                    return (exe, "--at", into, "--json", "status", *flags)
                expected = run(*command(cli))
                if run(*command(variants[1][1])) != expected:
                    raise RuntimeError(f"{family}/{case}: warmup differs")
                checksum = hashlib.sha256(expected).hexdigest()
                for n in range(opts.rounds):
                    for variant, exe in variants[::1 if n % 2 == 0 else -1]:
                        output, elapsed = collect(command(exe))
                        if output != expected:
                            raise RuntimeError(f"{family}/{case}: exact output differs")
                        report.writerow((family, case, n + 1, variant, f"{elapsed:.3f}", checksum))
                sys.stdout.flush()


if __name__ == "__main__":
    main()
