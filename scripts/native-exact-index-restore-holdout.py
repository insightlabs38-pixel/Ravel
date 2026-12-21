#!/usr/bin/env python3
"""Recover independently checked committed and staged QOI bytes in place."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import tempfile


def main():
    parse = argparse.ArgumentParser(description=__doc__)
    parse.add_argument("ravel", type=Path)
    parse.add_argument("qoi_git", type=Path)
    parse.add_argument("scratch", type=Path)
    args = parse.parse_args()
    binary, qoi = args.ravel.resolve(strict=True), args.qoi_git.resolve(strict=True)
    pin = "ffb2d2cb74a1de60819b21b939f7209aa53e91c1"
    exact = subprocess.check_output(["git", "-C", qoi, "show", f"{pin}:qoi.h"])
    staged = exact + b"\n/* Staged checkout recovery fixture. */\n"
    with tempfile.TemporaryDirectory(dir=args.scratch) as temporary:
        root = Path(temporary)
        native = root / "work"

        def r(at, *words, ok=True):
            result = subprocess.run([binary, "--json", "--at", at, *words],
                                    capture_output=True, check=False, timeout=120)
            if (result.returncode == 0) != ok:
                raise RuntimeError((words, result.stderr.decode(errors="replace")))
            if ok:
                return json.loads(result.stdout)
            return result.stderr.decode(errors="replace")

        r(root, "git", "import", qoi, "--from-commit", pin, "--into", native, "--checkout")
        original = r(native, "show", "@")["id"]
        file = native / "qoi.h"
        assert file.read_bytes() == exact
        file.write_bytes(staged)
        receipt = r(native, "add", "qoi.h")["staged"][0]
        file.write_bytes(b"independent later dirty edit")
        assert "refusing to overwrite" in r(native, "restore", "qoi.h", "--from-index", ok=False)
        assert file.read_bytes() == b"independent later dirty edit"
        file.unlink()
        recovered = r(native, "restore", "qoi.h", "--from-index")
        assert receipt["object"] in json.dumps(recovered) and file.read_bytes() == staged
        file.unlink()
        r(native, "restore", "qoi.h", "--revision", f"commit:{original}")
        assert file.read_bytes() == exact
        assert r(native, "show", "@")["id"] == original
        final = r(native, "commit", "-m", "Commit the recovered staged view independently",
                  "--author-name", "Fixture", "--author-email", "fixture@example.test")["commit"]
        isolated = root / "committed-view"
        r(native, "materialize", f"commit:{final}", "--into", isolated)
        assert (isolated / "qoi.h").read_bytes() == staged
        assert file.read_bytes() == exact
        r(native, "verify", "--deep")
        print(json.dumps({
            "independent_git_base": pin,
            "tracked_path": "qoi.h",
            "independent_git_bytes_sha256": sha256(exact).hexdigest(),
            "exact_staged_bytes_sha256": sha256(staged).hexdigest(),
            "restored_staged_object": receipt["object"],
            "returned_native_commit": final,
            "dirty_entry_not_overwritten": True,
            "exact_historic_recovery_left_index_unchanged": True,
            "later_commit_used_staged_bytes_not_worktree": True,
            "deep_native_verification": "pass",
        }, sort_keys=True))


if __name__ == "__main__":
    main()
