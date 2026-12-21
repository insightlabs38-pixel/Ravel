#!/usr/bin/env python3
"""Compare loose and adaptive Git refs while holding the verified object format fixed."""
import argparse
from hashlib import file_digest
import json
from pathlib import Path
import resource
import shutil
from statistics import median
import subprocess
import tempfile
from time import perf_counter

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("baseline", type=Path)
p.add_argument("candidate", type=Path)
p.add_argument("source", type=Path)
p.add_argument("git_pin")
p.add_argument("--widths", type=int, nargs="+", default=[64, 1024, 32768])
p.add_argument("--pairs", type=int, default=3)
p.add_argument("--raw-jsonl", type=Path)
a = p.parse_args()
old, new, source = (path.resolve(strict=True) for path in (a.baseline, a.candidate, a.source))
def digest(path):
    with path.open("rb") as data:
        return file_digest(data, "sha256").hexdigest()


digests = {"before": digest(old), "after": digest(new)}
format_id = subprocess.check_output(
    ["git", "-C", source, "rev-parse", "--show-object-format"], text=True, timeout=30
).strip()


def run(*cmd, input=None, file_limit=False, check=True):
    # The export process alone gets a low descriptor limit; Git input
    # setup is not part of the comparison.
    preexec = None
    if file_limit:
        def restrict():
            _, hard = resource.getrlimit(resource.RLIMIT_NOFILE)
            resource.setrlimit(resource.RLIMIT_NOFILE, (min(512, hard) if hard != resource.RLIM_INFINITY else 512, hard))
        preexec = restrict
    result = subprocess.run(cmd, input=input, capture_output=True, timeout=240, preexec_fn=preexec)
    if check and result.returncode:
        raise RuntimeError(f"{list(map(str, cmd))}: {result.stderr.decode(errors='replace')}")
    return result


def git(repo, *cmd, input=None):
    return run("git", "-C", repo, *cmd, input=input).stdout


def measure_layout(root):
    files = []
    if (root / "packed-refs").is_file():
        files.append(root / "packed-refs")
    files += [p for p in (root / "refs").rglob("*") if p.is_file()]
    return {"ref_files": len(files), "allocated_ref_bytes": sum(p.stat().st_blocks * 512 for p in files)}


with tempfile.TemporaryDirectory(prefix="ravel-packed-refs-holdout-") as tmp:
    root = Path(tmp)
    receipts = []
    for width in a.widths:
        assert 8 <= width <= 65536
        work = root / str(width)
        work.mkdir()
        donor = work / "donor.git"
        run("git", "init", "--quiet", "--bare", "--initial-branch=main",
            "--ref-format=reftable", "--object-format", format_id, donor)
        git(donor, "fetch", "--quiet", "--no-tags", source, a.git_pin)
        exact = git(donor, "rev-list", "--first-parent", "--max-count=8", a.git_pin).decode().splitlines()
        assert len(exact) == 8
        rows = [f"create refs/heads/main {a.git_pin}"]
        for n in range(width - 2):
            group = "tags" if n % 11 == 0 else "heads"
            rows.append(f"create refs/{group}/review-{n % 71:02}/pick-{n:06} {exact[n % len(exact)]}")
        git(donor, "update-ref", "--stdin", input=("\n".join(rows) + "\n").encode())
        run("git", "-C", donor, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
            "tag", "-a", "reviewed-release", "-m", "Exact reviewed annotation", exact[-1])
        expect = git(donor, "for-each-ref", "--format=%(refname) %(objectname)")
        tag = git(donor, "rev-parse", "refs/tags/reviewed-release^{}")
        assert len(expect.splitlines()) == width
        native = work / "native"
        run(old, "--at", work, "git", "import", donor, "--reftable", "--into", native,
            "--ref-budget", str(width), "--compact-blobs", "--group-metadata")
        donor.rename(work / "donor-offline.git")
        rows = []
        for pair in range(a.pairs):
            formats = {}
            for label, binary in ((("before", old), ("after", new))
                                  if pair % 2 == 0 else (("after", new), ("before", old))):
                into = work / f"{pair}-{label}"
                start = perf_counter()
                exported = run(binary, "--json", "--at", native, "git", "export", "--packed",
                               "--algorithm", format_id, "--ref-budget", str(width), "--into", into)
                elapsed = perf_counter() - start
                report = json.loads(exported.stdout)["export"]
                if label == "after":
                    assert (report.get("ref_storage") == "packed-refs") == (width >= 1024)
                assert report["object_storage"] == "pack"
                assert git(into, "for-each-ref", "--format=%(refname) %(objectname)") == expect
                assert git(into, "rev-parse", "HEAD").decode().strip() == a.git_pin
                assert git(into, "rev-parse", "refs/tags/reviewed-release^{}") == tag
                git(into, "fsck", "--full", "--strict")
                formats[label] = {"wall_seconds": elapsed, "logical_objects": report["objects"],
                                  **measure_layout(into)}
                shutil.rmtree(into)
            assert formats["before"]["logical_objects"] == formats["after"]["logical_objects"]
            rows.append(formats)
            if a.raw_jsonl:
                with a.raw_jsonl.open("a", encoding="utf-8") as log:
                    log.write(json.dumps({"format": format_id, "refs": width, "pair": pair,
                                          "binaries": digests, **formats}, sort_keys=True) + "\n")
        low = work / "reduced-descriptors"
        run(new, "--json", "--at", native, "git", "export", "--packed", "--algorithm", format_id,
            "--ref-budget", str(width), "--into", low, file_limit=True)
        assert git(low, "for-each-ref", "--format=%(refname) %(objectname)") == expect
        git(low, "fsck", "--full", "--strict")
        shutil.rmtree(low)
        loose_fd_control = False
        if width == 1024:
            # The filesystem compatibility profile also avoids thousands
            # of simultaneous file locks, not merely the new packed mode.
            run(new, "--at", native, "git", "export", "--loose", "--algorithm", format_id,
                "--ref-budget", str(width), "--into", low, file_limit=True)
            assert not (low / "packed-refs").exists()
            assert git(low, "for-each-ref", "--format=%(refname) %(objectname)") == expect
            git(low, "fsck", "--full", "--strict")
            loose_fd_control = True
        release = {
            "refs": width, "samples": rows,
            "median_before_seconds": median(p["before"]["wall_seconds"] for p in rows),
            "median_after_seconds": median(p["after"]["wall_seconds"] for p in rows),
            "all_exact_git_refs_and_peeled_tag": True, "cold_donor_offline": True,
            "git_fsck_strict_every_export": True, "candidate_control_descriptor_limit": 512,
            "explicit_loose_low_fd_control": loose_fd_control,
        }
        receipts.append(release)
        shutil.rmtree(work)
    print(json.dumps({"git_pin": a.git_pin, "format": format_id,
                      "git_version": run("git", "--version").stdout.decode().strip(),
                      "binaries_sha256": digests, "measurements": receipts}, sort_keys=True))
