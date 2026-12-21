#!/usr/bin/env python3
"""Compare the manifests of genuine Ravel/QOI built static releases with their senders offline."""
import argparse
from contextlib import contextmanager
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
from threading import Thread
from urllib.parse import urlsplit

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("ravel", type=Path)
parser.add_argument("engine_git", type=Path)
parser.add_argument("engine_commit")
parser.add_argument("codec_git", type=Path)
parser.add_argument("codec_commit")
parser.add_argument("--rustfs", action="store_true",
                    help="also use the isolated real loopback provider in RAVEL_S3_TEST_*")
args = parser.parse_args()
binary = args.ravel.resolve(strict=True)
identity = ("--author-name", "Release Fixture", "--author-email", "release@example.test")


@contextmanager
def metadata_only_provider(endpoint, permitted):
    upstream = urlsplit(endpoint)
    assert upstream.scheme == "http" and upstream.hostname in ("127.0.0.1", "localhost")
    assert upstream.port and upstream.path in ("", "/") and upstream.username is None
    observations = []

    class DescriptorsOnly(BaseHTTPRequestHandler):
        def do_GET(self):
            observations.append(self.path)
            if self.path not in permitted:
                self.send_error(404)
                return
            connection = HTTPConnection(upstream.hostname, upstream.port, timeout=20)
            try:
                connection.request("GET", self.path, headers=dict(self.headers))
                response = connection.getresponse()
                body = response.read(8 * 1024 * 1024 + 1)
                assert len(body) <= 8 * 1024 * 1024
                self.send_response(response.status)
                for key, value in response.getheaders():
                    if key.lower() not in {"date", "server", "transfer-encoding", "connection", "content-length"}:
                        self.send_header(key, value)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
            finally:
                connection.close()

        def log_message(self, *_):
            pass

    server = ThreadingHTTPServer(("127.0.0.1", 0), DescriptorsOnly)
    worker = Thread(target=server.serve_forever, daemon=True)
    worker.start()
    try:
        yield f"http://127.0.0.1:{server.server_port}", observations
    finally:
        server.shutdown()
        worker.join()
        server.server_close()

