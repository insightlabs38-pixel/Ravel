#!/usr/bin/env python3
"""Check an actual pinned Ravel rustdoc site through one immutable artifact."""
import hashlib
import ipaddress
import json
import os
from pathlib import Path
import subprocess
import socket
import time
import uuid
from urllib.parse import urlsplit
from urllib.request import ProxyHandler, Request, build_opener
import sys
import tempfile

binary, source = (Path(value).resolve(strict=True) for value in sys.argv[1:3])
rev = sys.argv[3]
options = sys.argv[4:]
spooled = "--spooled" in options
rustfs = "--rustfs" in options
reference = None
if "--reference-binary" in options:
    i = options.index("--reference-binary")
    reference = Path(options[i + 1]).resolve(strict=True)
    options = options[:i] + options[i + 2:]
assert reference is None or rustfs
previous_paths = [name for name in options if name not in {"--spooled", "--rustfs"}]
assert len(previous_paths) <= 1
previous = Path(previous_paths[0]).resolve(strict=True) if previous_paths else None
cargo_home = Path(os.environ["CARGO_HOME"]).resolve(strict=True)
rustup_home = Path(os.environ["RUSTUP_HOME"]).resolve(strict=True)
cargo = cargo_home / "bin" / "cargo"
assert cargo.is_file()


def run_cli(executable, at, *args):
    process = subprocess.run(
        [executable, "--json", "--at", at, *args], capture_output=True, timeout=480,
    )
    assert process.returncode == 0, process.stderr.decode(errors="replace")
    return json.loads(process.stdout)


def cli(at, *args):
    return run_cli(binary, at, *args)


