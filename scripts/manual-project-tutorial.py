#!/usr/bin/env python3
"""Execute the exact public tutorial's shell blocks in an isolated workspace."""
import argparse
import os
from pathlib import Path
import re
import subprocess
import tempfile

ap = argparse.ArgumentParser(description=__doc__)
ap.add_argument("ravel", type=Path)
ap.add_argument("--tutorial", type=Path,
                default=Path(__file__).resolve().parent.parent / "docs/guides/tutorial.md")
args = ap.parse_args()
binary = args.ravel.resolve(strict=True)
blocks = re.findall(r"```sh\n(.*?)\n```", args.tutorial.read_text(encoding="utf-8"), re.S)
assert len(blocks) == 5, "expected all five tutorial sections"
with tempfile.TemporaryDirectory(prefix="ravel-manual-tutorial-") as directory:
    root = Path(directory)
    plan = root / "tutorial.sh"
    plan.write_text('ravel() { "$RAVEL_EXECUTABLE" "$@"; }\n' + "\n\n".join(blocks) + "\n",
                    encoding="utf-8")
    subprocess.run(["bash", str(plan)], cwd=root,
                   env={**os.environ, "RAVEL_EXECUTABLE": str(binary), "TMPDIR": str(root)},
                   check=True, timeout=120)
