#!/usr/bin/env python3
"""Compare first-parent origins with an independent Git history and import."""
import argparse
import json
import os
import pathlib
import re
import subprocess
import tempfile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=pathlib.Path)
    binary = parser.parse_args().binary.resolve(strict=True)
    with tempfile.TemporaryDirectory() as temporary:
        root = pathlib.Path(temporary)
        source = root / "git"
        source.mkdir()
        target = root / "native"
        env = {**os.environ, "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1"}

        def git(*args):
            return subprocess.check_output(
                ["git", "-C", str(source), "-c", "user.name=Fixture",
                 "-c", "user.email=fixture@example.test", *args],
                env=env,
            )

        def ravel(*args):
            return json.loads(subprocess.check_output([binary, "--json", *map(str, args)]))

        git("init", "-q", "--object-format=sha1", "-b", "main")
        lines = [f"line-{n:04} original\n" for n in range(6000)]
        for n in range(12):
            if n:
                lines[7 + n * 3] = f"change-{n:02} early\n"
                lines.insert(201 + n * 2, f"insertion-{n:02}\n")
                del lines[3836 - n]
                lines[5781 - n * 3] = f"change-{n:02} late\n"
            (source / "lines").write_text("".join(lines), encoding="utf-8")
            git("add", "lines")
            git("commit", "-qm", f"revision {n}")
        expected = []
        tokens = r"(?m)^([0-9a-f]{40}) ([0-9]+) ([0-9]+)(?: [0-9]+)?$"
        for sha, orig, position in re.findall(
            tokens, git("blame", "--first-parent", "--line-porcelain", "--", "lines").decode()
        ):
            expected.append((sha, int(orig), int(position)))
        ravel("git", "import", source, "--branch", "main", "--into", target)
        authorities = {
            sha: ravel("--at", target, "git", "map", sha)["native"]
            for sha in set(sha for sha, _, _ in expected)
        }
        actual = ravel("--at", target, "blame", "lines")["blame"]
        assert actual["complete"] and len(actual["lines"]) == len(expected) == len(lines)
        for entry, (sha, orig, position), text in zip(actual["lines"], expected, lines, strict=True):
            assert entry["line"] == position and entry["text"] == text
            assert entry["origin"] == {"commit": authorities[sha], "line": orig}
        print(f"{len(expected)} exact first-parent origins agree with Git across {len(authorities)} commits.")


if __name__ == "__main__":
    main()
