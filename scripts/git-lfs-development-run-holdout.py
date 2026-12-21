#!/usr/bin/env python3
"""Use real Git LFS to capture a large payload and build from the independent store."""
import argparse
from hashlib import file_digest
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ravel", type=Path)
    parser.add_argument("qoi_git", type=Path)
    parser.add_argument("large_asset", type=Path)
    parser.add_argument("scratch", type=Path)
    parser.add_argument("--project-git", type=Path)
    parser.add_argument("--project-pin")
    args = parser.parse_args()
    if (args.project_git is None) != (args.project_pin is None):
        parser.error("supply both --project-git and --project-pin for the two-owner experiment")
    binary, qoi, real, scratch = (value.resolve(strict=True) for value in (
        args.ravel, args.qoi_git, args.large_asset, args.scratch))
    with real.open("rb") as data:
        digest = file_digest(data, "sha256").hexdigest()
    size = real.stat().st_size
    assert size > 64 << 20
    env = {
        **os.environ, "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull,
        "GIT_NO_LAZY_FETCH": "1", "GIT_ALLOW_PROTOCOL": "",
    }

    def run(args, cwd, environment=env, ok=True):
        result = subprocess.run(args, cwd=cwd, env=environment, capture_output=True, timeout=600)
        if (result.returncode == 0) != ok:
            raise RuntimeError((args, result.returncode, result.stderr.decode(errors="replace")))
        return result.stdout

    with tempfile.TemporaryDirectory(dir=scratch) as directory:
        root = Path(directory)
        origin = root / "git"
        pin = "ffb2d2cb74a1de60819b21b939f7209aa53e91c1"
        run(["git", "clone", "--no-local", qoi, origin], root, {**env, "GIT_ALLOW_PROTOCOL": "file"})
        run(["git", "switch", "--detach", pin], origin)
        lfs = run(["git", "lfs", "version"], origin).decode().strip()
        run(["git", "lfs", "install", "--local", "--skip-smudge"], origin)
        run(["git", "lfs", "track", "*.lfs"], origin)
        fixture = origin / "toolchain.lfs"
        shutil.copyfile(real, fixture)
        os.link(fixture, origin / "alias.lfs")
        plan = origin / "release.toml"
        plan.write_text(r"""schema=1
name="local-lfs"
[[tasks]]
name="inspect"
argv=["/bin/sh","-ec","test -s qoi.h; grep -q '^version ' alias.lfs; sha256sum toolchain.lfs > receipt"]
outputs=["receipt"]
""")
        run(["git", "add", ".gitattributes", "toolchain.lfs", "alias.lfs", plan.name], origin)
        run(["git", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
             "-c", "commit.gpgSign=false", "commit", "--no-verify", "-m", "Real Git LFS input"], origin)
        tip = run(["git", "rev-parse", "HEAD"], origin).decode().strip()
        pointer = run(["git", "show", "HEAD:toolchain.lfs"], origin)
        assert len(pointer) < 1024 and digest.encode() in pointer
        assert run(["git", "show", "HEAD:alias.lfs"], origin) == pointer
        donor = root / "approved-objects"
        (origin / ".git/lfs/objects").rename(donor)
        native = root / "native"
        run([binary, "git", "import", origin, "--from-commit", tip, "--checkout", "--into", native], root)
        assert (native / fixture.name).read_bytes() == pointer
        origin.rename(root / "git-offline")
        expected = json.loads(run([binary, "--json", "show", "main"], native))
        commit = expected["id"]
        runtime_flags = []
        context = native
        metadata = ".ravel"
        actual_path = fixture.name
        project_pin = None
        if args.project_git is None:
            scope = ["--from", commit]
        else:
            engine = root / "native-engine"
            proj = root / "project"
            proj.mkdir()
            run([binary, "git", "import", args.project_git.resolve(strict=True),
                 "--from-commit", args.project_pin, "--checkout", "--into", engine], root)
            project_plan = engine / plan.name
            project_plan.write_text(r"""schema=1
name="two-owner-lfs"
isolated_jobs=2
[[tasks]]
name="inspect"
argv=["/bin/sh","-ec","test -s apps/ravel/README.md; test -s libs/qoi/qoi.h; grep -q '^version ' libs/qoi/alias.lfs; sha256sum libs/qoi/toolchain.lfs > receipt"]
outputs=["receipt"]
""")
            run([binary, "add", plan.name], engine)
            run([binary, "commit", "-m", "Compose exact local LFS inputs", "--author-name", "Fixture",
                 "--author-email", "fixture@example.test"], engine)
            run([binary, "project", "init", "two-owner-lfs"], proj)
            run([binary, "project", "component", "add", "engine", "--repo", engine,
                 "--mount", "apps/ravel"], proj)
            run([binary, "project", "component", "add", "asset", "--repo", native,
                 "--mount", "libs/qoi"], proj)
            project_pin = json.loads(run([binary, "--json", "project", "snapshot", "create"], proj))["snapshot"]["id"]
            context = proj
            metadata = ".ravel-project"
            actual_path = "libs/qoi/" + fixture.name
            scope = ["--snapshot", project_pin, "--component", "engine"]
            runtime_flags = ["--project"]
        command = [binary, "--json", "pipeline", "run-lfs", plan.name, *scope,
                   "--lfs-objects", donor, "--hydrate", actual_path, "--trusted-host", "--lfs-byte-budget"]
        run([*command, str(size - 1)], context, ok=False)
        assert not (context / metadata / "runtime").exists()
        row = json.loads(run([*command, str(size)], context))["run"]
        bound = row["impact"]["lfs_inputs"]
        assert row["state"] == "succeeded" and not row["full_coverage"]
        assert row["history"] == (project_pin or commit)
        assert bound["bytes"] == size and bound["paths"][0]["sha256"] == digest
        assert bound["paths"][0]["path"] == actual_path
        assert ("project" in bound) == (project_pin is not None)
        artifacts = json.loads(run([binary, "--json", "pipeline", "artifacts", row["id"], *runtime_flags],
                                   context))["artifacts"]
        artifact = artifacts[0]["artifact"]["id"]
        dest = root / "checked"
        run([binary, "pipeline", "export-artifact", artifact, "--into", dest, *runtime_flags], context)
        assert (dest / "receipt").read_text().split()[0] == digest
        assert (native / fixture.name).read_bytes() == pointer
        assert (native / "alias.lfs").read_bytes() == pointer
        print(json.dumps({
            "source_git_tip": tip, "qoi_pin": pin, "verified_bytes": size,
            "verified_sha256": digest, "independent_git_lfs": lfs,
            "original_git_repo_offline": True, "git_pointer_history_unchanged": True,
            "same_pointer_at_unselected_path_not_hydrated": True,
            "below_budget_refused_before_starting_a_run": True,
            "qoi_native_history": commit, "project_snapshot": project_pin,
            "ravel_git_tip": args.project_pin, "run": row["id"], "artifact": artifact,
            "hydration_input": bound, "full_coverage": row["full_coverage"],
            "primary_reference": "https://github.com/git-lfs/git-lfs/blob/main/docs/spec.md",
        }, sort_keys=True))


if __name__ == "__main__":
    main()
