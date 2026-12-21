#!/usr/bin/env python3
"""Measure raising only one isolated task checkout cap on a QOI-derived history."""
import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import subprocess
import tempfile
from time import monotonic


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ravel", type=Path)
    parser.add_argument("qoi_git", type=Path)
    parser.add_argument("scratch", type=Path)
    args = parser.parse_args()
    ravel, qoi, scratch = (value.resolve(strict=True) for value in (args.ravel, args.qoi_git, args.scratch))
    pin = "ffb2d2cb74a1de60819b21b939f7209aa53e91c1"
    git_env = {**os.environ, "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull,
               "GIT_NO_LAZY_FETCH": "1", "GIT_ALLOW_PROTOCOL": ""}
    header = subprocess.check_output(["git", "-C", qoi, "show", f"{pin}:qoi.h"], env=git_env)
    with tempfile.TemporaryDirectory(dir=scratch) as temp:
        root = Path(temp)
        repo = root / "source"

        def run(*args, at=None, ok=True):
            command = [ravel, "--json", "--at", at or repo, *args]
            result = subprocess.run(command, capture_output=True, timeout=900)
            if (result.returncode == 0) != ok:
                raise RuntimeError((command, result.returncode, result.stderr.decode(errors="replace")))
            return json.loads(result.stdout)

        run("git", "import", qoi, "--from-commit", pin, "--checkout", "--into", repo, at=root)
        assert (repo / "qoi.h").read_bytes() == header
        # Test the entry count independently of byte count. The real QOI
        # files remain present, and one authentic file becomes the output.
        for batch in range(24):
            group = repo / "wide" / f"batch-{batch:02d}"
            group.mkdir(parents=True)
            for index in range(4173):
                (group / f"entry-{index:04d}").touch()
        payload_entries = 24 * 4173
        assert payload_entries > 100_000
        config = """schema=1
name="isolated-checkout-holdout"
isolated_jobs=2
%s
[[tasks]]
name="copy"
argv=["/bin/sh","-c","cp qoi.h exact.h"]
outputs=["exact.h"]
"""
        plan_name = "isolated-checkout-holdout.toml"
        path = repo / plan_name

        def commit(message):
            run("commit", "-m", message, "--author-name", "Fixture", "--author-email", "fixture@example.test")

        samples = {}
        for label, budget in (
            ("default", ""),
            ("admitted", "[isolated_checkout]\nentries=110000\nbytes=1048576"),
        ):
            path.write_text(config % budget)
            if label == "default":
                run("add", "--recursive", "wide")
                run("add", plan_name)
            else:
                run("add", plan_name)
            commit(label)
            start = monotonic()
            result = run("pipeline", "run", plan_name, "--trusted-host", ok=label == "admitted")["run"]
            samples[label] = {
                "id": result["id"], "state": result["state"],
                "attempts": result["attempts"], "seconds": round(monotonic() - start, 3),
            }
            if label == "default":
                assert result["state"] == "failed" and any(
                    "checkout entry limit" in (attempt.get("reason") or "") for attempt in result["attempts"]
                )
            else:
                assert result["state"] == "succeeded" and result["full_coverage"]
                outputs = run("pipeline", "artifacts", result["id"])["artifacts"]
                assert len(outputs) == 1 and outputs[0]["task"] == "copy"
                artifact = outputs[0]["artifact"]["id"]
                run("pipeline", "export-artifact", artifact, "--into", root / "checked")
                assert (root / "checked/exact.h").read_bytes() == header
                samples[label]["verified_artifact"] = artifact
        print(json.dumps({
            "qoi_tip": pin,
            "additional_empty_paths": payload_entries,
            "fixture_directory_groups": 24,
            "native_qoi_bytes_verified": len(header),
            "qoi_header_sha256": sha256(header).hexdigest(),
            "default_entries": 100000,
            "admitted_entries": 110000,
            "admitted_bytes": 1048576,
            "results": samples,
        }, sort_keys=True))


if __name__ == "__main__":
    main()
