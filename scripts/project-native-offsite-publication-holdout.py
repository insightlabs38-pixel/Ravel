#!/usr/bin/env python3
"""Race exact offsite Project backup publication and recover checked paths."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from hashlib import file_digest, sha256
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
from urllib.parse import urlsplit


def digest(path):
    with path.open("rb") as source:
        return file_digest(source, "sha256").hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ravel", type=Path)
    parser.add_argument("--source", required=True, action="append", metavar="NAME:GIT:PIN:PATH")
    parser.add_argument("--toolchain-file", type=Path, required=True)
    args = parser.parse_args()
    binary = args.ravel.resolve(strict=True)
    endpoint = os.environ["RAVEL_S3_TEST_ENDPOINT"]
    bucket = os.environ["RAVEL_S3_TEST_BUCKET"]
    server = urlsplit(endpoint)
    # These operations deliberately write only to a disposable loopback fixture.
    assert server.scheme == "http" and server.hostname == "127.0.0.1" and server.port
    assert not any((server.path, server.query, server.fragment, server.username))
    assert bucket == "ravel-fixture"
    remote = ("remote", "s3", "--endpoint", endpoint, "--bucket", bucket,
              "--prefix", "native-archive-publication")
    with tempfile.TemporaryDirectory(prefix="ravel-native-offsite-publication-") as directory:
        root = Path(directory)
        project = root / "project"
        project.mkdir()
        scratch = root / "scratch"
        scratch.mkdir()

        def call(at, *words, ok=True):
            result = subprocess.run([binary, "--at", at, "--json", *words],
                                    capture_output=True, check=False, timeout=420)
            if (result.returncode == 0) != ok:
                raise RuntimeError((words, result.stderr.decode(errors="replace")))
            if ok:
                return json.loads(result.stdout)
            return result.stderr.decode(errors="replace")

        call(project, "project", "init", "native-offsite-publication")
        expected = {}
        owners = []
        pins = {}
        for spec in args.source:
            name, source, pin, file = spec.split(":", 3)
            owner = root / name
            call(root, "git", "import", Path(source).resolve(strict=True), "--from-commit",
                 pin, "--into", owner)
            call(project, "project", "component", "add", name, "--repo", owner, "--mount", name)
            native = subprocess.check_output(["git", "-C", source, "show", f"{pin}:{file}"])
            expected[f"{name}/{file}"] = sha256(native).hexdigest()
            owners.append(owner)
            pins[name] = pin

        tool = root / "toolchain"
        tool.mkdir()
        call(tool, "init")
        artifact = args.toolchain_file.resolve(strict=True)
        shutil.copyfile(artifact, tool / "payload")
        call(tool, "add", "payload")
        call(tool, "commit", "-m", "Pin real toolchain bytes independently", "--author-name",
             "Fixture", "--author-email", "fixture@example.test")
        call(project, "project", "component", "add", "toolchain", "--repo", tool,
             "--mount", "toolchain")
        owners.append(tool)
        snapshot = call(project, "project", "snapshot", "create")["snapshot"]["id"]
        framed = root / "ordinary.project"
        receipt = call(project, "project", "bundle-refs", "--into", framed)["exchange"]
        representation = call(root, "project", "inspect-bundle", framed)["project_archive_inspection"]
        assert representation.get("family_framed"), "ordinary backup must choose indexed framing here"
        encoded_bytes = framed.stat().st_size
        assert encoded_bytes > 8 << 20, "fixture must require independently checked parts"
        expected_project = ("--expect-project", receipt["project"])
        pin = (*expected_project, "--expect-snapshot", snapshot)
        push = (*remote, "project-archive-push", framed, "--scratch", scratch)

        refused = call(root, *push, *expected_project, "--expect-snapshot", "12" * 32, ok=False)
        assert "exact Project and Snapshot" in refused and not list(scratch.iterdir())
        lesser = call(root, *push, *pin, "--transfer-byte-budget", str(encoded_bytes), ok=False)
        assert "publication budget" in lesser and not list(scratch.iterdir())
        with ThreadPoolExecutor(max_workers=2) as workers:
            attempts = list(workers.map(
                lambda _: call(root, *push, *pin)["project_archive_publication"], [1, 2],
            ))
        assert sum(report["descriptor_created"] for report in attempts) == 1
        selector = attempts[0]["selector"]
        assert selector.startswith("native:") and selector == attempts[1]["selector"]
        assert attempts[0]["part_count"] > 1 and not list(scratch.iterdir())
        retry = call(root, *push, *pin)["project_archive_publication"]
        assert retry["selector"] == selector and retry["newly_uploaded_bytes"] == 0
        assert not retry["descriptor_created"] and not list(scratch.iterdir())

        offline = root / "offline"
        offline.mkdir()
        for item in [*owners, project, framed]:
            item.rename(offline / item.name)
        buffered = (*remote, "project-archive-check", selector, *pin, "--scratch", scratch)
        full = call(root, *buffered)["project_archive_check"]
        assert full["verification"]["archive"] == receipt
        full_wire = full["fetched_range_bytes"] + full["descriptor_bytes"]
        call(root, *buffered, "--transfer-byte-budget", str(full_wire - 1), ok=False)
        assert call(root, *buffered, "--transfer-byte-budget", str(full_wire))[
            "project_archive_check"] == full
        assert not list(scratch.iterdir())

        into = root / "checked-paths"
        selected = [opt for path in expected for opt in ("--path", path)]
        read = (*remote, "project-archive-paths", selector, *pin, *selected)
        partial = call(root, *read, "--into", into)["project_archive_projection"]
        assert not partial["selection"]["full_archive_verified"]
        assert {path: digest(into / path) for path in expected} == expected
        partial_wire = partial["fetched_range_bytes"] + partial["descriptor_bytes"]
        refused_at = root / "refused-selected"
        call(root, *read, "--into", refused_at, "--transfer-byte-budget",
             str(partial_wire - 1), ok=False)
        assert not refused_at.exists()
        print(json.dumps({
            "inputs": pins,
            "ordinary_backup_selected_framing": True,
            "toolchain_sha256": digest(artifact),
            "binary_sha256": digest(binary),
            "source_repositories_and_local_archive_unavailable": True,
            "exact_independent_git_path_digests": expected,
            "one_descriptor_from_two_writers": True,
            "publication": attempts,
            "retry_uploaded_bytes": retry["newly_uploaded_bytes"],
            "whole_archive_check": full,
            "selected_recovery": partial,
            "selection_wire_bytes": partial_wire,
            "whole_check_wire_bytes": full_wire,
            "one_byte_transfer_refusal_and_clean_scratch": True,
        }, sort_keys=True))


if __name__ == "__main__":
    main()
