"""Build actual QOI outputs in both Runtime scopes and qualify explicit retention."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile


tool, source, scratch = [Path(arg).resolve(strict=True) for arg in sys.argv[1:4]]
revision = subprocess.check_output(
    ["git", "-C", source, "rev-parse", "HEAD"], text=True
).strip()
header = subprocess.check_output(["git", "-C", source, "show", f"{revision}:qoi.h"])


def cli(at, *args, reject=False):
    p = subprocess.run([tool, "--json", "--at", at, *args], capture_output=True, text=True)
    if reject:
        assert p.returncode != 0, (args, p.stdout)
        return p.stderr
    if p.returncode != 0:
        raise RuntimeError((args, p.stdout, p.stderr))
    return json.loads(p.stdout)


with tempfile.TemporaryDirectory(prefix="ravel-retention-", dir=scratch) as tmp:
    root = Path(tmp)
    app, project = root / "app", root / "proj"
    app.mkdir()
    project.mkdir()
    cli(app, "init")
    (app / "qoi.h").write_bytes(header)
    (app / "sample.c").write_text(r"""#define QOI_IMPLEMENTATION
#include "qoi.h"
int main(void) {
    const unsigned char rgba[8] = {0, 40, 80, 255, 120, 160, 200, 255};
    return qoi_write("sample.qoi", rgba, &(qoi_desc){2, 1, 4, 0}) ? 0 : 1;
}
""")
    (app / "pipeline.toml").write_text("""schema=1
name='retained-qoi'
[[tasks]]
name='encode'
argv=['/bin/sh','-c','src=.; test -f sample.c || src=app; cc "$src/sample.c" -o image-writer && ./image-writer']
outputs=['sample.qoi']
""")
    cli(app, "add", "qoi.h", "sample.c", "pipeline.toml")
    cli(app, "commit", "-m", "Pin real QOI input", "--author-name", "Fixture",
        "--author-email", "fixture@example.test")
    cli(project, "project", "init", "retained-qoi")
    cli(project, "project", "component", "add", "app", "--repo", app, "--mount", "app")
    snap = cli(project, "project", "snapshot", "create")["snapshot"]["id"]
    outputs = []
    for scope, at, args, mode in (
        ("repository", app, (), ()),
        ("project", project, ("--component", "app", "--snapshot", snap), ("--project",)),
    ):
        run = cli(at, "pipeline", "run", "pipeline.toml", *args, "--trusted-host")["run"]
        assert run["state"] == "succeeded"
        artifacts = cli(at, "pipeline", "artifacts", run["id"], *mode)["artifacts"]
        assert len(artifacts) == 1
        artifact = artifacts[0]["artifact"]["id"]
        assert not cli(at, "pipeline", "artifact-pins", *mode)["artifact_pins"]["pins"]
        assert cli(at, "pipeline", "artifact-pin", "release/demo", artifact, *mode)["artifact_pin"]["created"]
        assert not cli(at, "pipeline", "artifact-pin", "release/demo", artifact, *mode)["artifact_pin"]["created"]
        before = cli(at, "pipeline", "artifact-census", *mode, "--deep")["artifact_census"]
        assert before["roles"]["retention_pin"]["manifests"] == 1
        assert before["roles"]["run"]["manifests"] == 1
        cli(at, "pipeline", "artifact-unpin", "release/demo",
            "--expect-artifact", "0" * 64, *mode, reject=True)
        assert len(cli(at, "pipeline", "artifact-pins", *mode)["artifact_pins"]["pins"]) == 1
        cli(at, "pipeline", "artifact-unpin", "release/demo", "--expect-artifact", artifact, *mode)
        after = cli(at, "pipeline", "artifact-census", *mode, "--deep")["artifact_census"]
        assert after["roles"]["retention_pin"]["manifests"] == 0
        assert after["roles"]["run"] == before["roles"]["run"]
        assert after["known_loose"] == before["known_loose"]
        out = root / f"export-{scope}"
        cli(at, "pipeline", "export-artifact", artifact, "--into", out, *mode)
        image = (out / "sample.qoi").read_bytes()
        assert image.startswith(b"qoif") and image[4:12] == bytes.fromhex("0000000200000001")
        outputs.append(image)
        print(json.dumps({"scope": scope, "source_git_commit": revision, "run": run["id"],
                          "artifact": artifact, "bytes": len(image), "retained_role": before["roles"]["retention_pin"],
                          "wrong_expectation_refused": True, "no_physical_bytes_removed": True}, sort_keys=True))
    assert outputs[0] == outputs[1]
