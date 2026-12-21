#!/usr/bin/env python3
"""Demonstrate exact native checkout, Project composition and offline restore."""
import argparse
import json
from pathlib import Path
import shutil
import subprocess
import tempfile


def run(*args, cwd=None, env=None):
    return subprocess.run(args, cwd=cwd, env=env, stdout=subprocess.PIPE,
                          check=True, text=True, encoding="utf-8").stdout


def require_build_identity(binary, revision, features, scratch, target, version=None):
    def cli(*args):
        return run(str(binary), *args, cwd=scratch)

    info = json.loads(cli("--json", "build-info"))
    if (info.get("schema"), info.get("revision"), info.get("features")) != (1, revision, features):
        raise ValueError("unpacked binary does not have the exact requested revision/profile")
    if version is not None and (info.get("version") != version or cli("--version").strip() != f"ravel {version}"):
        raise ValueError("unpacked --version or build-info disagrees with the package version")
    arch, _, target_os, *_ = target.split("-")
    os_name = "macos" if target_os == "darwin" else target_os
    if (info.get("arch"), info.get("os")) != (arch, os_name):
        raise ValueError(
            f"unpacked binary is not the recorded target {target}: {info.get('arch')}/{info.get('os')}"
        )

    return info


def exercise(binary, scratch, features, *, check_completion=False):
    def cli(*args):
        return run(str(binary), *args, cwd=scratch)

    if "s3" in features:
        cli("remote", "s3", "--help")
    if "backend" in features:
        cli("backend", "--help")
    if "signing" in features:
        cli("signature", "--help")
    if check_completion:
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
        raise ValueError("binary did not produce the selected staged diff")
    cli("--at", origin, "commit", *author, "-m", "Second version")
    cli("--at", origin, "switch", "older")
    if path.read_bytes() != b"original\n":
        raise ValueError("binary did not restore the older bytes")
    cli("--at", origin, "switch", "main")
    remote = scratch / "local remote"
    receiver = scratch / "fresh clone"
    cli("remote", "init", remote)
    cli("--at", origin, "remote", "push", remote)
    cli("remote", "clone", remote, "--into", receiver)
    cli("--at", receiver, "verify", "--deep")
    if path.read_bytes() != b"new exact bytes\n" or (receiver / "note.txt").read_bytes() != path.read_bytes():
        raise ValueError("binary did not restore the exact native revision")
    return verify_project(binary, scratch, origin)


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
        raise ValueError("binary lost independent pins or a mounted native diff")
    archive = scratch / "portable review fixture.ravel"
    cli(project, "project", "bundle", later, "--compact", "--into", archive)
    named = scratch / "portable named recovery.ravel"
    owner = cli(project, "project", "bundle-refs", "--into", named)["exchange"]["project"]
    program.rename(scratch / "native repo offline")
    helper.rename(scratch / "portable helper offline")
    layout = cli(project, "project", "workspace", "compare", "before", "after", "--layout-only")["workspace_diff"]
    if (layout["files"] is not None or layout["manifest_change"] != report["manifest_change"]
            or dirty.read_bytes() != b"local independent edit\n"):
        raise ValueError("offline layout comparison changed checkout state")
    selected = scratch / "portable recovered path"
    path = cli(scratch, "project", "recover-bundle-paths", named, "--expect-project", owner,
               "--expect-snapshot", first, "--component", "support", "--path", "support.txt",
               "--into", selected)["project_archive_path_export"]
    if (path["full_archive_verified"] or path["selection"]["snapshot"] != first
            or (selected / "support.txt").read_bytes() != b"portable independent file\n"
            or sorted(p.name for p in selected.iterdir()) != ["support.txt"]):
        raise ValueError("portable fixture could not recover the pinned historical file")
    restored = scratch / "portable restore"
    cli(scratch, "project", "restore", archive, "--into", restored)
    proof = cli(restored, "project", "doctor", later, "--deep")["verification"]
    if proof["snapshot"] != later or proof["repositories"] != 2:
        raise ValueError("binary did not restore the exact two-owner Snapshot")
    return {"portable_project_proof": "two_owner_snapshot_and_read_only_workspace",
            "offline_mount": "settings", "unchanged_pins": True,
            "offline_historical_path": first, "revision_snapshot": later}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", nargs="?", default="ravel",
                        help="path to, or command name of, a native Ravel executable")
    parser.add_argument("--json", action="store_true", help="print the exact demonstration receipt")
    args = parser.parse_args()
    try:
        target = Path(args.binary)
        binary = target.resolve(strict=True) if target.is_file() else shutil.which(args.binary)
        if binary is None:
            raise ValueError("Ravel was not found; pass the native executable or add it to PATH")
        with tempfile.TemporaryDirectory(prefix="ravel-demo-") as temp:
            scratch = Path(temp)
            info = json.loads(run(str(binary), "--json", "build-info", cwd=scratch))
            proof = exercise(binary, scratch, info["features"])
        if args.json:
            print(json.dumps({"schema": 1, "binary": info, "demo": proof}, sort_keys=True))
        else:
            print("Switched native branches and deep-verified the standalone clone.")
            print("Moved the support component without changing either committed pin.")
            print("Preserved a dirty edit, recovered one historical file, and deep-verified both offline repositories.")
            print(f"Recovered Project Snapshot {proof['revision_snapshot']}")
    except (ValueError, KeyError, OSError, subprocess.CalledProcessError) as exc:
        parser.exit(1, f"Ravel demonstration failed: {exc}\n")


if __name__ == "__main__":
    main()
