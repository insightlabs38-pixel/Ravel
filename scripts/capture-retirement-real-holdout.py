#!/usr/bin/env python3
"""On Linux, retire a real two-owner Run capture without losing qualification."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

ap = argparse.ArgumentParser(description=__doc__)
ap.add_argument("ravel", type=Path)
ap.add_argument("ravel_git", type=Path)
ap.add_argument("ravel_commit")
ap.add_argument("qoi_git", type=Path)
ap.add_argument("qoi_commit")
args = ap.parse_args()
bin = args.ravel.resolve(strict=True)
sources = [("codec", args.qoi_git.resolve(strict=True), args.qoi_commit),
           ("engine", args.ravel_git.resolve(strict=True), args.ravel_commit)]
cc = shutil.which("cc")
assert cc, "compile the real QOI holdout with a trusted local C toolchain"


def call(at, *words, raw=False):
    command = [bin, "--at", at, *(["--json"] if not raw else []), *words]
    result = subprocess.run(command, capture_output=True, timeout=300)
    if result.returncode:
        raise RuntimeError(f"{words!r}: {result.stderr.decode(errors='replace')}")
    return result.stdout.decode() if raw else json.loads(result.stdout)


with tempfile.TemporaryDirectory(prefix="ravel-retire-capture-real-") as tmp:
    root = Path(tmp)
    project = root / "project"
    project.mkdir()
    call(project, "project", "init", "retire-capture-holdout")
    for name, source, pin in sources:
        checkout = root / name
        flags = ("--checkout",) if name == "codec" else ()
        call(root, "git", "import", source, "--from-commit", pin, "--into", checkout,
             "--preserve-signed", "--compact-blobs", "--group-metadata", *flags)
        deps = ("--requires", "codec") if name == "engine" else ()
        call(project, "project", "component", "add", name, "--repo", checkout,
             "--mount", f"src/{name}", *deps)
    codec = root / "codec"
    (codec / "probe.c").write_text(r'''
#include <stdio.h>
#include <string.h>
#define QOI_IMPLEMENTATION
#include "qoi.h"
int main(void) {
    unsigned char body[] = {255,0,0,255,0,255,0,255,0,0,255,255,0,0,0,0};
    qoi_desc source = {2, 2, 4, QOI_SRGB}, read = {0};
    int count = 0;
    void *compressed = qoi_encode(body, &source, &count);
    if (!compressed || count <= 0) return 2;
    void *decoded = qoi_decode(compressed, count, &read, 4);
    int ok = decoded && read.width == 2 && read.height == 2 && memcmp(decoded, body, sizeof body) == 0;
    free(compressed);
    free(decoded);
    if (!ok) return 3;
    puts("exact QOI codec round trip");
}
''')
    compile = json.dumps([cc, "-O2", "-I", "src/codec", "src/codec/probe.c", "-o", "qoi-check"])
    (codec / "pipeline.toml").write_text(
        'schema=1\nname="codec-proof"\n[[tasks]]\nname="build"\nargv=' + compile + '\n'
        'outputs=["qoi-check"]\n[[tasks]]\nname="check"\nneeds=["build"]\n'
        'argv=["/bin/sh","-ec","test -s src/engine/Cargo.toml; ./qoi-check > qualified.txt; cat qualified.txt"]\n'
        'outputs=["qualified.txt"]\n'
    )
    call(codec, "add", "probe.c", "pipeline.toml")
    call(codec, "commit", "-m", "Native QOI protection proof",
         "--author-name", "Fixture", "--author-email", "fixture@example.test")
    pipeline = call(codec, "pipeline", "validate", "pipeline.toml")["pipeline"]
    manifest_id = call(project, "project", "manifest")["manifest_id"]
    manifest = root / "project.toml"
    manifest.write_text(f'required_pipeline = "{pipeline}"\n' +
                        call(project, "project", "manifest", raw=True))
    call(project, "project", "apply", manifest, "--expect", manifest_id)
    intent = call(project, "project", "snapshot", "prepare")["intent"]["operation"]
    run = call(project, "pipeline", "run", "pipeline.toml", "--proposal", intent,
               "--component", "codec", "--trusted-host")["run"]
    assert run["state"] == "succeeded" and run["full_coverage"]
    run_path = project / ".ravel-project" / "runtime" / run["id"]
    capture = run_path / "source"
    assert capture.is_dir() and (capture / "src/engine/Cargo.toml").is_file()
    allocated = sum(os.lstat(p).st_blocks * 512 for p in capture.rglob("*"))
    log = call(project, "pipeline", "logs", run["id"], "check", "--project", raw=True)
    artifacts = call(project, "pipeline", "artifacts", run["id"], "--project")
    retirement = ("pipeline", "retire-capture", run["id"], "--project",
                  "--expect-history", run["history"], "--expect-pipeline", run["pipeline"])
    assert call(project, *retirement)["capture_retirement"]["status"] == "ready"
    assert capture.is_dir()
    applied = call(project, *retirement, "--apply")["capture_retirement"]
    assert applied["status"] == "retired" and applied["verified_artifacts"]
    assert not capture.exists() and not (run_path / "source-retiring").exists()
    assert call(project, "pipeline", "status", run["id"], "--project")["run"] == run
    assert call(project, "pipeline", "logs", run["id"], "check", "--project", raw=True) == log
    assert call(project, "pipeline", "artifacts", run["id"], "--project") == artifacts
    for row in artifacts["artifacts"]:
        output = root / f"retained-{row['task']}"
        call(project, "pipeline", "export-artifact", row["artifact"]["id"], "--project", "--into", output)
        if row["task"] == "check":
            assert (output / "qualified.txt").read_text() == "exact QOI codec round trip\n"
    call(project, "project", "snapshot", "attest", intent, "--run", run["id"])
    snapshot = call(project, "project", "snapshot", "resume", intent)["snapshot"]["id"]
    call(project, "project", "doctor", snapshot, "--deep")
    print(json.dumps({"source_git": {name: pin for name, _, pin in sources},
                      "capture_allocated_bytes_before_retirement": allocated,
                      "artifact_count": len(applied["retained_artifacts"]),
                      "source_capture_removed": True, "same_run_and_logs": True,
                      "exact_outputs_exported": True, "protected_publication_after_retirement": snapshot},
                     sort_keys=True))
