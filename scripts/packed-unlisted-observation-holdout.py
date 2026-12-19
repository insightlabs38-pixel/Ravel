#!/usr/bin/env python3
"""Compare metadata-only observed unlisted pack accounting on actual native files."""
import csv
import importlib.util
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location(
    "fixture", Path(__file__).with_name("project-compact-holdout.py"))
fixture = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fixture)
base, trial, asset, scratch = [Path(x).resolve(strict=True) for x in sys.argv[1:]]
assert fixture.digest(base) != fixture.digest(trial), "expected distinct audit implementations"
out = csv.writer(sys.stdout, lineterminator="\n")
out.writerow(("phase", "pair", "implementation", "elapsed_ns", "cpu_s", "rss_kib",
              "unregistered_entries", "committed_pack_bytes", "unlisted_file_bytes"))

with tempfile.TemporaryDirectory(dir=scratch, prefix="unlisted-physical-observation-") as tmp:
    root = Path(tmp)
    target, donor, pool = root/"target", root/"donor", root/"pool"
    target.mkdir()
    donor.mkdir()
    fixture.cli(base, root, "pool", "init", pool)
    fixture.cli(base, target, "init", "--pool", pool)
    fixture.cli(base, donor, "init")
    shutil.copyfile(asset, donor/"existing-ravel-build.bin")
    (target/"current").write_bytes(b"committed current native root\n")
    fixture.seed(base, target, ["current"], "observed root")
    fixture.seed(base, donor, ["existing-ravel-build.bin"], "real opaque fixture")

    def create(repo, label, compact=False):
        pack = root/(label+".pack")
        args = ("--compact",) if compact else ()
        fixture.cli(base, repo, "pack", "from-revision", "--into", pack, *args)
        receipt = fixture.cli(base, repo, "pack", "attach", pack)["attachment"]
        return pack, receipt

    _, committed = create(target, "owner-current")
    unlisted = []
    for flavor, compact in (("outside-raw", False), ("outside-compact", True)):
        pack, admitted = create(donor, flavor, compact)
        path = pool/"packs"/(admitted["pack"]+".pack")
        assert not path.exists()
        shutil.copyfile(pack, path)
        unlisted.append(path)
    hidden = pool/"packs"/("f"*64+".pack")
    hidden.mkdir()
    noise = pool/"packs"/"reader-note.txt"
    noise.write_bytes(b"not an ordinary named pack\n")
    bytes_expected = sum(p.stat().st_size for p in unlisted)
    allocated = sum(p.stat().st_blocks*512 for p in unlisted)
    largest = sorted(unlisted, key=lambda p:(-p.stat().st_blocks*512,p.name))[0]
    before = {p.name:fixture.digest(p) for p in unlisted}
    for depth in ("shallow", "deep"):
        expected = None
        flags = ("--deep",) if depth == "deep" else ()
        for pair in range(1, 7):
            arms = (("old", base), ("observation", trial))
            if pair % 2 == 0:
                arms = arms[::-1]
            for label, binary in arms:
                report, wall, cpu, rss = fixture.timed(fixture.command(
                    binary, root, "pool", "audit", pool, *flags))
                audit = report["audit"]
                phys = audit["packed"]
                observed = phys.pop("unlisted_named_packs", None)
                assert phys["committed_files"] == 1
                assert phys["committed_pack_file_bytes"] == committed["bytes"]
                assert phys["unregistered_entries"] == 4
                if label == "observation":
                    assert observed == {
                        "ordinary_files": 2, "unavailable_entries": 1, "file_bytes": bytes_expected,
                        "allocated_bytes": allocated, "largest": {"name": largest.name,
                            "file_bytes": largest.stat().st_size,
                            "allocated_bytes": largest.stat().st_blocks*512},
                    }, observed
                else:
                    assert observed is None
                if expected is not None:
                    assert audit == expected, (depth, pair, label)
                expected = audit
                out.writerow((depth, pair, label, wall, f"{cpu:.6f}", rss,
                              phys["unregistered_entries"], phys["committed_pack_file_bytes"],
                              observed["file_bytes"] if observed else 0))
                sys.stdout.flush()
    assert before == {p.name:fixture.digest(p) for p in unlisted}
    assert hidden.is_dir() and noise.read_bytes() == b"not an ordinary named pack\n"
    print("source SHA256", fixture.digest(asset), "unlisted named files", bytes_expected,
          "allocated bytes", allocated, "largest", largest.name, file=sys.stderr)
