"""Qualify the explicit static Linux development profile on owned fixtures."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile


parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("ravel", type=Path)
parser.add_argument("--allow-unavailable", action="store_true",
                    help="accept a fail-closed capability refusal, never a successful substitute")
parser.add_argument("--qoi-header", type=Path, help="add a real pinned QOI workload")
args = parser.parse_args()
tool = args.ravel.resolve(strict=True)

worker = r'''
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <unistd.h>

int main(int argc, char **argv) {
    if (argc != 2 || getenv("RAVEL_OWNED_POLICY_ENV_CANARY") != NULL) return 10;
    FILE *input = fopen("input.txt", "rb");
    char body[64] = {0};
    if (!input || !fgets(body, sizeof body, input) ||
        strcmp(body, "owned captured input\n") != 0 || fclose(input)) return 11;
    errno = 0;
    FILE *outside = fopen(argv[1], "rb");
    if (outside || errno != EACCES) return 12;
    errno = 0;
    outside = fopen(argv[1], "ab");
    if (outside || errno != EACCES) return 13;
    errno = 0;
    int fd = socket(AF_INET, SOCK_STREAM, 0);
    if (fd >= 0 || errno != EPERM) return 14;
    errno = 0;
    fd = socket(AF_UNIX, SOCK_STREAM, 0);
    if (fd >= 0 || errno != EPERM) return 15;
    FILE *result = fopen("result.txt", "wb");
    if (!result || fputs(body, result) < 0 || fclose(result)) return 16;
    return 0;
}
'''

with tempfile.TemporaryDirectory(prefix="ravel-static-policy-") as scratch:
    fixture = Path(scratch)
    repo = fixture / "repo"
    repo.mkdir()
    canary = fixture / "owned-outside.txt"
    canary.write_text("deliberately separate file\n")
    assert canary.read_text() == "deliberately separate file\n"
    src = fixture / "worker.c"
    src.write_text(worker)
    subprocess.run(["cc", "-std=c11", "-O2", "-static", "-Wall", "-Wextra", "-Werror",
                    str(src), "-o", str(repo / "worker")], check=True)
    env = dict(os.environ, RAVEL_OWNED_POLICY_ENV_CANARY="owned-process-probe")

    def cli(*args, allow_failure=False, at=repo):
        result = subprocess.run([tool, "--json", "--at", at, *args],
                                text=True, capture_output=True, env=env)
        if allow_failure:
            return result
        if result.returncode:
            raise RuntimeError((args, result.stdout, result.stderr))
        return json.loads(result.stdout)

    (repo / "input.txt").write_text("owned captured input\n")
    (repo / "pipeline.toml").write_text(
        "schema=1\nname='restricted-static-fixture'\n[[tasks]]\nname='policy'\n"
        f"argv=[\"./worker\",{json.dumps(str(canary))}]\noutputs=['result.txt']\n"
    )
    cli("init")
    cli("add", "worker", "input.txt", "pipeline.toml")
    cli("commit", "-m", "Pin owned static policy controls",
        "--author-name", "Fixture", "--author-email", "fixture@example.test")
    (repo / "input.txt").write_text("uncommitted working input\n")
    run = cli("pipeline", "run", "pipeline.toml", "--restricted-static", allow_failure=True)
    if run.returncode:
        assert args.allow_unavailable, (run.stdout, run.stderr)
        assert "required static task policy unavailable" in run.stderr, (run.stdout, run.stderr)
        assert not (repo / ".ravel" / "runtime" / "artifact-pool").exists()
        print(json.dumps({"restricted_provider": "explicit refusal", "no_artifact": True}))
        raise SystemExit(0)
    receipt = json.loads(run.stdout)["run"]
    assert receipt["state"] == "succeeded" and not receipt["full_coverage"]
    assert receipt["impact"]["development_policy"] == "linux-static-v1"
    assert not (repo / "result.txt").exists()
    assert (repo / "input.txt").read_text() == "uncommitted working input\n"
    assert canary.read_text() == "deliberately separate file\n"
    artifacts = cli("pipeline", "artifacts", receipt["id"])["artifacts"]
    assert len(artifacts) == 1 and artifacts[0]["task"] == "policy"
    artifact = artifacts[0]["artifact"]["id"]
    recovered = fixture / "output"
    cli("pipeline", "export-artifact", artifact, "--into", recovered)
    assert (recovered / "result.txt").read_bytes() == b"owned captured input\n"
    evidence = {"provider": "linux-static-v1", "fresh_run": receipt["id"],
                "artifact": artifact, "verified_fixture_controls": 5,
                "whole_pipeline_approval_authority": False}
    if args.qoi_header:
        data = args.qoi_header.read_bytes()
        expected = "7de6fca1a285b1c20d38f2723dec8b774eb9f144edb9710800a95feeea09375a"
        assert hashlib.sha256(data).hexdigest() == expected
        (fixture / "qoi.h").write_bytes(data)
        image_tool = fixture / "qoi-tool.c"
        image_tool.write_text(r"""#define QOI_IMPLEMENTATION
