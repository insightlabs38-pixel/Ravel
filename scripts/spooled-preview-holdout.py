#!/usr/bin/env python3
"""Serve a real immutable asset through bounded spool mode and compare bytes."""
import hashlib
import json
import shutil
import subprocess
import sys
import tempfile
import urllib.request
from pathlib import Path

binary, payload = (Path(x).resolve(strict=True) for x in sys.argv[1:3])
size = payload.stat().st_size
assert (16 << 20) < size < (100 << 20), "select a real asset whose two routes exceed the ordinary budget"
with payload.open("rb") as asset:
    expected = hashlib.file_digest(asset, "sha256").hexdigest()

with tempfile.TemporaryDirectory(prefix="ravel-spool-holdout-") as scratch:
    source = Path(scratch)
    base = [binary, "--json", "--at", source]
    def run(*args, okay=True):
        result = subprocess.run([*base, *args], capture_output=True)
        assert (result.returncode == 0) == okay, (args, result.stderr.decode())
        return json.loads(result.stdout) if okay else None
    run("init")
    shutil.copyfile(payload, source / "payload")
    (source / "pipeline.toml").write_text("""schema=1
name='spool-holdout'
[[tasks]]
name='copy'
argv=['/bin/sh','-c','cp payload left.bin && cp payload right.bin']
outputs=['left.bin','right.bin']
""")
    run("add", "payload", "pipeline.toml")
    run("commit", "-m", "disposable preview holdout", "--author-name", "Fixture",
        "--author-email", "fixture@example.test")
    fresh = run("pipeline", "run", "pipeline.toml", "--trusted-host")["run"]["id"]
    detail = run("pipeline", "artifacts", fresh)
    artifact = detail["artifacts"][0]["artifact"]["id"]
    run("pipeline", "preview", artifact, "--requests", "0", okay=False)
    run("pipeline", "preview", artifact, "--spool-budget", str(2*size-1), "--requests", "0", okay=False)
    worker = subprocess.Popen([*base, "pipeline", "preview", artifact, "--spool-budget", str(2*size),
                               "--requests", "7"], stdout=subprocess.PIPE, text=True)
    try:
        assert worker.stdout is not None
        address = json.loads(worker.stdout.readline())["url"]
        observed_rss = None
        status = Path(f"/proc/{worker.pid}/status")
        if status.is_file():
            for row in status.read_text().splitlines():
                if row.startswith("VmRSS:"):
                    observed_rss = int(row.split()[1])*1024
                    break
        request = urllib.request.Request(address + "/right.bin", method="HEAD")
        with urllib.request.urlopen(request, timeout=10) as response:
            assert response.headers["Content-Length"] == str(size)
            assert not response.read()
            tag = response.headers["ETag"]
            assert response.headers["Accept-Ranges"] == "bytes"
        start = size // 2 + 39
        requested = 8192
        with payload.open("rb") as asset:
            asset.seek(start)
            exact = asset.read(requested)
            asset.seek(size-4096)
            suffix = asset.read(4096)
        for selector, content, value in ((f"bytes={start}-{start+requested-1}", exact,
                                          f"bytes {start}-{start+requested-1}/{size}"),
                                         ("bytes=-4096", suffix, f"bytes {size-4096}-{size-1}/{size}")):
            request = urllib.request.Request(address + "/right.bin",
                                              headers={"Range": selector, "If-Range": tag})
            with urllib.request.urlopen(request, timeout=10) as response:
                assert response.status == 206
                assert response.headers["ETag"] == tag
                assert response.headers["Content-Range"] == value
                assert response.read() == content
        for extra, code in (({"If-None-Match": "W/" + tag, "Range": "bytes=0-9"}, 304),
                            ({"Range": f"bytes={size}-"}, 416)):
            try:
                urllib.request.urlopen(urllib.request.Request(address + "/right.bin", headers=extra),
                                       timeout=10)
            except urllib.error.HTTPError as response:
                assert response.code == code and not response.read()
                if code == 416:
                    assert response.headers["Content-Range"] == f"bytes */{size}"
            else:
                raise AssertionError(f"expected HTTP {code}")
        request = urllib.request.Request(address + "/left.bin",
                                          headers={"Range":"bytes=0-9", "If-Range": '"old-version"'})
        with urllib.request.urlopen(request, timeout=10) as response:
            assert response.status == 200
            assert hashlib.file_digest(response, "sha256").hexdigest() == expected
        with urllib.request.urlopen(address + "/left.bin", timeout=10) as response:
            assert response.headers["Content-Length"] == str(size)
            assert hashlib.file_digest(response, "sha256").hexdigest() == expected
        assert worker.wait(timeout=5) == 0
    finally:
        if worker.poll() is None:
            worker.kill()
            worker.wait()
    print(json.dumps({"artifact":artifact,"logical_bytes":2*size,"asset_bytes":size,
                      "exact_sample_sha256":expected,"resident_bytes_at_listener_ready":observed_rss,
                      "conditional_ranges_verified":True,"range_response_bytes":requested+4096,
                      "under_budget_refused":True,
                      "unbudgeted_refused":True},sort_keys=True))
