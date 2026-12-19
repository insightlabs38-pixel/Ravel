#!/usr/bin/env python3
"""Measure a real local static promotion and idle supervisor wakeups on Linux."""
import argparse
import csv
import http.client
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import time


def changes(pid):
    count = 0
    for path in Path(f"/proc/{pid}/task").glob("*/status"):
        for line in path.read_text().splitlines():
            if line.startswith(("voluntary_ctxt_switches:", "nonvoluntary_ctxt_switches:")):
                count += int(line.split()[1])
    return count


def request(port):
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=2)
    try:
        conn.request("GET", "/")
        response = conn.getresponse()
        assert response.status == 200
        return response.read()
    finally:
        conn.close()


def cell(binary, scratch, idle_seconds):
    with tempfile.TemporaryDirectory(dir=scratch, prefix="ravel-serve-") as directory:
        root = Path(directory)
        base = [binary, "--at", str(root), "--json"]

        def call(*argv):
            return json.loads(subprocess.check_output(base + list(argv)))

        call("init")
        (root / "pipeline.toml").write_text(
            "schema=1\nname='site'\n[[tasks]]\nname='web'\n"
            "argv=['/bin/sh','-c','cp page index.html']\noutputs=['index.html']\n"
        )

        def build(body):
            (root / "page").write_bytes(body)
            call("add", "pipeline.toml", "page")
            call("commit", "-m", body.decode(), "--author-name", "Fixture", "--author-email", "fixture@example.test")
            result = call("pipeline", "run", "pipeline.toml", "--trusted-host")["run"]
            assert result["full_coverage"] and result["state"] == "succeeded"
            return result["id"]

        first, second = b"old immutable content", b"new immutable content"
        old, new = build(first), build(second)
        with socket.socket() as probe:
            probe.bind(("127.0.0.1", 0))
            port = probe.getsockname()[1]
        call("deploy", "init", "demo", "--port", str(port))
        first_generation = call("deploy", "promote", "demo", "--run", old, "--task", "web")["generation"]["id"]
        server = subprocess.Popen(base + ["deploy", "serve", "demo"], stdout=subprocess.PIPE, text=True)
        try:
            assert json.loads(server.stdout.readline())["url"].endswith(f":{port}")
            assert request(port) == first
            before = changes(server.pid)
            time.sleep(idle_seconds)
            delta = changes(server.pid) - before

            promoted = call("deploy", "promote", "demo", "--expect", first_generation, "--run", new, "--task", "web")["generation"]
            start = time.monotonic()
            while True:
                body = request(port)
                if body == second:
                    break
                assert body == first, "partial deployment"
                assert time.monotonic() - start < 2, "timed out waiting for exact generation"
                time.sleep(0.002)
            milliseconds = (time.monotonic() - start) * 1000
            observed = call("deploy", "status", "demo")["deployment"]
            assert observed["serving"] == promoted["id"] == observed["desired"]
            return delta, round(milliseconds, 3), promoted["artifact"]
        finally:
            server.terminate()
            server.wait(timeout=5)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=lambda p: str(Path(p).resolve(strict=True)))
    parser.add_argument("candidate", type=lambda p: str(Path(p).resolve(strict=True)))
    parser.add_argument("scratch", type=lambda p: Path(p).resolve(strict=True))
    parser.add_argument("--rounds", type=int, default=4)
    parser.add_argument("--idle-seconds", type=float, default=2.2)
    args = parser.parse_args()
    if not Path("/proc/self/task").is_dir() or not os.access(args.scratch, os.W_OK):
        parser.error("Linux procfs and a writable scratch directory are required")
    if args.rounds < 2 or args.idle_seconds < 1:
        parser.error("at least two alternating rounds and one idle second are required")
    writer = csv.writer(sys.stdout)
    writer.writerow(("round", "mode", "idle_seconds", "idle_context_switches", "after_promote_ms", "artifact"))
    for round_id in range(args.rounds):
        modes = [("poll", args.baseline), ("event", args.candidate)]
        if round_id % 2:
            modes.reverse()
        rows = [((round_id, mode, args.idle_seconds) + cell(binary, args.scratch, args.idle_seconds))
                for mode, binary in modes]
        assert rows[0][-1] == rows[1][-1], "artifact identity changed"
        writer.writerows(rows)
        sys.stdout.flush()


if __name__ == "__main__":
    main()
