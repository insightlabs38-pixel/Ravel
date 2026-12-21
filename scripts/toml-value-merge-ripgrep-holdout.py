#!/usr/bin/env python3
"""Resolve one real Cargo manifest conflict while preserving its exact formatting."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import tempfile
import tomllib


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ravel", type=Path)
    parser.add_argument("ripgrep_git", type=Path)
    parser.add_argument("scratch", type=Path)
    parser.add_argument("--named-tables", action="store_true",
                        help="merge source spans in real Cargo binary and test array rows")
    args = parser.parse_args()
    binary, git = args.ravel.resolve(strict=True), args.ripgrep_git.resolve(strict=True)
    pin = "3e85c6c148fdce38a99ceeb9d2780dc7b03b4a4f"
    original = subprocess.check_output(["git", "-C", git, "show", f"{pin}:Cargo.toml"])
    if args.named_tables:
        bin_start = original.index(b"[[bin]]\n")
        test_start = original.index(b"[[test]]\n", bin_start)
        test_end = original.index(b"\n[", test_start + 2) + 1
        first = original[bin_start:test_start]
        second = original[test_start:test_end]
        moved = b"# Keep the test declaration first after review.\n" + second.replace(
            b'"tests/tests.rs"\n', b'"tests/tests.rs" # Keep the checkout-relative test entry point.\n')
        ours = (original[:bin_start] + moved + first.replace(b"bench = false", b"bench = true")
                + original[test_end:])
        theirs = original.replace(b'"tests/tests.rs"', b'"tests/./tests.rs"')
        expected = ours.replace(b'"tests/tests.rs"', b'"tests/./tests.rs"')
        manifest = tomllib.loads(expected.decode())
        assert manifest["bin"][0]["bench"] is True
        assert manifest["test"][0]["path"] == "tests/./tests.rs"
        assert expected.index(b"[[test]]") < expected.index(b"[[bin]]")
    else:
        marker = b'first class support on Windows, macOS and Linux.\n"""\n'
        assert original.count(marker) == 1
        block_start = original.index(b'description = """\n')
        block_end = original.index(marker) + len(marker)
        description = original[block_start:block_end]
        assert original.startswith(b'[package]\n')
        package_end = b"\n[[bin]]\n"
        assert package_end in original
        # One side relocates an unchanged multiline value and changes version.
        # The other changes the old value in place, independently of that move.
        version = b'version = "16.0.0"'
        our_version = b'version = "16.0.1"'
        moved = b"# Keep this rationale with the relocated field.\n" + description
        ours = original.replace(description, b"", 1).replace(package_end, b"\n" + moved + package_end, 1)
        ours = ours.replace(version, our_version, 1)
        theirs = original.replace(marker, b"Support includes the three major desktop platforms.\n" + b'"""\n', 1)
        expected = ours.replace(marker, b"Support includes the three major desktop platforms.\n" + b'"""\n', 1)
        assert tomllib.loads(expected.decode())["package"]["version"] == "16.0.1"
        assert tomllib.loads(expected.decode())["package"]["description"] == tomllib.loads(theirs.decode())["package"]["description"]
    with tempfile.TemporaryDirectory(dir=args.scratch) as temp:
        root = Path(temp)
        native = root / "native"
        stages = {label: root / label for label in ("base", "ours", "theirs")}
        for name, value in (("base", original), ("ours", ours), ("theirs", theirs)):
            stages[name].write_bytes(value)
        git_merge = subprocess.run(["git", "merge-file", "-p", stages["ours"],
                                    stages["base"], stages["theirs"]],
                                   capture_output=True, check=False)
        assert git_merge.returncode > 0 and b"<<<<<<<" in git_merge.stdout

        def r(at, *command, accepted=True):
            result = subprocess.run([binary, "--at", at, "--json", *command],
                                    capture_output=True, check=False, timeout=240)
            if (result.returncode == 0) != accepted:
                raise RuntimeError((command, result.stderr.decode(errors="replace")))
            if accepted:
                return json.loads(result.stdout)
            return result.stderr.decode(errors="replace")

        r(root, "git", "import", git, "--from-commit", pin, "--into", native,
          "--checkout", "--checkout-safe-links")
        base = r(native, "show", "@")["id"]
        path = native / "Cargo.toml"
        assert path.read_bytes() == original
        r(native, "branch", "incoming")
        path.write_bytes(ours)
        r(native, "add", "Cargo.toml")
        ours_id = r(native, "commit", "-m", "Move a TOML field and revise its neighbor",
                    "--author-name", "Fixture", "--author-email", "fixture@example.test")["commit"]
        r(native, "switch", "incoming")
        path.write_bytes(theirs)
        r(native, "add", "Cargo.toml")
        theirs_id = r(native, "commit", "-m", "Change an independent TOML field",
                      "--author-name", "Fixture", "--author-email", "fixture@example.test")["commit"]
        r(native, "switch", "main")
        proof = r(native, "merge-toml-plan", "Cargo.toml",
                  "--base", f"commit:{base}", "--ours", f"commit:{ours_id}", "--theirs", f"commit:{theirs_id}")
        assert not proof["applied"] and proof["plan"]["merged"].encode() == expected
        interrupted = r(native, "merge", "incoming", accepted=False)
        assert "stopped at 1 conflict" in interrupted, interrupted
        pending = r(native, "merge", "--pending")
        assert "Cargo.toml" in json.dumps(pending)
        before = path.read_bytes()
        r(native, "merge", "--resolve-toml", "Cargo.toml", "--message", "not valid here", accepted=False)
        r(native, "merge", "--resolve-toml", "Cargo.toml")
        assert path.read_bytes() == before
        r(native, "merge", "--continue", "--message", "Use exact TOML value resolution",
          "--author-name", "Fixture", "--author-email", "fixture@example.test")
        assert path.read_bytes() == expected
        r(native, "verify", "--deep")
        print(json.dumps({
            "input": "ripgrep Cargo.toml",
            "input_git_commit": pin,
            "path": "Cargo.toml",
            "named_array_rows": args.named_tables,
            "merge_result_sha256": sha256(expected).hexdigest(),
            "git_text_merge_reported_conflict": True,
            "native_pending_text_conflict_resolved_by_exact_value_plan": True,
            "preserved_exact_reordered_layout_comment_and_unrelated_values": True,
            "no_worktree_edit_while_being_reviewed": True,
            "deep_native_verification": "pass",
            "prior_art": [
                "https://pl.cs.uni-tuebingen.de/publications/apel11semistructured/",
                "https://docs.rs/toml_edit/0.22.27/toml_edit/",
            ],
        }, sort_keys=True))


if __name__ == "__main__":
    main()