with tempfile.TemporaryDirectory(prefix="ravel-real-rustdoc-output-") as tmp:
    root = Path(tmp)
    repo = root / "source"
    repo.mkdir()
    with subprocess.Popen(
        ["git", "-C", source, "archive", rev, "Cargo.toml", "Cargo.lock", "src"],
        stdout=subprocess.PIPE,
    ) as archive:
        subprocess.run(["tar", "-x", "-C", repo], stdin=archive.stdout, check=True, timeout=90)
        assert archive.wait(timeout=90) == 0
    doc_flags = " --document-private-items" if spooled else ""
    (repo / "pipeline.toml").write_text(
        "schema = 1\nname = 'ravel-rustdoc'\n[[tasks]]\nname = 'reference'\n"
        + "argv = ['/bin/sh', '-e', '-c', "
        + json.dumps(
            f'"$RAVEL_RUSTDOC_CARGO" doc --locked --offline --no-deps{doc_flags} --target-dir build; '
            """mv build/doc dist; printf '<a href="/dist/ravel/index.html">Ravel reference</a>' >index.html; """
            'LC_ALL=C find dist -type f -print0 | ' 
            'LC_ALL=C sort -z | xargs -0 sha256sum > doc.sha256'
        )
        + "]\noutputs = ['dist/', 'doc.sha256', 'index.html']\ntimeout_seconds = 420\n[tasks.environment]\n"
        + f"CARGO_HOME = {json.dumps(str(cargo_home))}\n"
        + f"RUSTUP_HOME = {json.dumps(str(rustup_home))}\n"
        + f"RAVEL_RUSTDOC_CARGO = {json.dumps(str(cargo))}\n"
        + "RUSTUP_TOOLCHAIN = '1.85.1'\nCARGO_BUILD_JOBS = '2'\n"
        + "CARGO_PROFILE_DEV_DEBUG = '0'\nCARGO_INCREMENTAL = '0'\n",
        encoding="utf-8",
    )
    cli(repo, "init")
    cli(repo, "add", "--recursive", ".")
    cli(repo, "commit", "-m", "Disposable rustdoc holdout", "--author-name", "Fixture",
        "--author-email", "fixture@example.test")
    if previous is not None:
        control = subprocess.run(
            [previous, "--json", "--at", repo, "pipeline", "validate", "pipeline.toml"],
            capture_output=True, timeout=20,
        )
        assert control.returncode != 0, control.stdout
        assert b"portable relative repository path" in control.stderr, control.stderr
        assert not (repo / ".ravel/runtime").exists()
    run = cli(repo, "pipeline", "run", "pipeline.toml", "--trusted-host")["run"]
    assert run["state"] == "succeeded" and run["full_coverage"], run
    artifact = cli(repo, "pipeline", "artifacts", run["id"])["artifacts"][0]["artifact"]
    result = root / "verified"
    cli(repo, "pipeline", "export-artifact", artifact["id"], "--into", result)
    n = 0
    website_bytes = 0
    observed_paths = {"doc.sha256", "index.html"}
    for line in (result / "doc.sha256").read_text(encoding="utf-8").splitlines():
        expected, path = line.split("  ", 1)
        assert path.startswith("dist/")
        assert path not in observed_paths
        observed_paths.add(path)
        body = (result / path).read_bytes()
        assert hashlib.sha256(body).hexdigest() == expected, path
        website_bytes += len(body)
        n += 1
    assert (result / "dist/ravel/index.html").is_file()
    assert n + 2 == len(artifact["entries"]) and n > 128
    assert {entry["path"] for entry in artifact["entries"]} == observed_paths
    assert {str(p.relative_to(result)) for p in result.rglob("*") if p.is_file()} == observed_paths
    def unused_local_port():
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as bound:
            bound.bind(("127.0.0.1", 0))
            return bound.getsockname()[1]

    spool_args = []
    refused_previous_runtime = False
    if spooled:
        assert website_bytes > 32 << 20
        memory_port = unused_local_port()
        cli(repo, "deploy", "init", "memory-control", "--port", str(memory_port))
        control = subprocess.run(
            [binary, "--json", "--at", repo, "deploy", "promote", "memory-control",
             "--run", run["id"], "--task", "reference"],
            capture_output=True, timeout=30,
        )
        assert control.returncode != 0, control.stdout
        assert cli(repo, "deploy", "status", "memory-control")["deployment"]["desired"] is None
        spool_args = ["--spool-budget", str(sum(e["bytes"] for e in artifact["entries"]))]
    port = unused_local_port()
    cli(repo, "deploy", "init", "reference", "--port", str(port), *spool_args)
    if spooled and previous is not None:
        control = subprocess.run(
            [previous, "--json", "--at", repo, "deploy", "status", "reference"],
            capture_output=True, timeout=20,
        )
        assert control.returncode != 0 and b"runtime schema" in control.stderr, control
        refused_previous_runtime = True
    generation = cli(repo, "deploy", "promote", "reference", "--run", run["id"],
                     "--task", "reference")["generation"]["id"]
    with subprocess.Popen(
        [binary, "--at", repo, "deploy", "serve", "reference", "--requests", "1"],
        stdout=subprocess.PIPE, stderr=subprocess.PIPE,
    ) as server:
        try:
            request = Request(f"http://127.0.0.1:{port}/dist/ravel/index.html",
                              headers={"Range": "bytes=0-127"})
            end = time.monotonic() + 10
            while cli(repo, "deploy", "status", "reference")["deployment"]["serving"] != generation:
                assert server.poll() is None and time.monotonic() < end, "verified Rustdoc route did not start"
                time.sleep(0.05)
            with build_opener(ProxyHandler({})).open(request, timeout=5) as response:
                assert response.status == 206
                assert response.read() == (result / "dist/ravel/index.html").read_bytes()[:128]
            assert server.wait(timeout=5) == 0
        finally:
            if server.poll() is None:
                server.terminate()
    remote_transfer = None
    if rustfs:
        address = os.environ["RAVEL_S3_TEST_ENDPOINT"]
        endpoint = urlsplit(address)
        assert endpoint.scheme == "http" and ipaddress.ip_address(endpoint.hostname).is_loopback
        assert not endpoint.username and not endpoint.password and not endpoint.query
        trials = []

        def send(executable, label):
            args = [
                "remote", "s3", "--endpoint", address, "--bucket",
                os.environ["RAVEL_S3_TEST_BUCKET"], "--prefix", "rustdoc-" + uuid.uuid4().hex,
            ]
            run_cli(executable, root, *args, "init")
            start = time.monotonic()
            push = run_cli(executable, repo, *args, "artifact-push", artifact["id"])["artifact_transfer"]
            seconds = time.monotonic() - start
            trials.append({"binary": label, "seconds": round(seconds, 3), "transfer": push})
            return args, push, seconds

        if reference:
            send(reference, "reference")
            args, push, push_seconds = send(binary, "candidate")
            args, push, push_seconds = send(binary, "candidate")
            send(reference, "reference")
            assert all(row["transfer"] == push for row in trials)
        else:
            args, push, push_seconds = send(binary, "candidate")
        # Recover into a fresh output without an open source repository,
        # local Runtime, or the earlier exported artifact directory.
        repo.rename(root / "source-offline")
        result.rename(root / "local-export-offline")
        fetched = root / "from-s3"
        start = time.monotonic()
        receipt = cli(root, *args, "artifact-fetch", artifact["id"], "--into", fetched)
        fetch_seconds = time.monotonic() - start
        recovered = receipt["artifact"]
        assert recovered["id"] == artifact["id"] and recovered["entries"] == artifact["entries"]
        recovered_inventory = hashlib.sha256(
            json.dumps(recovered["entries"], sort_keys=True, separators=(",", ":")).encode()
        ).hexdigest()
        assert not (root / ".ravel").exists()
        selected = {str(p.relative_to(fetched)): hashlib.sha256(p.read_bytes()).hexdigest()
                    for p in fetched.rglob("*") if p.is_file()}
        assert set(selected) == observed_paths
        reference = root / "local-export-offline"
        assert all(hashlib.sha256((reference / p).read_bytes()).hexdigest() == digest
                   for p,digest in selected.items())
        remote_transfer = {
            "exact_files": len(selected),
            "published_artifact": artifact["id"],
            "source_and_local_export_offline": True,
            "no_runtime_received": True,
            "push_seconds": round(push_seconds, 3),
            "fetch_seconds": round(fetch_seconds, 3),
            "push": push,
            "restored_entries_sha256": recovered_inventory,
            "cold_push_trials": trials,
        }
    print(json.dumps({
        "ravel_git_source": rev,
        "artifact": artifact["id"],
        "files_in_rustdoc_site": n,
        "website_bytes": website_bytes,
        "exact_sha256_matches_from_build": True,
        "verified_source": run["history"],
        "loopback_release_generation": generation,
        "served_range_matches_verified_artifact": True,
        "standalone_spool_profile": spooled,
        "previous_reader_refused_spooled_runtime": refused_previous_runtime,
        "rustfs": remote_transfer,
        "previous_reader_refused_tree_before_runtime": previous is not None,
    }, sort_keys=True))
