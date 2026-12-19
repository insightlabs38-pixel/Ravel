"""Measure actual scope, retention and independent provenance on a native cache DAG."""
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

tool, asset, scratch = [Path(p).resolve(strict=True) for p in sys.argv[1:4]]
size = asset.stat().st_size
assert 9_000_000 < size < 32 << 20
extra = b"fixture-edit\n"


def cli(repo, *args):
    p = subprocess.run([tool,"--json","--at",repo,*args],capture_output=True,text=True)
    assert p.returncode==0, (args,p.stderr)
    return json.loads(p.stdout)


def commit(repo,*paths):
    cli(repo,"add",*paths)
    return cli(repo,"commit","-m","footprint fixture","--author-name","Fixture",
               "--author-email","fixture@example.test")["commit"]


with tempfile.TemporaryDirectory(dir=scratch,prefix="ravel-dag-footprint-") as tmp:
    root=Path(tmp)
    repo=root/"native"
    repo.mkdir()
    cli(repo,"init")
    for path in ("left-input","right-input"):
        shutil.copyfile(asset,repo/path)
    (repo/"join-config").write_text("concat")
    (repo/"unrelated").write_text("first")
    (repo/"pipeline.toml").write_text("""schema=1
name='exact-footprint'
isolated_jobs=2
[[tasks]]
name='alpha'
argv=['/bin/sh','-c','cp left-input alpha.bin']
inputs=['left-input']
outputs=['alpha.bin']
deterministic_host_cache=true
[[tasks]]
name='beta'
argv=['/bin/sh','-c','cp right-input beta.bin']
inputs=['right-input']
outputs=['beta.bin']
deterministic_host_cache=true
[[tasks]]
name='join'
argv=['/bin/sh','-c','test "$(cat join-config)" = concat && cat alpha.bin beta.bin > result.bin']
inputs=['join-config']
needs=['alpha','beta']
outputs=['result.bin']
deterministic_host_cache=true
""")
    commit(repo,"pipeline.toml","left-input","right-input","join-config","unrelated")
    expected_tasks={"cold":set(),"warm":{"alpha","beta","join"},
                    "disjoint":{"alpha","beta","join"},"edit":{"beta"},
                    "edited-warm":{"alpha","beta","join"}}
    observed_runs=[]
    for phase in expected_tasks:
        if phase=="disjoint":
            (repo/"unrelated").write_text("changed outside declared input paths")
            commit(repo,"unrelated")
        if phase=="edit":
            with (repo/"left-input").open("ab") as output:
                output.write(extra)
            commit(repo,"left-input")
        result=cli(repo,"pipeline","run","pipeline.toml","--trusted-host",
                   "--host-cache-scope","explicit-fixture")["run"]
        assert result["state"]=="succeeded"
        run=result["id"]
        assert run not in observed_runs
        observed_runs.append(run)
        replays={row["task"]:row["producer"] for row in result.get("task_replays",[])}
        observation=cli(repo,"pipeline","artifacts",run,"--usage")
        usage=observation["usage"]
        joined=[row["artifact"] for row in observation["artifacts"] if row["task"]=="join"][0]
        pool=repo/".ravel/runtime/artifact-pool/objects"
        stored=[f for f in pool.glob("*/*") if f.is_file()]
        total=sum(f.stat().st_blocks*512 for f in stored)
        print(json.dumps({"phase":phase,"run":run,"history":result["history"],
                          "replays":replays,"usage":usage,"retained_physical_files":len(stored),
                          "retained_allocated_file_bytes":total,"join_artifact":joined["id"]},sort_keys=True),flush=True)
        assert set(replays)==expected_tasks[phase]
        assert all(p in observed_runs[:-1] for p in replays.values())
        assert usage["observed_files"]==(3 if phase in ("edit","edited-warm") else 2)
        assert usage["unavailable_files"]==0 and usage["output_paths"]==3
        assert len(stored)==(4 if phase in ("edit","edited-warm") else 2)
        if phase in ("cold","edit"):
            into=root/"export"
            cli(repo,"pipeline","export-artifact",joined["id"],"--into",into)
            exact=hashlib.sha256()
            for file in (repo/"left-input",repo/"right-input"):
                with file.open("rb") as stream:
                    for buf in iter(lambda:stream.read(1<<20),b""):
                        exact.update(buf)
            with (into/"result.bin").open("rb") as stream:
                assert hashlib.file_digest(stream,"sha256").hexdigest()==exact.hexdigest()
            shutil.rmtree(into)
