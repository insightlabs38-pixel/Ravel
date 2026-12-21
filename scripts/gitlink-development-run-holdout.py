#!/usr/bin/env python3
"""Build and run an original C fixture against one pinned offline QOI input."""
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

binary, git_source = map(lambda value: Path(value).resolve(strict=True), sys.argv[1:3])
pin = sys.argv[3]
older = Path(sys.argv[4]).resolve(strict=True) if len(sys.argv) > 4 else None

cc = shutil.which("cc")
assert cc, "a native C compiler is required"

program = r"""
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#define QOI_IMPLEMENTATION
#include "qoi.h"
int main(void) {
    const unsigned char pixels[] = {9, 13, 42, 255, 200, 100, 50, 255};
    const qoi_desc desc = {2, 1, 4, QOI_SRGB};
    int length = 0;
    unsigned char *encoded = qoi_encode(pixels, &desc, &length);
    if (!encoded || length <= 0) return 1;
    qoi_desc observed;
    unsigned char *decoded = qoi_decode(encoded, length, &observed, 4);
    if (!decoded || observed.width != 2 || observed.height != 1 ||
        memcmp(decoded, pixels, sizeof pixels) != 0) return 2;
    FILE *file = fopen("pixels.qoi", "wb");
    if (!file || fwrite(encoded, 1, length, file) != (size_t)length) return 3;
    if (fclose(file) != 0) return 4;
    free(decoded);
    free(encoded);
    return 0;
}
"""


def run(at, *args, succeeds=True):
    result = subprocess.run(
        [binary, "--json", "--at", at, *args], capture_output=True, timeout=180,
    )
    assert (result.returncode == 0) == succeeds, result.stderr.decode()
    return json.loads(result.stdout) if succeeds else result


with tempfile.TemporaryDirectory(prefix="ravel-offline-qoi-run-") as scratch:
    top = Path(scratch)
    donor, native, baseline = (top / name for name in ("donor", "native", "baseline"))
    subprocess.run(["git", "clone", "--no-hardlinks", "--quiet", git_source, donor], check=True, timeout=60)
    native.mkdir()
    baseline.mkdir()
    run(native, "init")
    (native / "program.c").write_text(program, encoding="utf-8")
    (native / "pipeline.toml").write_text(r"""
schema = 1
name = "bound-qoi"
[[tasks]]
name = "compile"
argv = ["cc", "-I", "deps/qoi", "program.c", "-o", "fixture"]
[[tasks]]
name = "check"
needs = ["compile"]
argv = ["./fixture"]
outputs = ["pixels.qoi"]
""", encoding="utf-8")
    author = ["--author-name", "Fixture", "--author-email", "fixture@example.test"]
    run(native, "add", "program.c", "pipeline.toml")
    run(native, "commit", "-m", "Portable exact QOI test", *author)
    old = run(native, "git", "gitlinks")["commit"]
    run(native, "branch", "review")
    recipe = top / "recipe.json"
    recipe.write_text(json.dumps({
        "schema": 1, "algorithm": "sha1",
        "edits": [{"op": "add", "path": "deps/qoi", "new": pin, "donor": "donor"}],
    }), encoding="utf-8")
    change = run(
        native, "git", "edit-gitlinks", recipe, "--branch", "review", "--expect-native",
        old, "-m", "Pin QOI offline", *author,
    )["gitlink_batch"]["native_commit"]
    (donor / "qoi.h").write_text("dirty local donor bytes that would not compile", encoding="utf-8")
    scope = [
        "pipeline", "run-gitlinks", "pipeline.toml", "--from", change,
        "--bind", f"deps/qoi={donor}", "--trusted-host",
    ]
    first = run(native, *scope)["run"]
    second = run(native, *scope)["run"]
    a = first["impact"]["gitlink_inputs"]
    b = second["impact"]["gitlink_inputs"]
    assert a == b and a["history"] == change and a["bindings"][0]["git_commit"] == pin
    assert first["id"] != second["id"] and not first["full_coverage"] and not second["full_coverage"]
    older_refusal = None
    if older is not None:
        old_view = subprocess.run(
            [older, "--json", "--at", native, "pipeline", "status", first["id"]],
            check=True, capture_output=True, timeout=30,
        )
        assert not json.loads(old_view.stdout)["run"]["full_coverage"]
        run(native, "deploy", "init", "holdout", "--port", "18931")
        old_deploy = subprocess.run(
            [older, "--json", "--at", native, "deploy", "promote", "holdout",
             "--run", first["id"], "--task", "check"], capture_output=True, timeout=30,
        )
        assert old_deploy.returncode and b"successful full Run" in old_deploy.stdout + old_deploy.stderr
        older_refusal = True

    def output_id(receipt):
        rows = run(native, "pipeline", "artifacts", receipt["id"])["artifacts"]
        return next(row["artifact"]["id"] for row in rows if row["task"] == "check")

    out_id, other_id = output_id(first), output_id(second)
    assert out_id == other_id
    out = top / "artifact"
    run(native, "pipeline", "export-artifact", out_id, "--into", out)
    donor.rename(top / "donor-offline")
    run(native, *scope, succeeds=False)
    header = subprocess.check_output(["git", "-C", git_source, "show", f"{pin}:qoi.h"], timeout=60)
    (baseline / "qoi.h").write_bytes(header)
    (baseline / "program.c").write_text(program, encoding="utf-8")
    subprocess.run([cc, "-I", ".", "program.c", "-o", "fixture"], cwd=baseline, check=True, timeout=60)
    subprocess.run([baseline / "fixture"], cwd=baseline, check=True, timeout=60)
    expected = (baseline / "pixels.qoi").read_bytes()
    assert (out / "pixels.qoi").read_bytes() == expected
    print(json.dumps({
        "donor_git_pin": pin, "native_commit": change, "scope": a["identity"],
        "artifact": out_id, "verified_qoi_bytes": len(expected),
        "output_sha256": hashlib.sha256(expected).hexdigest(),
        "exact_outputs_in_two_clean_runs": True, "missing_donor_refused": True,
        "combined_source_labeled_non_full": True,
        "independent_older_binary_refused_promotion": older_refusal,
    }, sort_keys=True))
