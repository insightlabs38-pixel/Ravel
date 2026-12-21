#!/usr/bin/env python3
"""Build and privately qualify a native core/full ZIP from one Git commit."""
import argparse
import datetime
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import shutil
import stat
import subprocess
import sys
import tempfile
import zipfile


from portable_demo import require_build_identity, run
from package_assets import cargo_artifacts, stage, version_from_source


def digest(path):
    h = hashlib.sha256()
    with path.open("rb") as source:
        for chunk in iter(lambda: source.read(1 << 20), b""):
            h.update(chunk)
    return {"bytes": path.stat().st_size, "sha256": h.hexdigest()}


def unpack_source(archive, target):
    with zipfile.ZipFile(archive) as z:
        seen = set()
        for item in z.infolist():
            path = PurePosixPath(item.filename)
            key = path.as_posix().casefold()
            if (path.is_absolute() or not path.parts or ".." in path.parts or "\\" in item.filename
                    or ":" in item.filename or stat.S_ISLNK(item.external_attr >> 16)
                    or any(part.endswith((" ", ".")) for part in path.parts) or key in seen):
                raise ValueError(f"unsupported Git archive path: {item.filename}")
            seen.add(key)
        z.extractall(target)


# Inject source remaps through a native wrapper, after Cargo chooses its crate
# metadata. Varying absolute build roots need not enter Cargo's own crate hash.
RUSTC_PATH_WRAPPER = r"""
use std::{env, ffi::OsString, process::{self, Command}};
fn main() {
    let mut arguments = env::args_os().skip(1);
    let compiler = arguments.next().expect("Cargo did not provide a compiler");
    let args: Vec<_> = arguments.collect();
    let mut command = Command::new(compiler);
    command.args(&args);
    if cfg!(all(target_os = "windows", target_env = "msvc"))
        && args.windows(2).any(|pair| pair[0] == "--crate-name" && pair[1] == "ravel")
        && args.windows(2).any(|pair| pair[0] == "--crate-type" && pair[1] == "bin")
    {
        // Request a reproducible PE link, not a post-link header rewrite.
        command.arg("-Clink-arg=/Brepro");
    }
    if args.iter().any(|arg| arg == "--crate-name") {
        for (variable, normalized) in [
            ("RAVEL_ZIP_SOURCE", "/ravel/build/source"),
            ("RAVEL_ZIP_TARGET", "/ravel/build/target"),
            ("RAVEL_ZIP_REGISTRY", "/ravel/build/registry"),
        ] {
            let root = env::var_os(variable).expect("missing native package path");
            let mut flag = OsString::from("--remap-path-prefix=");
            flag.push(&root);
            flag.push("=");
            flag.push(normalized);
            command.arg(flag);
            if cfg!(windows) {
                let alternate = root.to_string_lossy().replace('\\', "/");
                if alternate.as_str() != root.to_string_lossy().as_ref() {
                    command.arg(format!("--remap-path-prefix={alternate}={normalized}"));
                }
            }
        }
    }
    let status = command.status().expect("native package compiler launch failed");
    process::exit(status.code().unwrap_or(1));
}
"""


def install_remaps(source, target, env):
    if env.get("RUSTC_WRAPPER") or env.get("RUSTC_WORKSPACE_WRAPPER"):
        raise ValueError("native ZIP qualification needs the package's own compiler wrapper")
    text = source.parent / "portable-remap.rs"
    text.write_text(RUSTC_PATH_WRAPPER, encoding="utf-8")
    executable = source.parent / ("portable-remap.exe" if os.name == "nt" else "portable-remap")
    subprocess.run([env.get("RUSTC", "rustc"), str(text), "--edition=2021", "-O", "-o", str(executable)],
                   env=env, check=True)
    registry = Path(env.get("CARGO_HOME") or Path.home() / ".cargo") / "registry"
    env.update(RUSTC_WRAPPER=str(executable), RUSTC_WORKSPACE_WRAPPER="",
               RAVEL_ZIP_SOURCE=str(source.resolve()), RAVEL_ZIP_TARGET=str(target.resolve()),
               RAVEL_ZIP_REGISTRY=str(registry.resolve()))


def build(source, revision, epoch, full, target_triple):
    env = os.environ.copy()
    if env.get("CARGO_BUILD_TARGET"):
        raise ValueError("native packaging requires CARGO_BUILD_TARGET to be unset")
    cache = Path(env.get("CARGO_TARGET_DIR") or source.parent / "target").absolute()
    target = cache / "ravel-native-zip-v2" / revision
    env["CARGO_TARGET_DIR"] = str(target)
    install_remaps(source, target, env)
    env.update(RAVEL_PACKAGE_REVISION=revision, SOURCE_DATE_EPOCH=str(epoch))
    cmd = ["cargo", "build", "--locked", "--release", "--target", target_triple,
           "--bin", "ravel", "--message-format=json"]
    if full:
        cmd.append("--all-features")
    result = subprocess.run(cmd, cwd=source, env=env, stdout=subprocess.PIPE,
                            text=True, encoding="utf-8")
    if result.returncode:
        for line in result.stdout.splitlines():
            row = json.loads(line)
            if row.get("reason") == "compiler-message":
                sys.stderr.write(row.get("message", {}).get("rendered") or "")
        result.check_returncode()
    return cargo_artifacts(result.stdout.splitlines())


