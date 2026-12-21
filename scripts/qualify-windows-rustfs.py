#!/usr/bin/env python3
"""Native Windows loopback qualification against the pinned RustFS release."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import secrets
import shutil
import socket
import stat
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
import zipfile


RELEASE = "1.1.0"
ARCHIVE_SHA = "4252b25f06682cd08de9b4a97ed5aed95dad3fa0c8cb0cf46b7f08a7276ac664"
ASSET = f"https://github.com/rustfs/rustfs/releases/download/{RELEASE}/rustfs-windows-x86_64-v{RELEASE}.zip"
MAX_DOWNLOAD = 300 << 20
MAX_EXECUTABLE = 1 << 30
CASES = (
    "actual_endpoint_round_trips_and_proves_conditional_ref_updates",
    "segmented_standalone_blob_transfers_only_one_edited_part_on_real_provider",
    "actual_provider_preserves_ref_page_scope_and_cli_continuation",
    "project_bank_exceeds_archive_cap_and_updates_only_changed_objects_on_real_provider",
    "wide_prefix_streams_a_blob_above_legacy_size_without_repeating_payload",
)
PIN_BACKUP_CASE = "artifacts::pin_archive::provider_tests::exact_pin_pack_roundtrip_against_real_rustfs"
BUCKET = "ravel-fixture"


def copy_limited(source, destination, maximum, digest=None):
    total = 0
    while block := source.read(1 << 20):
        total += len(block)
        if total > maximum:
            raise ValueError("provider asset exceeds the expected byte budget")
        if digest:
            digest.update(block)
        destination.write(block)
    return total


def provider_binary(root):
    archive = root / "rustfs.zip"
    binary = root / "rustfs.exe"
    digest = hashlib.sha256()
    with urllib.request.urlopen(ASSET, timeout=45) as source, archive.open("xb") as out:
        copy_limited(source, out, MAX_DOWNLOAD, digest)
    if digest.hexdigest() != ARCHIVE_SHA:
        raise ValueError("RustFS release asset checksum mismatch")
    with zipfile.ZipFile(archive) as zipped:
        executables = [
            item for item in zipped.infolist()
            if item.filename.rsplit("/", 1)[-1] == "rustfs.exe"
        ]
        if len(executables) != 1:
            raise ValueError("expected exactly one pinned RustFS executable")
        item = executables[0]
        kind = stat.S_IFMT(item.external_attr >> 16)
        if kind not in (0, stat.S_IFREG) or not 0 < item.file_size <= MAX_EXECUTABLE:
            raise ValueError("unexpected RustFS executable entry")
        with zipped.open(item) as source, binary.open("xb") as out:
            if copy_limited(source, out, item.file_size) != item.file_size:
                raise ValueError("truncated RustFS executable")
    archive.unlink()
    return binary


def run(root, tests):
    windows = Path(os.environ["SystemRoot"])
    curl = str(windows / "System32" / "curl.exe")
    cargo = shutil.which("cargo.exe")
    if not cargo:
        raise RuntimeError("cargo.exe is not available")
    binary = provider_binary(root)
    data, home = root / "data", root / "home"
    data.mkdir()
    home.mkdir()
    with socket.socket() as reservation:
        reservation.bind(("127.0.0.1", 0))
        address = f"127.0.0.1:{reservation.getsockname()[1]}"
    endpoint = f"http://{address}"
    access, secret = "ravel" + secrets.token_hex(7), secrets.token_hex(24)
    provider_env = dict(
        SystemRoot=str(windows), WINDIR=str(windows), PATH=str(windows / "System32"),
        USERPROFILE=str(home), HOME=str(home), APPDATA=str(home), LOCALAPPDATA=str(home),
        TEMP=str(root), TMP=str(root), RUSTFS_REGION="us-east-1",
        RUSTFS_ACCESS_KEY=access, RUSTFS_SECRET_KEY=secret,
        RUSTFS_CONSOLE_ENABLE="false",
    )
    log = root / "server.log"
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    with log.open("wb") as output:
        proc = subprocess.Popen(
            [binary, "server", "--address", address, data],
            cwd=root, env=provider_env, stdout=output, stderr=subprocess.STDOUT,
        )
        try:
            deadline = time.monotonic() + 30
            while time.monotonic() < deadline:
                if proc.poll() is not None:
                    raise RuntimeError("RustFS exited before health admission")
                try:
                    with opener.open(endpoint + "/health", timeout=1) as reply:
                        if reply.status == 200 and proc.poll() is None:
                            break
                except (OSError, urllib.error.URLError):
                    pass
                time.sleep(0.25)
            else:
                raise TimeoutError("RustFS loopback health check timed out")
            subprocess.run(
                [curl, "--disable", "--noproxy", "*", "-fsS", "--max-time", "10",
                 "--aws-sigv4", "aws:amz:us-east-1:s3", "--user", f"{access}:{secret}",
                 "-X", "PUT", f"{endpoint}/{BUCKET}"],
                check=True,
            )
            env = {k: v for k, v in os.environ.items()
                   if not k.upper().startswith(("AWS_", "RAVEL_S3_"))
                   and not k.upper().endswith("_PROXY")}
            env.update(AWS_ACCESS_KEY_ID=access, AWS_SECRET_ACCESS_KEY=secret,
                       RAVEL_S3_TEST_ENDPOINT=endpoint, RAVEL_S3_TEST_BUCKET=BUCKET,
                       TEMP=str(root), TMP=str(root), NO_PROXY="127.0.0.1")
            for test in tests:
                subprocess.run(
                    [cargo, "+1.85.1", "test", "--locked", "--features", "s3",
                     "--test", "s3_provider", test, "--", "--ignored", "--exact", "--nocapture"],
                    check=True, timeout=480, env=env,
                )
            subprocess.run(
                [cargo, "+1.85.1", "test", "--locked", "--features", "s3,windows-host",
                 "--lib", PIN_BACKUP_CASE, "--", "--ignored", "--exact", "--nocapture"],
                check=True, timeout=480, env=env,
            )
        except (OSError, RuntimeError, subprocess.SubprocessError):
            with log.open("rb") as diagnostics:
                diagnostics.seek(max(0, log.stat().st_size - 8192))
                tail = diagnostics.read().decode(errors="replace")
                print(tail.replace(access, "<fixture access>").replace(secret, "<fixture secret>"),
                      file=sys.stderr)
            raise RuntimeError("Windows loopback provider qualification failed") from None
        finally:
            if proc.poll() is None:
                proc.kill()
            proc.wait(timeout=10)
    print(json.dumps({"provider": f"RustFS {RELEASE}", "platform": "windows-x86_64",
                      "archive_sha256": ARCHIVE_SHA, "tests": (*tests, PIN_BACKUP_CASE)}, sort_keys=True))


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--plan", action="store_true", help="display scope without IO or provider startup")
    args = ap.parse_args()
    if args.plan:
        print(json.dumps({"asset": ASSET, "archive_sha256": ARCHIVE_SHA,
                          "loopback_only": True, "tests": (*CASES, PIN_BACKUP_CASE)}, sort_keys=True))
    else:
        if sys.platform != "win32":
            ap.error("a native Windows x86-64 runner is required")
        with tempfile.TemporaryDirectory(prefix="ravel-rustfs-") as scratch:
            run(Path(scratch), CASES)


if __name__ == "__main__":
    main()
