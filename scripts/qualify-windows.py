#!/usr/bin/env python3
"""One native Windows gate; does not install runtimes or claim hosted providers."""

import argparse
import json
from pathlib import Path
import subprocess
import sys

TOOLCHAIN = "+1.85.1"
CARGO = ("cargo", TOOLCHAIN)
PORTABILITY = (
    (*CARGO, "test", "--locked", "--workspace"),
    (sys.executable, "scripts/repeat-supervisor-presence.py"),
    (*CARGO, "run", "--locked", "--no-default-features", "--", "--version"),
    (*CARGO, "check", "--locked", "--features", "s3", "--bin", "ravel"),
    (*CARGO, "test", "--locked", "--features", "s3", "--lib",
     "sparse_component_clone_requires_selected_pages_but_not_unrelated_pages"),
    (*CARGO, "test", "--locked", "--test", "git_large_blobs", "--", "--ignored"),
    (*CARGO, "test", "--locked", "--test", "git_reftable_selection", "--", "--ignored"),
    (*CARGO, "test", "--locked", "--features", "signing", "--lib",
     "portable_signed_capsule_restores_without_runtime_store"),
)
S3_SEED = (
    (*CARGO, "test", "--locked", "--features", "s3", "--lib",
     "s3_remote::resume::portable_seed_tests::"),
)
PIPELINE = (
    (*CARGO, "test", "--locked", "--features", "windows-host", "--lib",
     "windows_pipeline::process_directory_tests::"),
    (*CARGO, "test", "--locked", "--features", "windows-host", "--test",
     "windows_pipeline", "--test", "project_proposal_preview", "--test", "build_info",
     "--test", "weighted_dag", "--test", "gitlink_run", "--test", "cross_host_rebuild"),
)
LANES = {
    "all": PORTABILITY + S3_SEED + PIPELINE,
    "portability": PORTABILITY,
    "pipeline": PIPELINE,
    "s3-seed": S3_SEED,
}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--lane", choices=LANES, default="all",
                        help="run one existing CI lane instead of the combined gate")
    parser.add_argument("--plan", action="store_true",
                        help="print the exact commands without running them")
    options = parser.parse_args()
    commands = LANES[options.lane]
    if options.plan:
        print(json.dumps({"lane": options.lane, "host_required": "windows",
                          "executed": False, "commands": commands}, indent=2))
        return 0
    if sys.platform != "win32":
        parser.error("this gate requires native Windows; use scripts/qualify-local.sh on Linux")
    root = Path(__file__).resolve().parent.parent
    try:
        for command in commands:
            print("+ " + subprocess.list2cmdline(command), flush=True)
            subprocess.run(command, cwd=root, check=True)
    except FileNotFoundError as error:
        print(f"Missing command: {error.filename}. Install Rustup and Git for Windows.", file=sys.stderr)
        return 2
    except subprocess.CalledProcessError as error:
        print(f"Windows gate stopped after native command exited {error.returncode}.",
              file=sys.stderr)
        return 1
    print(f"Native Windows {options.lane} gate passed: {len(commands)} commands.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
