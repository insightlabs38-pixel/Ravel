#!/usr/bin/env python3
"""Prove typed environment conflict handling through a real local C pipeline."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile

tool, scratch = [Path(s).resolve(strict=True) for s in sys.argv[1:]]
with tempfile.TemporaryDirectory(dir=scratch, prefix="ravel-typed-env-merge-") as tmp:
    top = Path(tmp)
    donor, native = top / "donor", top / "native"
    donor.mkdir()

    def git(*args):
        return subprocess.check_output(["git", "-C", donor, "-c", "user.name=Fixture",
                                       "-c", "user.email=fixture@example.invalid",
                                       "-c", "commit.gpgsign=false", *args]).decode().strip()

    def cli(root, *args, fails=False):
        result = subprocess.run([tool, "--json", "--at", root, *map(str, args)], capture_output=True)
        assert (result.returncode != 0) == fails, (args, result.stdout, result.stderr, result.returncode)
        return None if fails else json.loads(result.stdout)

    def commit(level, policy, command="cc"):
        (donor / "pipeline.toml").write_text(f"""schema=1
name='c-build'
[[tasks]]
name='compile'
argv=['/bin/sh','-ec','{command} -DLEVEL="$LEVEL" -DPOLICY="$POLICY" check.c -o check && ./check > proof.txt']
inputs=['check.c']
outputs=['proof.txt']
environment={{LEVEL='{level}',POLICY='{policy}'}}
""")
        git("add", "pipeline.toml", "check.c")
        git("commit", "--quiet", "-m", f"Compiler fixture ({level}, {policy})")
        return git("rev-parse", "HEAD")

    git("init", "--quiet", "-b", "main")
    (donor / "check.c").write_text(
        '#include <stdio.h>\nint main(void) { printf("%d:%d\\n", LEVEL, POLICY); return 0; }\n')
    base = commit(1, 2)
    ours = commit(3, 2)
    git("switch", "--quiet", "-c", "theirs", base)
    theirs = commit(1, 9)
    git("switch", "--quiet", "-c", "conflict", base)
    conflict = commit(8, 2)
    git("switch", "--quiet", "-c", "changed-command", base)
    command = commit(1, 9, command="gcc")
    git("switch", "--quiet", "main")
    cli(top, "git", "import", donor, "--checkout", "--into", native)
    base, ours, theirs, conflict, command = [
        cli(native, "git", "map", rev)["native"] for rev in (base, ours, theirs, conflict, command)
    ]

    def plan(a, b):
        result = cli(native, "pipeline", "merge-plan", "pipeline.toml", "--base", base,
                     "--ours", a, "--theirs", b)
        assert not result["executed"]
        return result["merge"]

    left, right = plan(ours, theirs), plan(theirs, ours)
    assert not left["conflicts"] and left["pipeline"] == right["pipeline"]
    assert left["toml"] == right["toml"]
    assert plan(ours, conflict)["conflicts"] == [
        {"subject": "task.compile.environment.LEVEL",
         "reason": "overlapping_environment_value", "detail": None}]
    assert plan(ours, command)["conflicts"][0]["reason"] == "overlapping_task"
    assert cli(native, "show", "@")["id"] == ours
    pre = (native / "pipeline.toml").read_bytes()
    cli(native, "merge", theirs, fails=True)
    cli(native, "merge", "--resolve-pipeline", "pipeline.toml")
    assert (native / "pipeline.toml").read_bytes() == pre
    assert cli(native, "show", "@")["id"] == ours
    cli(native, "merge", "--continue", "-m", "Combined compiler configuration",
        "--author-name", "Fixture", "--author-email", "fixture@example.invalid")
    published = cli(native, "show", "@")
    assert published["parents"] == [ours, theirs]
    assert (native / "pipeline.toml").read_text() == left["toml"]
    run = cli(native, "pipeline", "run", "pipeline.toml", "--from", published["id"],
              "--trusted-host")["run"]
    assert run["state"] == "succeeded" and run["full_coverage"]
    receipt = cli(native, "pipeline", "artifacts", run["id"])["artifacts"][0]
    target = top / "artifact"
    cli(native, "pipeline", "export-artifact", receipt["artifact"]["id"], "--into", target)
    assert (target / "proof.txt").read_bytes() == b"3:9\n"
    assert cli(native, "verify", "--deep")["verification"]["objects"]["commits"] == 6
    print(json.dumps({"combined_pipeline": left["pipeline"], "compile_run": run["id"],
                      "exact_compiler_output": "3:9", "same_key_and_command_changes_refused": True,
                      "pre_continue_ref_and_worktree_unchanged": True, "deep_verified": True},
                     sort_keys=True))
