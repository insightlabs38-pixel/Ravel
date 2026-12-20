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


def run(*args, cwd=None, env=None):
    return subprocess.run(args, cwd=cwd, env=env, stdout=subprocess.PIPE,
                          check=True, text=True, encoding="utf-8").stdout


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
    paths = []
    result = subprocess.run(cmd, cwd=source, env=env, stdout=subprocess.PIPE,
                            text=True, encoding="utf-8")
    output = result.stdout
    for line in output.splitlines():
        row = json.loads(line)
        if row.get("reason") == "compiler-message":
            sys.stderr.write(row.get("message", {}).get("rendered") or "")
        if row.get("reason") == "compiler-artifact" and row.get("executable"):
            paths.append(Path(row["executable"]))
    result.check_returncode()
    if len(paths) != 1:
        raise ValueError("Cargo did not report exactly one native Ravel executable")
    return paths[0]


def verify_binary(binary, revision, features, scratch, target):
    def cli(*args):
        return run(str(binary), *args, cwd=scratch)

    info = json.loads(cli("--json", "build-info"))
    if (info.get("schema"), info.get("revision"), info.get("features")) != (1, revision, features):
        raise ValueError("unpacked binary does not have the exact requested revision/profile")
    arch, _, target_os, *_ = target.split("-")
    os_name = "macos" if target_os == "darwin" else target_os
    if (info.get("arch"), info.get("os")) != (arch, os_name):
        raise ValueError(
            f"unpacked binary is not the recorded target {target}: {info.get('arch')}/{info.get('os')}"
        )

    if "s3" in features:
        cli("remote", "s3", "--help")
    if "backend" in features:
        cli("backend", "--help")
    if "signing" in features:
        cli("signature", "--help")
    cli("completion", "powershell")

    origin = scratch / "native repo"
    origin.mkdir()
    cli("--at", origin, "init")
    path = origin / "note.txt"
    path.write_bytes(b"original\n")
    author = ["--author-name", "Fixture", "--author-email", "fixture@example.test"]
    cli("--at", origin, "add", "note.txt")
    cli("--at", origin, "commit", *author, "-m", "First version")
    cli("--at", origin, "branch", "older")
    path.write_bytes(b"new exact bytes\n")
    cli("--at", origin, "add", "note.txt")
    diff = json.loads(cli("--json", "--at", origin, "diff", "--staged", "--path", "note.txt"))
    if len(diff["paths"]) != 1 or diff["paths"][0]["path"] != "note.txt":
        raise ValueError("unpacked binary did not produce the selected staged diff")
    cli("--at", origin, "commit", *author, "-m", "Second version")
    cli("--at", origin, "switch", "older")
    if path.read_bytes() != b"original\n":
        raise ValueError("unpacked binary did not restore the older bytes")
    cli("--at", origin, "switch", "main")
    remote = scratch / "local remote"
    receiver = scratch / "fresh clone"
    cli("remote", "init", remote)
    cli("--at", origin, "remote", "push", remote)
    cli("remote", "clone", remote, "--into", receiver)
    cli("--at", receiver, "verify", "--deep")
    if path.read_bytes() != b"new exact bytes\n" or (receiver / "note.txt").read_bytes() != path.read_bytes():
        raise ValueError("unpacked binary did not restore the exact native revision")
    verify_project(binary, scratch, origin)

def verify_project(binary, scratch, program):
    def cli(at, *args):
        return json.loads(run(str(binary), "--json", "--at", at, *args, cwd=scratch))

    project, helper = (scratch / name for name in ("portable project", "portable helper"))
    project.mkdir()
    helper.mkdir()
    cli(helper, "init")
    config_file = helper / "support.txt"
    config_file.write_bytes(b"portable independent file\n")
    cli(helper, "add", "support.txt")
    cli(helper, "commit", "--author-name", "Fixture", "--author-email", "fixture@example.test",
        "-m", "Independent repository")
    cli(project, "project", "init", "portable-proof")
    for name, source in (("program", program), ("support", helper)):
        cli(project, "project", "component", "add", name, "--repo", source, "--mount", name)
    first = cli(project, "project", "snapshot", "create")["snapshot"]["id"]
    opened = cli(project, "project", "workspace", "provision", "before", "--from", first,
                 "--into", scratch / "writable one")["workspace"]
    dirty = Path(opened["components"]["program"]) / "note.txt"
    dirty.write_bytes(b"local independent edit\n")
    shown = cli(project, "project", "manifest")
    toml = run(str(binary), "--at", project, "project", "manifest", cwd=scratch)
    before_mount = 'mount = "support"'
    if toml.count(before_mount) != 1:
        raise ValueError("portable fixture cannot locate its support mount")
    desired = scratch / "new layout.toml"
    desired.write_text(toml.replace(before_mount, 'mount = "settings"'), encoding="utf-8")
    cli(project, "project", "apply", desired, "--expect", shown["manifest_id"])
    later = cli(project, "project", "snapshot", "create", "--expect", first)["snapshot"]["id"]
    cli(project, "project", "workspace", "create", "after", "--from", later)
    report = cli(project, "project", "workspace", "compare", "before", "after")["workspace_diff"]
    if (report["pins"] or report["from"]["snapshot"] != first or report["to"]["snapshot"] != later
            or [r["fields"] for r in report["manifest_change"]["components"]] != [["mount"]]
            or [row["path"] for row in report["files"]["paths"]] != ["settings/support.txt"]):
        raise ValueError("unpacked binary lost independent pins or a mounted native diff")
    archive = scratch / "portable review fixture.ravel"
    cli(project, "project", "bundle", later, "--compact", "--into", archive)
    program.rename(scratch / "native repo offline")
    helper.rename(scratch / "portable helper offline")
    layout = cli(project, "project", "workspace", "compare", "before", "after", "--layout-only")["workspace_diff"]
    if (layout["files"] is not None or layout["manifest_change"] != report["manifest_change"]
            or dirty.read_bytes() != b"local independent edit\n"):
        raise ValueError("offline layout comparison changed checkout state")
    restored = scratch / "portable restore"
    cli(scratch, "project", "restore", archive, "--into", restored)
    proof = cli(restored, "project", "doctor", later, "--deep")["verification"]
    if proof["snapshot"] != later or proof["repositories"] != 2:
        raise ValueError("unpacked binary did not restore the exact two-owner Snapshot")
    print(json.dumps({"portable_project_proof": "two_owner_snapshot_and_read_only_workspace",
                      "offline_mount": "settings", "unchanged_pins": True, "revision_snapshot": later},
                     sort_keys=True))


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
        subprocess.run(["git", "archive", "--format=zip", "-o", str(archive), revision],
                       cwd=root, check=True)
        unpack_source(archive, source)
        features = package_features(profile, target, (source / "Cargo.toml").read_text(encoding="utf-8"))
        binary = build(source, revision, epoch, profile == "full", target)
        executable = "ravel.exe" if os.name == "nt" else "ravel"
        shutil.copyfile(binary, content / executable)
        (content / "QUICKSTART.txt").write_bytes(
            b"Put the Ravel executable on your PATH or run it from this directory.\n"
            b"Use ravel --help, and ravel --json build-info to check this build.\n"
            b"The manifest lists compiled features, not installed runtime providers.\n"
        )
        files = {name: digest(content / name) for name in [executable, "QUICKSTART.txt"]}
        manifest = {"schema": 1, "package": "native-zip-v1", "revision": revision,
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
        verify_binary(unpacked / executable, revision, features, proof, target)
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
