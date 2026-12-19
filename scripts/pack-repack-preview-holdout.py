#!/usr/bin/env python3
"""Check additive repack previews and actual output on real Git-derived inputs."""
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile

tool, donor, scratch = [Path(p).resolve(strict=True) for p in sys.argv[1:]]
pin = "4ee6dbe422f05025a26388a8a863ba4b99e43bb7"
git = ["git", "--git-dir", donor]
assert subprocess.check_output([*git, "rev-parse", "compat-holdout"]).decode().strip() == pin
payload = [(subprocess.check_output([*git, "show", f"{pin}:{name}"]) + bytes([10 + i]) * 262_144)
           for i, name in enumerate(("Cargo.toml", "README.md"))]

with tempfile.TemporaryDirectory(dir=scratch, prefix="ravel-preview-repack-") as tmp:
    top = Path(tmp)
    evidence = {}
    for mode in ("raw", "compact"):
        root = top / mode
        root.mkdir()

        def cli(*args, fails=False):
            result = subprocess.run([tool, "--json", "--at", root, *map(str, args)],
                                    capture_output=True)
            assert (result.returncode != 0) == fails, (args, result.stdout, result.stderr)
            return None if fails else json.loads(result.stdout)

        cli("init")
        ids = []
        blobs = []
        for i, body in enumerate(payload):
            (root / "source").write_bytes(body)
            cli("add", "source")
            (delta,) = cli("diff", "--staged", "--stat")["paths"]
            assert delta["path"] == "source" and isinstance(delta["after"], str)
            blobs.append(delta["after"])
            cli("commit", "-m", f"real donor source fixture {i}", "--author-name", "Fixture",
                "--author-email", "fixture@example.invalid")
            pack = top / f"{mode}-{i}.pack"
            cli("pack", "create", blobs[-1], "--into", pack)
            ids.append(cli("pack", "attach", pack)["attachment"]["pack"])
        catalog = root / ".ravel/pool/packs"
        assert (catalog / "state.sqlite").is_file(), catalog
        files = [catalog / f"{source}.pack" for source in ids]
        ref = cli("show", "@")
        options = ("pack", "repack", "--from", ids[0], "--from", ids[1])
        if mode == "compact":
            options += ("--compact",)

        def files_in_root():
            return {f.relative_to(root).as_posix(): hashlib.sha256(f.read_bytes()).hexdigest()
                    for f in root.rglob("*") if f.is_file()}

        unchanged = files_in_root()
        preview = cli(*options, "--dry-run")["preview"]
        assert preview["would_repack"] and preview["source_files_verified"]
        assert preview["records"] == 2
        assert preview["payload_bytes"] == sum(map(len, payload))
        assert preview["source_file_bytes"] == sum(f.stat().st_size for f in files)
        assert files_in_root() == unchanged

        source = files[0]
        saved = source.read_bytes()
        changed = bytearray(saved)
        changed[len(changed) // 2] ^= 1
        source.write_bytes(changed)
        damaged_state = files_in_root()
        cli(*options, "--dry-run", fails=True)
        assert files_in_root() == damaged_state
        source.write_bytes(saved)

        assert len(preview["plan_id"]) == 64
        wrong = (("pack", "repack", "--from", ids[0], "--from", ids[1]) if mode == "compact"
                 else (*options, "--compact"))
        cli(*wrong, "--expect-plan", preview["plan_id"], fails=True)
        assert files_in_root() == unchanged
        repacked = cli(*options, "--expect-plan", preview["plan_id"])["repacking"]
        target = catalog / f'{repacked["target"]}.pack'
        assert target.is_file() and target not in files
        actual = target.stat().st_size
        assert actual == repacked["newly_registered_bytes"]
        assert actual <= preview["replacement_file_upper_bound_bytes"]
        if mode == "raw":
            assert actual == preview["replacement_file_upper_bound_bytes"]
        else:
            assert actual < preview["replacement_file_upper_bound_bytes"]
        for i, (blob, raw) in enumerate(zip(blobs, payload)):
            output = top / f"exact-{mode}-{i}"
            cli("pack", "extract", target, blob, "--into", output)
            assert output.read_bytes() == raw
        # Verify original copies and ref identity are intact, not just readable through a new route.
        assert all(hashlib.sha256(f.read_bytes()).hexdigest() == unchanged[f.relative_to(root).as_posix()]
                   for f in files)
        assert cli("show", "@") == ref
        cli("verify", "--deep")
        before_repeat = files_in_root()
        repeat = cli(*options, "--dry-run")["preview"]
        assert not repeat["would_repack"] and not repeat["source_files_verified"]
        assert repeat["replacement_file_upper_bound_bytes"] == 0
        assert files_in_root() == before_repeat
        cli(*options, "--expect-plan", preview["plan_id"], fails=True)
        assert files_in_root() == before_repeat
        evidence[mode] = {"planned_file_upper_bound": preview["replacement_file_upper_bound_bytes"],
                          "actual_file_bytes": actual, "source_file_bytes": preview["source_file_bytes"],
                          "records": preview["records"], "preview_wrote_no_files": True,
                          "corrupt_source_refused": True, "original_pack_bytes_and_ref_unchanged": True,
                          "exact_guard_accepted_and_stale_refused": True}
    print(json.dumps({"fixture_git": pin, "modes": evidence}, sort_keys=True))