def package_features(profile, target, cargo_toml):
    if profile != "full":
        return []
    features = ["backend", "s3", "signing"]
    declared = {line.partition("=")[0].strip() for line in cargo_toml.splitlines()}
    if "-windows-" in target and "windows-host" in declared:
        features.append("windows-host")
    if target.startswith("x86_64-unknown-linux-") and "linux-static-policy" in declared:
        features.append("linux-static-policy")
    return features


def pack(commit, output, profile, expected_target):
    root = Path(__file__).resolve().parent.parent
    revision = run("git", "rev-parse", "--verify", "--end-of-options", commit + "^{commit}",
                   cwd=root).strip()
    epoch = int(run("git", "show", "--no-patch", "--format=%ct", revision, cwd=root))
    if output.suffix != ".zip" or os.path.lexists(output):
        raise ValueError("destination must be a new .zip file")
    target = next(line.removeprefix("host: ") for line in run("rustc", "-vV").splitlines()
                  if line.startswith("host: "))
    if expected_target is not None and target != expected_target:
        raise ValueError(f"native compiler reports {target}, expected {expected_target}")

    with tempfile.TemporaryDirectory(prefix=".ravel-zip-", dir=output.parent) as temporary:
        temp = Path(temporary)
        source = temp / "source"
        content = temp / "content"
        content.mkdir()
        archive = temp / "source.zip"
        subprocess.run(["git", "-c", "core.autocrlf=false", "-c", "core.eol=lf", "archive", "--format=zip", "-o", str(archive), revision],
                       cwd=root, check=True)
        unpack_source(archive, source)
        features = package_features(profile, target, (source / "Cargo.toml").read_text(encoding="utf-8"))
        version = version_from_source(source)
        binary, used = build(source, revision, epoch, profile == "full", target)
        executable = "ravel.exe" if os.name == "nt" else "ravel"
        shutil.copyfile(binary, content / executable)
        (content / executable).chmod(0o755)
        shutil.copyfile(source / "packaging/PACKAGE_QUICKSTART.md", content / "QUICKSTART.md")
        if stage(source, content, target, profile, used) != version:
            raise ValueError("packaged assets did not match the exact source version")
        installed = content / executable
        built_info = require_build_identity(installed, revision, features, content, target, version)
        built_version = run(str(installed), "--version", cwd=content).strip()
        (content / "build-info.json").write_bytes((json.dumps(built_info, sort_keys=True) + "\n").encode())
        files = {path.name: digest(path) for path in sorted(content.iterdir())}
        manifest = {"schema": 2, "package": "native-zip-v1", "revision": revision, "version": version,
                    "cli_version": built_version,
                    "profile": "release-" + profile, "target": target, "features": features,
                    "compiler": run("rustc", "--version").strip(), "files": files}
        manifest_path = content / "manifest.json"
        manifest_path.write_bytes((json.dumps(manifest, sort_keys=True, indent=2) + "\n").encode())
        stamp = datetime.datetime.fromtimestamp(epoch, datetime.timezone.utc)
        if not 1980 <= stamp.year <= 2107:
            stamp = datetime.datetime(1980, 1, 1, tzinfo=datetime.timezone.utc)
        candidate = temp / "candidate.zip"
        with zipfile.ZipFile(candidate, "w") as z:
            for name in sorted([*files, "manifest.json"]):
                member = zipfile.ZipInfo("ravel/" + name, stamp.timetuple()[:6])
                member.create_system = 3
                member.external_attr = (stat.S_IFREG | (0o755 if name == executable else 0o644)) << 16
                z.writestr(member, (content / name).read_bytes(), zipfile.ZIP_DEFLATED)
        proof = temp / "unpacked"
        with zipfile.ZipFile(candidate) as z:
            z.extractall(proof)
        unpacked = proof / "ravel"
        checked = json.loads((unpacked / "manifest.json").read_text(encoding="utf-8"))
        if checked != manifest or any(digest(unpacked / n) != v for n, v in files.items()):
            raise ValueError("archive did not preserve the recorded manifest and payloads")
        (unpacked / executable).chmod(0o755)
        installed = unpacked / executable
        info = require_build_identity(installed, revision, features, proof, target, version)
        run(str(installed), "completion", "powershell", cwd=proof)
        portable = json.loads(run(sys.executable, str(unpacked / "portable_demo.py"), str(installed), "--json", cwd=proof))
        if info != built_info or portable["binary"] != info or not portable["demo"]["offline_historical_path"]:
            raise ValueError("bundled demo did not verify the requested package and offline Project")
        print(json.dumps(portable, sort_keys=True))
        os.link(candidate, output)  # Same-volume atomic no-replace publication.
    print(json.dumps({"archive": str(output), "revision": revision, "target": target, **digest(output)}, sort_keys=True))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("commit")
    parser.add_argument("archive", type=Path)
    parser.add_argument("profile", nargs="?", choices=["core", "full"], default="core")
    parser.add_argument("--expect-target", help="require this native Rust host target")
    args = parser.parse_args()
    try:
        pack(args.commit, args.archive.absolute(), args.profile, args.expect_target)
    except (ValueError, OSError, subprocess.CalledProcessError) as exc:
        parser.exit(1, f"package failed: {exc}\n")
