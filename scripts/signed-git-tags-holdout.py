#!/usr/bin/env python3
"""Round-trip two pinned signed zlib release tags, with Git as independent reader.

Build a disposable bare SHA-1 fixture with the two tag refs and local main
at v1.3.2's peeled Commit. See GIT_EXCHANGE.md for the exact refs.
"""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

TIP = "da607da739fa6047df13e66a2af6b8bec7c2a498"
TAGS = {
    "v1.3.1": "925af44f3cde53c6b076611c297850091b5dc7bb",
    "v1.3.2": "216c70c020aa53f0c40920d155f808b6b59c9acb",
}


def run(*argv):
    result = subprocess.run(argv, capture_output=True)
    if result.returncode:
        raise RuntimeError(f"{argv!r}: {result.stderr.decode(errors='replace')}")
    return result.stdout


def git(repo, *args):
    return run("git", "-C", repo, *args)


def main():
    if len(sys.argv) not in (3, 4):
        raise SystemExit("usage: signed-git-tags-holdout.py RAVEL ZLIB_BARE_GIT [NATIVE_SCRATCH]")
    ravel, source = (Path(value).resolve(strict=True) for value in sys.argv[1:3])
    native_scratch = Path(sys.argv[3]).resolve(strict=True) if len(sys.argv) == 4 else None
    assert git(source, "rev-parse", "--is-bare-repository").strip() == b"true"
    os.environ.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)
    with (
        tempfile.TemporaryDirectory(prefix="ravel-zlib-tags-") as td,
        tempfile.TemporaryDirectory(prefix="ravel-zlib-native-", dir=native_scratch) as nd,
    ):
        root, native_root = Path(td), Path(nd)
        local = root / "source.git"
        shutil.copytree(source, local)
        assert git(local, "rev-parse", "HEAD").decode().strip() == TIP
        original = {}
        for name, expected in TAGS.items():
            assert git(local, "rev-parse", f"refs/tags/{name}").decode().strip() == expected
            payload = git(local, "cat-file", "tag", expected)
            assert b"\n-----BEGIN PGP SIGNATURE-----\n" in payload
            original[name] = payload
        strict = native_root / "strict"
        refused = subprocess.run(
            [ravel, "git", "import", local, "--into", strict], capture_output=True,
        )
        assert refused.returncode != 0 and not (strict / ".ravel" / "READY").exists()
        assert b"signature metadata" in refused.stderr, refused.stderr
        if strict.exists():
            shutil.rmtree(strict)  # Only the disposable, unready strict import.
        native = native_root / "native"
        result = json.loads(run(
            ravel, "--json", "git", "import", local, "--preserve-signed", "--into", native,
        ))["import"]
        assert result["preserved_signed_tags"] == 2
        local.rename(root / "sender.offline")
        verification = json.loads(run(ravel, "--at", native, "--json", "verify", "--deep"))
        returned = root / "returned"
        run(ravel, "--at", native, "git", "export", "--into", returned)
        assert git(returned, "rev-parse", "HEAD").decode().strip() == TIP
        git(returned, "fsck", "--strict")
        for name, expected in TAGS.items():
            assert git(returned, "rev-parse", f"refs/tags/{name}").decode().strip() == expected
            assert git(returned, "cat-file", "tag", expected) == original[name]
        print(json.dumps({
            "source": "https://github.com/madler/zlib",
            "tip": TIP,
            "verified_commits": verification["verification"]["objects"]["commits"],
            "preserved_tags": result["preserved_signed_tags"],
            "strict_default_refused": True,
            "sender_unmounted_from_original_path": True,
            "independent_git_fsck_strict": True,
            "tag_payload_sha256": {
                name: hashlib.sha256(payload).hexdigest() for name, payload in original.items()
            },
            "tag_objects": TAGS,
        }, sort_keys=True))


if __name__ == "__main__":
    main()