#include "qoi.h"
int main(int argc, char **argv) {
    const unsigned char pixels[8] = {0, 40, 80, 255, 120, 160, 200, 255};
    if (argc == 2) {
        FILE *control = fopen(argv[1], "rb");
        if (!control || fgetc(control) != 'Q' || fclose(control)) return 7;
    } else if (argc != 1) {
        return 8;
    }
    return qoi_write("sample.qoi", pixels, &(qoi_desc){2, 1, 4, 0}) ? 0 : 1;
}
""")
        subprocess.run(["cc", "-O2", "-static", str(image_tool), "-o", str(repo / "qoi-tool")], check=True)
        (repo / "pipeline.toml").write_text(
            "schema=1\nname='pinned-qoi-static'\n[[tasks]]\nname='encode'\n"
            "argv=['./qoi-tool']\noutputs=['sample.qoi']\n"
        )
        cli("add", "qoi-tool", "pipeline.toml")
        cli("commit", "-m", "Pin a real QOI encoder", "--author-name", "Fixture",
            "--author-email", "fixture@example.test")
        sample = cli("pipeline", "run", "pipeline.toml", "--restricted-static")["run"]
        assert sample["state"] == "succeeded" and not sample["full_coverage"]
        image_out = cli("pipeline", "artifacts", sample["id"])["artifacts"][0]["artifact"]["id"]
        image_root = fixture / "qoi-output"
        cli("pipeline", "export-artifact", image_out, "--into", image_root)
        image = (image_root / "sample.qoi").read_bytes()
        assert image[:12] == bytes.fromhex("716f69660000000200000001")
        evidence["static_qoi"] = {"git_header_sha256": expected, "output": image_out,
                                  "output_sha256": hashlib.sha256(image).hexdigest(), "bytes": len(image)}
        assets = fixture / "assets-repo"
        project = fixture / "project"
        assets.mkdir()
        project.mkdir()
        cli("init", at=assets)
        (assets / "control.txt").write_text("Q exact independent companion data\n")
        cli("add", "control.txt", at=assets)
        cli("commit", "-m", "Pin companion data", "--author-name", "Fixture",
            "--author-email", "fixture@example.test", at=assets)
        (repo / "pipeline.toml").write_text(
            "schema=1\nname='pinned-project-qoi-static'\n[[tasks]]\nname='encode'\n"
            "argv=['./app/qoi-tool','assets/control.txt']\noutputs=['sample.qoi']\n"
        )
        cli("add", "pipeline.toml")
        cli("commit", "-m", "Pin real Project task", "--author-name", "Fixture",
            "--author-email", "fixture@example.test")
        cli("project", "init", "restricted-static-compose", at=project)
        cli("project", "component", "add", "app", "--repo", repo, "--mount", "app", at=project)
        cli("project", "component", "add", "assets", "--repo", assets, "--mount", "assets", at=project)
        snapshot = cli("project", "snapshot", "create", at=project)["snapshot"]["id"]
        (assets / "control.txt").write_text("X uncommitted data must not enter the capture\n")
        (repo / "pipeline.toml").write_text("intentionally invalid working-tree plan\n")
        project_run = cli("pipeline", "run", "pipeline.toml", "--component", "app",
                          "--snapshot", snapshot, "--restricted-static", at=project)["run"]
        assert project_run["history"] == snapshot and project_run["state"] == "succeeded"
        assert not project_run["full_coverage"]
        assert project_run["impact"]["static_policy_snapshot"] == snapshot
        project_image = cli("pipeline", "artifacts", project_run["id"], "--project",
                            at=project)["artifacts"][0]["artifact"]["id"]
        assert project_image == image_out
        restored = fixture / "project-qoi-output"
        cli("pipeline", "export-artifact", project_image, "--project", "--into", restored, at=project)
        assert (restored / "sample.qoi").read_bytes() == image
        assert (assets / "control.txt").read_text().startswith("X uncommitted")
        assert (repo / "pipeline.toml").read_text().startswith("intentionally invalid")
        evidence["project_snapshot"] = {"snapshot": snapshot, "run": project_run["id"],
                                        "same_exact_artifact": project_image,
                                        "two_independent_repositories": True,
                                        "fresh_approval_authority": False}
    print(json.dumps(evidence, sort_keys=True))