with tempfile.TemporaryDirectory(prefix="ravel-offline-release-compare-") as folder:
    root = Path(folder)
    project = root / "project"
    project.mkdir()

    def r(at, *command, reject=False):
        result = subprocess.run([binary, "--at", at, "--json", *command],
                                capture_output=True, timeout=300)
        if reject:
            assert result.returncode != 0, result
            return
        if result.returncode:
            raise RuntimeError(f"{command!r}: " + result.stderr.decode(errors="replace"))
        return json.loads(result.stdout)

    r(project, "project", "init", "archive-compare-holdout")
    for name, source, git_id in (("codec", args.codec_git, args.codec_commit),
                                 ("engine", args.engine_git, args.engine_commit)):
        owner = root / name
        r(root, "git", "import", source.resolve(strict=True), "--from-commit", git_id,
          "--preserve-signed", "--compact-blobs", "--group-metadata", "--into", owner,
          "--checkout")
        r(project, "project", "component", "add", name, "--repo", owner, "--mount", name)

    engine = root / "engine"
    build = engine / "fixture.toml"
    release = root / "release.toml"
    release.write_text("""
schema=1
migration='none'
[[services]]
name='site'
task='site'
[[services]]
name='reference'
task='reference'
requires=['site']
""")
    r(project, "project", "rollout", "init", "local", "--port", "27191")
    endpoint = None
    bucket = None
    prefix = "offline-release-compare"
    if args.rustfs:
        endpoint = os.environ["RAVEL_S3_TEST_ENDPOINT"]
        bucket = os.environ["RAVEL_S3_TEST_BUCKET"]
        assert urlsplit(endpoint).hostname in ("127.0.0.1", "localhost")
        def remote(url, *command):
            return r(root, "remote", "s3", "--endpoint", url, "--bucket", bucket,
                     "--region", "us-east-1", "--prefix", prefix, *command)
        remote(endpoint, "init")
    endpoints = []
    for ordinal in range(2):
        primary = ("cp codec/qoi.h header.h && cp engine/README.md index.html && "
                   + ("cp codec/qoi.h removed.h" if not ordinal else
                      "printf '\\n<!-- release two -->\\n' >> index.html && "
                      "cp codec/qoi.h added.h && chmod 755 header.h"))
        output = "removed.h" if not ordinal else "added.h"
        build.write_text(f"""
schema=1
name='real-release-compare'
[[tasks]]
name='site'
argv=['/bin/sh','-ec','{primary.replace(chr(39), chr(34))}']
outputs=['header.h','index.html','{output}']
[[tasks]]
name='reference'
directory='codec'
argv=['/bin/cp','qoi.h','index.html']
outputs=['index.html']
""")
        r(engine, "add", "fixture.toml")
        r(engine, "commit", "-m", f"Exact release fixture {ordinal}", *identity)
        opts = () if not endpoints else ("--expect", endpoints[-1]["snapshot"], "--pin", "engine=@")
        snapshot = r(project, "project", "snapshot", "create", *opts)["snapshot"]["id"]
        run = r(project, "pipeline", "run", "fixture.toml", "--snapshot", snapshot,
                "--component", "engine", "--trusted-host")["run"]
        assert run["state"] == "succeeded", run
        previous = () if not endpoints else ("--expect", endpoints[-1]["generation"])
        r(project, "project", "rollout", "promote", "local", release, "--snapshot", snapshot,
          "--run", run["id"], *previous)
        generation = r(project, "project", "rollout", "status", "local")["rollout"]["desired"]
        sealed = root / f"sealed-{ordinal}"
        rep = () if not ordinal else ("--body-bank",)
        receipt = r(project, "project", "rollout", "export-generation", "local", "--generation",
                    generation, "--into", sealed, *rep)["release_archive"]
        manifest = root / f"manifest-{ordinal}"
        manifest.mkdir()
        shutil.copyfile(sealed / "REPRODUCTION.json", manifest / "REPRODUCTION.json")
        endpoints.append({"archive": receipt["id"], "snapshot": snapshot,
                          "generation": generation, "manifest": manifest,
                          "capsule_bytes_omitted": (sealed / "source.rvp").stat().st_size})
        if endpoint:
            remote(endpoint, "release-push", sealed, "--expect", receipt["id"])
        sealed.rename(root / f"offline-release-{ordinal}")

    for owner in ("project", "engine", "codec"):
        (root / owner).rename(root / ("offline-" + owner))
    old, new = endpoints
    command = ("project", "compare-release-archives", old["manifest"], new["manifest"],
               "--expect-before", old["archive"], "--expect-after", new["archive"])
    report = r(root, *command, "--service", "site")["archive_comparison"]
    assert not report["source_verified"] and not report["artifact_bodies_verified"]
    assert report["before"]["snapshot"] == old["snapshot"] and report["after"]["snapshot"] == new["snapshot"]
    assert report["source_content_changed"] and report["pipeline_changed"]
    services = {row["name"]: row for row in report["services"]}
    assert services["site"]["changed"] == ["artifact"]
    assert services["reference"]["status"] == "unchanged" and services["reference"]["affected_by"] == ["site"]
    files = {row["path"]: row["changed"] for row in report["service_output"]["changes"]}
    assert files == {"header.h": ["mode"], "index.html": ["content", "size"],
                     "removed.h": ["removed"], "added.h": ["added"]}
    assert r(root, *command, "--service", "reference")["archive_comparison"]["service_output"]["changes"] == []
    r(root, *command, "--service", "missing", reject=True)
    r(root, "project", "verify-release-archive", old["manifest"], "--expect", old["archive"], reject=True)
    provider = None
    if endpoint:
        descriptors = [f"/{bucket}/{prefix}/release-archives/v1/{row['archive']}" for row in endpoints]
        allowed = [f"/{bucket}/{prefix}/remote.json", *descriptors]
        with metadata_only_provider(endpoint, allowed) as (metadata_url, observed):
            result = remote(metadata_url, "release-compare", old["archive"], new["archive"],
                            "--service", "site")
            assert observed == allowed
            assert result["archive_comparison"] == report
            assert len(result["descriptor_bytes"]) == 2 and all(result["descriptor_bytes"])
            assert result["payload_bytes"] == 0
            provider = {"descriptor_bytes": result["descriptor_bytes"],
                        "metadata_get_requests": len(observed),
                        "release_descriptor_get_requests": len(descriptors),
                        "payload_bytes": result["payload_bytes"]}
    print(json.dumps({
        "engine_git": args.engine_commit, "codec_git": args.codec_commit,
        "capsule_bytes_omitted": sum(row["capsule_bytes_omitted"] for row in endpoints),
        "sender_and_output_or_source_bodies_unavailable": True,
        "both_archive_identities_independently_pinned": True,
        "rustfs_metadata_only": provider,
        "report": report,
    }, sort_keys=True))
