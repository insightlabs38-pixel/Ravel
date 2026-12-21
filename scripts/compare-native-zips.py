#!/usr/bin/env python3
"""Verify two native ZIP manifests and compare exact archive bytes."""
import argparse
import filecmp
import hashlib
import json
import struct
from pathlib import Path
import zipfile

MAX_ARCHIVE = 128 << 20
MAX_MANIFEST = 16 << 10


def pe_timestamp(archive: zipfile.ZipFile, entry: zipfile.ZipInfo) -> int | None:
    with archive.open(entry) as handle:
        dos = handle.read(64)
        if len(dos) != 64 or dos[:2] != b"MZ":
            return None
        offset = struct.unpack_from("<I", dos, 60)[0]
        if not 64 <= offset <= 1 << 20 or offset + 12 > entry.file_size:
            return None
        handle.seek(offset)
        coff = handle.read(12)
    return struct.unpack_from("<I", coff, 8)[0] if len(coff) == 12 and coff[:4] == b"PE\0\0" else None


def describe(path: Path) -> dict:
    if not path.is_file() or path.stat().st_size > MAX_ARCHIVE:
        raise ValueError("expected an ordinary native ZIP within 128 MiB")
    with path.open("rb") as handle:
        archive_hash = hashlib.file_digest(handle, "sha256").hexdigest()
    with zipfile.ZipFile(path) as archive:
        entries = archive.infolist()
        table = {item.filename: item for item in entries}
        prefix = "ravel/"
        manifest_entry = table.get(prefix + "manifest.json")
        if (len(entries) != len(table) or manifest_entry is None
                or manifest_entry.file_size > MAX_MANIFEST):
            raise ValueError("unexpected native ZIP contents")
        with archive.open(manifest_entry) as handle:
            manifest = json.loads(handle.read(MAX_MANIFEST + 1))
        if not isinstance(manifest, dict):
            raise ValueError("native ZIP manifest must be a JSON object")
        files = manifest.get("files", {})
        schema = manifest.get("schema")
        version = manifest.get("version")
        if schema == 1:
            expected = {"QUICKSTART.txt"}
        elif schema == 2 and version and manifest.get("cli_version") == "ravel " + version:
            expected = {"QUICKSTART.md", "LICENSE", "THIRD_PARTY_NOTICES.txt", "portable_demo.py", "build-info.json"}
        else:
            raise ValueError("unexpected native ZIP version or schema")
        if (manifest.get("package") != "native-zip-v1"
                or not isinstance(files, dict)
                or set(files) not in (expected | {"ravel"}, expected | {"ravel.exe"})
                or set(table) != {prefix + item for item in (*files, "manifest.json")}):
            raise ValueError("unexpected native ZIP manifest")
        observed = {}
        pe = None
        for name, expected in files.items():
            if not isinstance(expected, dict):
                raise ValueError(f"invalid manifest entry: {name}")
            entry = table[prefix + name]
            if entry.file_size > MAX_ARCHIVE or entry.file_size != expected.get("bytes"):
                raise ValueError(f"invalid size for manifest entry: {name}")
            with archive.open(entry) as handle:
                digest = hashlib.file_digest(handle, "sha256").hexdigest()
            if digest != expected.get("sha256"):
                raise ValueError(f"invalid digest for manifest entry: {name}")
            observed[name] = digest
            if name == "ravel.exe":
                pe = pe_timestamp(archive, entry)
    return {
        "revision": manifest["revision"],
        "version": version,
        "target": manifest["target"],
        "profile": manifest["profile"],
        "compiler": manifest["compiler"],
        "features": manifest["features"],
        "archive_sha256": archive_hash,
        "archive_bytes": path.stat().st_size,
        "members": observed,
        "pe_coff_timestamp": pe,
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("first", type=Path)
    parser.add_argument("second", type=Path)
    args = parser.parse_args()
    try:
        a, b = describe(args.first), describe(args.second)
        keys = ("revision", "version", "target", "profile", "compiler", "features")
        if any(a[k] != b[k] for k in keys):
            raise ValueError("archives have different revisions, platforms, toolchains or profiles")
        output = {
            **{k: a[k] for k in keys},
            "identical": (
                (a["archive_sha256"], a["archive_bytes"]) == (b["archive_sha256"], b["archive_bytes"])
                and filecmp.cmp(args.first, args.second, shallow=False)
            ),
            "archive_sha256": [a["archive_sha256"], b["archive_sha256"]],
            "archive_bytes": [a["archive_bytes"], b["archive_bytes"]],
            "different_payload_members": sorted(k for k, v in a["members"].items() if b["members"].get(k) != v),
        }
        if any(v["pe_coff_timestamp"] is not None for v in (a, b)):
            output["pe_coff_timestamps"] = [a["pe_coff_timestamp"], b["pe_coff_timestamp"]]
        print(json.dumps(output, sort_keys=True))
        if not output["identical"]:
            parser.exit(1, "native ZIPs are not byte-identical\n")
    except (KeyError, OSError, RuntimeError, ValueError, zipfile.BadZipFile) as exc:
        parser.exit(2, f"invalid native ZIP comparison: {exc}\n")
