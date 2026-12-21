#!/usr/bin/env python3
"""Build exact focused artifacts across real Git histories with a third owner offline."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import tempfile
from time import perf_counter


def execute(*argv, checked=True, payload=None):
    result = subprocess.run(argv, input=payload, capture_output=True, timeout=240)
    if checked and result.returncode:
        raise RuntimeError(f"{argv}: {result.stderr.decode(errors='replace')}")
    return result


def git_blobs(repo, pin, files):
    query = "".join(f"{pin}:{name}\n" for name in files).encode()
    raw = execute("git", "-C", repo, "cat-file", "--batch", payload=query).stdout
    offset = 0
    result = {}
    for name in files:
        end = raw.index(b"\n", offset)
        oid, kind, length = raw[offset:end].split()
        assert len(oid) in (40, 64) and kind == b"blob"
        begin = end + 1
        offset = begin + int(length) + 1
        assert raw[offset - 1] == 10
        result[name] = raw[begin:offset - 1]
    assert offset == len(raw)
    return result


def selected_files(repo, pin, count):
    rows = execute("git", "-C", repo, "ls-tree", "-rz", pin).stdout.split(b"\0")[:-1]
    files = []
    for row in rows:
        metadata, name = row.split(b"\t", 1)
        if metadata.split()[0] == b"100644" and name.isascii():
            f = name.decode()
            if not any(c in f for c in "\\:*?\"<>|\n\r\t"):
                files.append(f)
    assert len(files) >= count
    return sorted(files)[:count]


parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("ravel", type=Path)
parser.add_argument("baseline", type=Path)
for name in ("engine", "ripgrep", "qoi"):
    parser.add_argument(name, type=Path)
    parser.add_argument(f"{name}_tip")
args = parser.parse_args()
bin, incumbent = (f.resolve(strict=True) for f in (args.ravel, args.baseline))
git_origins = {name: (getattr(args, name).resolve(strict=True), getattr(args, f"{name}_tip"))
               for name in ("engine", "ripgrep", "qoi")}
python = "/usr/bin/python3"
trigger = "wide-focus-marker"
config = "wide-focus.toml"
output_name = "qualified.sha256"
published_marker = b"target projection receipt\n"


def cli(root, *argv, binary=bin, checked=True):
    outcome = execute(binary, "--at", root, "--json", *argv, checked=checked)
    return json.loads(outcome.stdout) if checked else outcome


with tempfile.TemporaryDirectory(prefix="ravel-focused-wide-") as parent:
    root = Path(parent)
    owners = {}
    for name, (repo, tip) in git_origins.items():
        owner = root / name
        flags = ["--checkout", "--checkout-safe-links"] if name == "ripgrep" else ["--checkout"]
        cli(root, "git", "import", repo, "--from-commit", tip, "--into", owner,
            "--compact-blobs", "--group-metadata", *flags)
        owners[name] = owner
    engine_files = selected_files(*git_origins["engine"], 891)
    search_files = selected_files(*git_origins["ripgrep"], 171)
    expected = {}
    for name, files in (("engine", engine_files), ("ripgrep", search_files)):
        expected.update((f"src/{name}/{path}", body)
                        for path, body in git_blobs(*git_origins[name], files).items())
    expected[f"src/engine/{trigger}"] = published_marker
    tasks = [(engine_files[i:i+99], search_files[i//99*19:i//99*19+19])
             for i in range(0, len(engine_files), 99)]
    task_inputs = [
        sorted([f"src/engine/{trigger}"]
               + [f"src/engine/{f}" for f in engine]
               + [f"src/ripgrep/{f}" for f in search])
        for engine, search in tasks
    ]
    assert len(tasks) == 9 and all(len(group) == 119 for group in task_inputs)
    rule = [
        'schema=1', 'name="wide-focused-git-fixture"', 'isolated_jobs=3',
        '[[tasks]]', 'name="offline"', 'argv=["/bin/false"]',
        'inputs=["third/qoi/qoi.h"]', 'outputs=["not-expected"]', 'inputs_only=true',
    ]
    for i, group in enumerate(task_inputs):
        other = f"src/engine/{tasks[(i + 1) % len(tasks)][0][0]}"
        program = (
            "from hashlib import sha256;from pathlib import Path;import sys;"
            "assert not Path('third/qoi').exists() and not Path(sys.argv[1]).exists();"
            "h=sha256();"
            "[(h.update(len(b).to_bytes(8,'big')),h.update(b)) "
            "for b in (Path(p).read_bytes() for p in sys.argv[2:])];"
            f"Path('{output_name}').write_text(h.hexdigest()+'\\n')"
        )
        rule += ['[[tasks]]', f'name="proof-{i:02}"', 'inputs_only=true',
                 f'argv={json.dumps([python, "-c", program, other, *group])}',
                 f'inputs={json.dumps(group)}', f'outputs={json.dumps([output_name])}']
    engine = owners["engine"]
    (engine / config).write_text("\n".join(rule) + "\n", encoding="utf-8")
    (engine / trigger).write_bytes(b"baseline projection receipt\n")

    def commit(repository, *paths):
        cli(repository, "add", *paths)
        return cli(repository, "commit", "-m", "Focused projection qualification",
                   "--author-name", "Fixture", "--author-email", "fixture@example.test")["commit"]

    commit(engine, trigger, config)
    project = root / "project"
    project.mkdir()
    cli(project, "project", "init", "wide-focused")
    for name, owner in owners.items():
        mount = f"third/{name}" if name == "qoi" else f"src/{name}"
        cli(project, "project", "component", "add", name, "--repo", owner, "--mount", mount)
    baseline = cli(project, "project", "snapshot", "create")["snapshot"]["id"]
    (engine / trigger).write_bytes(published_marker)
    change = commit(engine, trigger)
    target = cli(project, "project", "snapshot", "create", "--expect", baseline,
                 "--pin", f"engine=commit:{change}")["snapshot"]["id"]
    build = ("pipeline", "run", config, "--snapshot", target,
             "--component", "engine", "--trusted-host")
    focused = (*build, "--focus-from", baseline)
    warm = cli(project, *focused, binary=incumbent)["run"]
    assert warm["state"] == "succeeded" and warm["impact"].get("source_projection") is None
    owners["qoi"].rename(root / "qoi-offline")
    old = cli(project, *focused, binary=incumbent, checked=False)
    assert old.returncode and json.loads(old.stderr)["code"] == "PIPELINE", old
    start = perf_counter()
    receipt = cli(project, *focused)["run"]
    elapsed = perf_counter() - start
    assert receipt["state"] == "succeeded" and not receipt["full_coverage"]
    assert receipt["history"] == target
    projection = receipt["impact"]["source_projection"]
    assert projection["declared_paths"] == sorted(expected)
    assert projection["source_bytes"] == sum(map(len, expected.values()))
    assert cli(project, *build, checked=False).returncode != 0

    outputs = cli(project, "pipeline", "artifacts", receipt["id"], "--project")["artifacts"]
    assert len(outputs) == len(tasks)
    old_outputs = cli(project, "pipeline", "artifacts", warm["id"], "--project")["artifacts"]
    exact_by_task = lambda rows: {row["task"]: row["artifact"]["id"] for row in rows}
    assert exact_by_task(outputs) == exact_by_task(old_outputs)
    digest_by_task = {}
    for artifact in outputs:
        task, identity = artifact["task"], artifact["artifact"]["id"]
        task_files = task_inputs[int(task.split("-")[1])]
        digest = sha256()
        for file in task_files:
            body = expected[file]
            digest.update(len(body).to_bytes(8, "big"))
            digest.update(body)
        destination = root / task
        cli(project, "pipeline", "export-artifact", identity, "--into", destination, "--project")
        value = (destination / output_name).read_text().strip()
        assert value == digest.hexdigest()
        digest_by_task[task] = value
    assert cli(project, "project", "snapshot", "show")["snapshot"]["id"] == target
    print(json.dumps({
        "native_pins": {"engine": change, "snapshot": target},
        "independent_git_pins": {k: v[1] for k, v in git_origins.items()},
        "declared_paths": len(expected), "logical_source_bytes": projection["source_bytes"],
        "checked_output_digests": digest_by_task, "focused_duration_seconds": elapsed,
        "unselected_qoi_owner_offline": True, "legacy_full_checkout_fallback_refused": True,
        "same_artifact_ids_as_earlier_engine_when_owner_online": True,
        "focused_proof_is_not_release_authority": True, "no_ref_changes_during_run": True,
    }, sort_keys=True))
