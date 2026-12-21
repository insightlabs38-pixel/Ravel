#!/usr/bin/env python3
"""Stage deterministic license notices and the portable demo for a binary."""
import argparse
from collections import defaultdict
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tomllib

NOTICE_NAMES = ("license", "licence", "notice", "copyright", "copying", "unlicense", "authors")
NOTICE_DIRS = {"license", "licenses", "licences", "legal", "notices"}
APACHE_SHA256 = "cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30"
NATIVE_LICENSES = {
    "rust-1.85.1-COPYRIGHT.txt": "Rust toolchain distribution copyright and notices",
    "rust-1.85.1-LICENSE-APACHE.txt": "Rust toolchain Apache license",
    "rust-1.85.1-LICENSE-MIT.txt": "Rust toolchain MIT license",
    "musl-1.2.3-COPYRIGHT.txt": "musl libc bundled with Rust 1.85.1 for x86_64 Linux musl",
    "llvm-libunwind-7e8c93c87c611f21d9bd95100563392f4c18bfe7-LICENSE.txt": "libunwind in the pinned Linux musl toolchain",
}


def version_from_source(source):
    package = tomllib.loads((source / "Cargo.toml").read_text(encoding="utf-8"))["package"]
    lock = tomllib.loads((source / "Cargo.lock").read_text(encoding="utf-8"))
    version = package["version"]
    if not re.fullmatch(r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(?:-[a-z0-9][a-z0-9.-]*)?", version):
        raise ValueError("Ravel Cargo version is not a literal release version")
    if [(p["name"], p["version"]) for p in lock["package"] if p["name"] == "ravel" and "source" not in p] != [("ravel", version)]:
        raise ValueError("Ravel Cargo.lock does not match the package version")
    requested = os.environ.get("RELEASE_VERSION")
    if requested and requested != "v" + version:
        raise ValueError("requested release version does not match exact source")
    license_path = source / "LICENSE"
    if package.get("license") != "Apache-2.0" or not license_path.is_file():
        raise ValueError("release source does not provide the declared Apache-2.0 license")
    if file_digest(license_path)["sha256"] != APACHE_SHA256:
        raise ValueError("release source does not preserve the unmodified Apache-2.0 text")
    return version


def file_digest(path):
    with path.open("rb") as stream:
        digest = hashlib.file_digest(stream, "sha256").hexdigest()
    return {"bytes": path.stat().st_size, "sha256": digest}


def cargo_artifacts(log):
    binary_paths = set()
    package_ids = set()
    for line in log:
        row = json.loads(line)
        if row.get("reason") == "compiler-message" and row["message"].get("rendered"):
            print(row["message"]["rendered"], end="", file=sys.stderr)
        if row.get("reason") == "compiler-artifact":
            package_ids.add(row["package_id"])
            if row.get("executable") and row["target"].get("name") == "ravel":
                binary_paths.add(Path(row["executable"]))
    if len(binary_paths) != 1:
        raise ValueError("Cargo did not report exactly one native Ravel executable")
    return binary_paths.pop(), package_ids


def candidates(package):
    root = Path(package["manifest_path"]).parent.resolve(strict=True)
    if package.get("license_file"):
        required = (root / package["license_file"]).resolve(strict=True)
        if not required.is_relative_to(root) or not required.is_file():
            raise ValueError(f"unsafe declared license file in {package['name']}")
        found = {required}
    else:
        found = set()
    for item in root.rglob("*"):
        name = item.name.casefold()
        rel = item.relative_to(root)
        constituent = re.split(r"[._-]", name, maxsplit=1)[0]
        in_notice_dir = bool(set(p.casefold() for p in rel.parts[:-1]) & NOTICE_DIRS)
        if (constituent in NOTICE_NAMES or in_notice_dir) and item.is_file():
            resolved = item.resolve(strict=True)
            if not resolved.is_relative_to(root):
                raise ValueError(f"notice leaves the Cargo package: {package['name']}/{rel}")
            found.add(resolved)
    return [(p.relative_to(root).as_posix(), p.read_bytes()) for p in sorted(found)]


def catalog(source, target, profile, used, static):
    args = ["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", target]
    if profile == "full":
        args.append("--all-features")
    data = json.loads(subprocess.check_output(args, cwd=source, encoding="utf-8", timeout=180))
    package_map = {p["id"]: p for p in data["packages"]}
    if missing := used - package_map.keys():
        raise ValueError(f"compiled Cargo artifacts are missing from locked metadata: {sorted(missing)}")

    body_by_hash = {}
    names_by_hash = defaultdict(list)
    lines = ["Ravel third-party licenses and attribution notices",
             "",
             "This inventory follows Cargo's reported build artifacts, including build-time crates.",
             "The Rust toolchain and applicable statically linked native software are listed separately.",
             "License expressions are copied from the locked package manifests.",
             "Unmodified upstream notice bodies follow the inventory; identical text is stored once.",
             ""]

    def add(label, body):
        if not body.strip():
            return None
        digest = hashlib.sha256(body).hexdigest()
        body_by_hash[digest] = body
        names_by_hash[digest].append(label)
        return digest

    for ident in sorted(used, key=lambda i: (package_map[i]["name"], package_map[i]["version"], i)):
        package = package_map[ident]
        if ident in data["workspace_members"]:
            continue
        name = f"{package['name']} {package['version']}"
        lines += [name, f"  declared license: {package['license'] or package['license_file']}"]
        if package.get("repository"):
            lines.append(f"  upstream: {package['repository']}")
        records = [(n, add(f"{name} / {n}", b)) for n, b in candidates(package)]
        records = [(n, h) for n, h in records if h]
        if not records:
            raise ValueError(f"no original licensing text found for compiled {name}")
        lines.extend(f"  {n} [sha256:{h}]" for n, h in records)
        lines.append("")

    lines.extend(["Pinned toolchain and native software notices", ""])
    for file, title in sorted(NATIVE_LICENSES.items()):
        if not static and not file.startswith("rust-"):
            continue
        text = (source / "packaging" / "notices" / file).read_bytes()
        digest = add(title, text)
        if not digest:
            raise ValueError(f"empty upstream runtime notice for {title}")
        lines.append(f"  {title} [sha256:{digest}]")
    lines.append("")
    payload = bytearray("\n".join(lines).encode("utf-8"))
    for hash_id in sorted(body_by_hash):
        payload.extend(f"\n----- Original notice sha256:{hash_id} -----\n".encode())
        payload.extend(("\n".join(sorted(names_by_hash[hash_id])) + "\n\n").encode("utf-8"))
        payload.extend(body_by_hash[hash_id])
        payload.extend(b"\n")
    return bytes(payload)


def stage(source, into, target, profile, used, static=False):
    version = version_from_source(source)
    shutil.copyfile(source / "LICENSE", into / "LICENSE")
    shutil.copyfile(source / "scripts" / "portable_demo.py", into / "portable_demo.py")
    (into / "THIRD_PARTY_NOTICES.txt").write_bytes(catalog(source, target, profile, used, static))
    return version


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("source", type=Path)
    p.add_argument("payload", type=Path)
    p.add_argument("--target", required=True)
    p.add_argument("--profile", choices=["core", "full"], required=True)
    p.add_argument("--build-log", type=Path, required=True)
    p.add_argument("--static-musl", action="store_true")
    a = p.parse_args()
    with a.build_log.open(encoding="utf-8") as log:
        binary, used = cargo_artifacts(log)
    version = stage(a.source, a.payload, a.target, a.profile, used, a.static_musl)
    print(json.dumps({"binary": str(binary), "version": version}, sort_keys=True))


if __name__ == "__main__":
    main()
