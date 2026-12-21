#!/usr/bin/env python3
"""Verify exact large loose Git migration with no Git executable on Ravel's PATH."""
import argparse
from hashlib import file_digest
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ravel", type=Path)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("qoi_git", type=Path)
    parser.add_argument("large_file", type=Path)
    parser.add_argument("scratch", type=Path)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--packed", action="store_true", help="exercise a base Blob stored in a Git pack")
    mode.add_argument("--offset-delta", action="store_true",
                      help="exercise Git's same-pack deltas between real compiler-binary revisions")
    mode.add_argument("--reference-delta", action="store_true",
                      help="exercise object-name deltas entirely inside a checked Git pack")
    args = parser.parse_args()
    delta = args.offset_delta or args.reference_delta
    candidate, old, qoi, real = (p.resolve(strict=True) for p in (
        args.ravel, args.baseline, args.qoi_git, args.large_file))
    assert real.stat().st_size > 128 << 20
    def digest(path):
        with path.open("rb") as data:
            return file_digest(data, "sha256").hexdigest()
    def run(command, cwd, env=None, ok=True):
        result = subprocess.run(command, cwd=cwd, env=env, capture_output=True,
                                check=False, timeout=360)
        if (result.returncode == 0) != ok:
            raise RuntimeError((command, result.stderr.decode(errors="replace")))
        return result
    env = {**os.environ, "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull,
           "GIT_ALLOW_PROTOCOL": "", "GIT_NO_LAZY_FETCH": "1", "GIT_TERMINAL_PROMPT": "0"}
    disabled_git = {**env, "PATH": ""}
    pin = "ffb2d2cb74a1de60819b21b939f7209aa53e91c1"
    with tempfile.TemporaryDirectory(dir=args.scratch) as directory:
        root = Path(directory)
        source = root / "source"
        run(["git", "-c", "protocol.file.allow=always", "clone", "--no-local",
             "--no-tags", qoi.resolve(), source], root, {**env, "GIT_ALLOW_PROTOCOL": "file"})
        def git(*command, at=source):
            return run(["git", *command], at, env).stdout
        git("checkout", "--detach", pin)
        git("switch", "-c", "loose-fixture")
        git("config", "gc.auto", "0")
        payload = source / "real-rust-toolchain.bin"
        shutil.copyfile(real, payload)
        git("add", payload.name)
        git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
            "-c", "commit.gpgSign=false", "commit", "-m", "Add one real toolchain binary")
        first_blob = git("rev-parse", f"HEAD:{payload.name}").strip().decode()
        if delta:
            with payload.open("r+b") as changed:
                changed.seek(payload.stat().st_size // 2)
                byte = changed.read(1)[0]
                changed.seek(payload.stat().st_size // 2)
                changed.write(bytes([byte ^ 0x15]))
            git("add", payload.name)
            git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
                "-c", "commit.gpgSign=false", "commit", "-m", "Edit one byte in the recorded compiler fixture")
        tip = git("rev-parse", "HEAD").strip().decode()
        blob = git("rev-parse", f"HEAD:{payload.name}").strip().decode()
        loose = source / ".git/objects" / blob[:2] / blob[2:]
        assert loose.is_file()
        actual_length = payload.stat().st_size
        final_payload_sha256 = digest(payload)
        encoded_length = loose.stat().st_size
        observed_delta_rows = []
        if args.packed:
            git("-c", "pack.window=0", "-c", "pack.depth=0", "gc", "--prune=now")
            assert not loose.exists()
        if delta:
            git("-c", "core.bigFileThreshold=1g", "-c", f"repack.useDeltaBaseOffset={str(args.offset_delta).lower()}",
                "repack", "-a", "-d", "-f", "--window=10", "--depth=10")
            git("prune-packed")
            for index in (source / ".git/objects/pack").glob("*.idx"):
                body = git("verify-pack", "-v", str(index)).decode()
                for line in body.splitlines():
                    record = line.split()
                    if record and record[0] in (first_blob, blob) and len(record) == 7:
                        with index.with_suffix(".pack").open("rb") as packed:
                            packed.seek(int(record[4]))
                            kind = (packed.read(1)[0] >> 4) & 7
                        assert kind == (6 if args.offset_delta else 7), (record, kind)
                        observed_delta_rows.append(record)
            assert observed_delta_rows and not loose.exists(), "fixture must contain a genuine packed Blob delta"
        result = run([old, "--json", "git", "import", source, "--branch", "loose-fixture",
                      "--into", root / "old-refused"], root, disabled_git, ok=False)
        assert not (root / "old-refused").exists()
        assert (b"--large-blob-budget" if args.packed or delta else b"size bound") in result.stderr

        # No shell or external Git on PATH for the complete native cycle.
        native = root / "native"
        import_command = [candidate, "--json", "git", "import", source, "--branch",
                          "loose-fixture", "--into", native, "--checkout"]
        measurement = root / "import.time"
        if sys.platform == "linux" and Path("/usr/bin/time").is_file():
            import_command = ["/usr/bin/time", "-o", measurement, "-f", "%M %e", *import_command]
        imported = json.loads(run(import_command, root, disabled_git).stdout)
        physical = None
        if measurement.exists():
            rss, seconds = measurement.read_text().split()
            physical = {"peak_rss_kib": int(rss), "elapsed_seconds": float(seconds),
                        "tool": "GNU time, native import plus fresh checkout"}
        assert imported["import"]["worktree_materialized"]
        source.rename(root / "original-offline")
        verified = json.loads(run([candidate, "--json", "verify", "--deep"],
                                  native, disabled_git).stdout)["verification"]
        assert digest(native / payload.name) == final_payload_sha256
        returned = root / "returned.git"
        run([candidate, "git", "export", "--into", returned], native, disabled_git)
        assert git("rev-parse", "HEAD", at=returned).strip().decode() == tip
        assert git("rev-parse", f"HEAD:{payload.name}", at=returned).strip().decode() == blob
        assert git("rev-list", "--count", "HEAD", at=returned) == git("rev-list", "--count", tip, at=root/"original-offline")
        git("fsck", "--full", "--strict", at=returned)
        print(json.dumps({
            "real_source_history": "QOI",
            "pinned_base": pin,
            "exact_git_tip": tip,
            "exact_git_blob": blob,
            "loose_equivalent_encoded_bytes": encoded_length,
            "source_blob_representation": ("offset_delta_pack" if args.offset_delta
                                           else "reference_delta_pack" if args.reference_delta
                                           else "nondelta_pack" if args.packed else "loose"),
            "source_delta_rows": observed_delta_rows,
            "final_payload_sha256": final_payload_sha256,
            "checked_blob_bytes": actual_length,
            "toolchain_file_sha256": digest(real),
            "measured_native_import": physical,
            "candidate_binary_sha256": digest(candidate),
            "baseline_binary_sha256": digest(old),
            "baseline_default_refused": True,
            "no_external_git_executable_on_ravel_path": True,
            "source_unavailable_during_native_verify_and_reverse": True,
            "native_objects": verified["objects"],
            "exact_git_strict_fsck": "pass",
            "format_reference": ("https://git-scm.com/docs/gitformat-pack" if args.packed or delta
                                 else "https://git-scm.com/docs/gitformat-loose"),
        }, sort_keys=True))


if __name__ == "__main__":
    main()
