#!/usr/bin/env python3
"""Paired real protected Project release promotion and exact static HTTP reads."""
import argparse
import csv
import hashlib
import http.client
import json
import os
import resource
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path


def child_cpu():
    r = resource.getrusage(resource.RUSAGE_CHILDREN)
    return r.ru_utime + r.ru_stime


def http_get(port, target):
    c = http.client.HTTPConnection("127.0.0.1", port, timeout=1)
    try:
        c.request("GET", target)
        response = c.getresponse()
        result = (response.status, response.read())
        return result
    finally:
        c.close()


def call(binary, location, *argv):
    return json.loads(subprocess.check_output(
        [binary, "--at", str(location), "--json", *argv], stderr=subprocess.PIPE))


def fixture(binary, root, count, size, kind):
    app = root / "app"
    project = root / "project"
    app.mkdir()
    project.mkdir()
    call(binary, app, "init")
    call(binary, project, "project", "init", "routes")
    payload = bytes(range(256)) * (size // 256) if size >= 256 else b"short asset"
    (app / "asset").write_bytes(payload)
    index = f"<title>Verified {kind}</title>\n".encode()
    (app / "page").write_bytes(index)
    outputs = ["index.html"] + [f"assets/{i:03}/payload.bin" for i in range(count)]
    commands = ["cp app/page index.html"]
    for path in outputs[1:]:
        commands.append(f"mkdir -p {Path(path).parent}; cp app/asset {path}")
    (app / "work.toml").write_text(
        "schema=1\nname='routes'\n[[tasks]]\nname='site'\nargv="
        + json.dumps(["/bin/sh", "-ec", "; ".join(commands)])
        + "\noutputs=" + json.dumps(outputs) + "\n"
    )
    call(binary, app, "add", "asset", "page", "work.toml")
    call(binary, app, "commit", "-m", "Publish exact site inputs",
         "--author-name", "Fixture", "--author-email", "fixture@example.test")
    call(binary, project, "project", "component", "add", "app",
         "--repo", str(app), "--mount", "app")
    pipeline = call(binary, app, "pipeline", "validate", "work.toml")["pipeline"]
    manifest = call(binary, project, "project", "manifest")["manifest_id"]
    config = subprocess.check_output(
        [binary, "--at", str(project), "project", "manifest"], text=True)
    policy = root / "project.toml"
    policy.write_text(f'required_pipeline = "{pipeline}"\n' + config)
    call(binary, project, "project", "apply", str(policy), "--expect", manifest)
    proposal = call(binary, project, "project", "snapshot", "prepare")["intent"]["operation"]
    run = call(binary, project, "pipeline", "run", "work.toml", "--proposal", proposal,
               "--component", "app", "--trusted-host")["run"]
    assert run["state"] == "succeeded" and run["full_coverage"]
    call(binary, project, "project", "snapshot", "attest", proposal, "--run", run["id"])
    snapshot = call(binary, project, "project", "snapshot", "resume", proposal)["snapshot"]["id"]
    return project, snapshot, run["id"], payload, index, outputs[-1]


def cell(binary, project, spec, name, snapshot, run, routes, asset, page, path):
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]
    call(binary, project, "project", "rollout", "init", name, "--port", str(port))
    begin_cpu, begin_time = child_cpu(), time.monotonic()
    generation = call(binary, project, "project", "rollout", "promote", name, str(spec),
                      "--snapshot", snapshot, "--run", run)["generation"]
    elapsed, cpu = (time.monotonic() - begin_time) * 1e3, (child_cpu() - begin_cpu) * 1e3
    base = [binary, "--at", str(project), "project", "rollout"]
    receipts = hashlib.sha256()
    process = subprocess.Popen(base + ["serve", name, "--requests", str(len(routes) * 2)],
                               stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    try:
        deadline = time.monotonic() + 5.0
        for route in routes:
            for pathname, expected in [("index.html", page), (path, asset)]:
                target = f"/{route}/{pathname}"
                while True:
                    try:
                        status, received = http_get(port, target)
                        break
                    except (ConnectionError, TimeoutError, OSError):
                        assert time.monotonic() < deadline
                        time.sleep(0.005)
                assert status == 200 and received == expected, (route, status)
                receipts.update(received)
        output, errors = process.communicate(timeout=5)
        assert process.returncode == 0, (output, errors)
    finally:
        if process.poll() is None:
            process.terminate()
            process.wait(timeout=10)
    status = call(binary, project, "project", "rollout", "status", name)["rollout"]
    assert status["desired"] == status["serving"] == generation["id"]
    return elapsed, cpu, generation["release"], receipts.hexdigest()


def main():
    args = argparse.ArgumentParser(description=__doc__)
    args.add_argument("stock", type=lambda p: str(Path(p).resolve(strict=True)))
    args.add_argument("candidate", type=lambda p: str(Path(p).resolve(strict=True)))
    args.add_argument("scratch", type=lambda p: Path(p).resolve(strict=True))
    args.add_argument("--rounds", type=int, default=8)
    a = args.parse_args()
    writer = csv.writer(sys.stdout)
    writer.writerow("family round mode milliseconds cpu_ms release body_sha256".split())
    for family, count, size, mounts in [("wide", 63, 65536, 8), ("tiny", 1, 11, 1),
                                        ("tiny-repeated", 1, 11, 32)]:
        with tempfile.TemporaryDirectory(dir=a.scratch, prefix="release-check-") as scratch:
            root = Path(scratch)
            project, snapshot, run, body, page, last = fixture(a.stock, root, count, size, family)
            routes = [f"route-{i:02}" for i in range(mounts)]
            spec = root / "release.toml"
            spec.write_text("schema=1\nmigration='none'\n" + "".join(
                f"[[services]]\nname='{name}'\ntask='site'\n" for name in routes))
            for i in range(a.rounds):
                arms = [("before", a.stock), ("after", a.candidate)]
                if i % 2:
                    arms.reverse()
                rows = []
                for mode, binary in arms:
                    elapsed, cpu, release, sha = cell(binary, project, spec, f"r-{i}-{mode[0]}",
                                                       snapshot, run, routes, body, page, last)
                    rows.append((family, i, mode, round(elapsed, 3), round(cpu, 3), release, sha))
                assert rows[0][5:] == rows[1][5:], rows
                writer.writerows(rows)
                sys.stdout.flush()


if __name__ == "__main__":
    main()
