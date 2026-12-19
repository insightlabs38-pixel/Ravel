#!/usr/bin/env python3
"""Compare checked raw Project restore at two canonical header widths."""
import argparse
import csv
from pathlib import Path
import runpy
import shutil
import struct
import sys
import tempfile

tools = runpy.run_path(str(Path(__file__).with_name("packed-restore-holdout.py")))
argv, execute, timed, digest = (tools[name] for name in ("argv", "execute", "timed", "digest"))
parser = argparse.ArgumentParser(description=__doc__)
for key in ("baseline", "candidate", "fixture", "scratch"):
    parser.add_argument(key, type=lambda s: Path(s).resolve(strict=True))
a = parser.parse_args()
assert digest(a.baseline) != digest(a.candidate)
out = csv.writer(sys.stdout, lineterminator="\n")
out.writerow(("case", "header_bytes", "pair", "arm", "wall_ns", "cpu_s", "rss_kib", "head"))
with tempfile.TemporaryDirectory(dir=a.scratch, prefix="ravel-project-wide-wire-") as temp:
    root = Path(temp)
    for case in ("small", "wide"):
        source = a.fixture / f"{case}.ravel"
        with source.open("rb") as stream:
            prefix = stream.read(len(b"RAVEL-PROJECT-BUNDLE\x02"))
            assert prefix == b"RAVEL-PROJECT-BUNDLE\x02"
            size, = struct.unpack("<I", stream.read(4))
        assert (size >= 4 << 20) == (case == "wide")
        exact = None
        for round in range(8):
            runs = (("old", a.baseline), ("new", a.candidate))
            for arm, binary in (runs if round%2 == 0 else runs[::-1]):
                into = root / "restored"
                value, ns, cpu, rss = timed(argv(binary, root,
                                                "project", "restore-refs", source, "--into", into))
                result = value["exchange"]
                if exact is None:
                    exact = result
                assert result == exact and result["snapshots"] == (1728 if case == "wide" else 4)
                actual = execute(argv(binary, into, "project", "doctor", "--all-refs", "--deep"))["verification"]
                assert actual["refs"] == result["refs"] and actual["snapshots"] == result["snapshots"]
                out.writerow((case, size, round, arm, ns, cpu, rss, result["snapshot"]))
                sys.stdout.flush()
                shutil.rmtree(into)
