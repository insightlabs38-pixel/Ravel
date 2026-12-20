#!/usr/bin/env python3
"""Paired warm CLI measurements of Git and Ravel on the same actual history."""
import argparse
import csv
import hashlib
import json
import os
import shutil
from pathlib import Path
import subprocess
import sys
import tempfile
import time

ENV = {**os.environ, "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull,
       "LC_ALL": "C", "GIT_TERMINAL_PROMPT": "0"}


def run(cmd):
    return subprocess.run(cmd, env=ENV, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                          check=True).stdout


def pairs(rounds, commands, validate, write, family, operation, systems=("git", "ravel")):
    for i in range(rounds):
        if len(systems) == 3:  # Six runs use every order, not just every leading arm.
            from itertools import permutations
            order = tuple(permutations(systems))[i % 6]
        else:
            order = systems if i % 2 == 0 else systems[::-1]
        for whose in order:
            started = time.perf_counter_ns()
            data = run(commands(whose, i))
            duration = time.perf_counter_ns() - started
            checked = validate(whose, i, data)
            write.writerow((family, operation, i + 1, whose, duration, len(data), checked))
            sys.stdout.flush()


def relative_list(output):
    return [name.decode() for name in output.split(b"\0") if name]


def numstat_paths(output):
    return {row.split(b"\t", 2)[2].decode() for row in output.split(b"\0") if row}


def stat_paths(report):
    paths = set()
    for row in json.loads(report)["paths"]:
        paths.add(row["path"])
        if row.get("prior_path"):
            paths.add(row["prior_path"])
    return paths


def changed_git(output):
    return {row[3:].decode(): row[:2].decode() for row in output.split(b"\0") if row}


def changed_ravel(output):
    codes = {None: " ", "modified": "M", "deleted": "D", "added": "A", "type_changed": "T"}
    return {row["path"]: codes[row["staged"]] + codes[row["working"]]
            for row in json.loads(output)["paths"]}


def exported_files(root, paths):
    h = hashlib.sha256()
    for path in paths:
        f = root / path
        name = path.encode()
        if f.is_symlink() or not f.is_file():
            raise RuntimeError(f"not ordinary: {path}")
        with f.open("rb") as handle:
            h.update(len(name).to_bytes(4, "big"))
            h.update(name)
            h.update(hashlib.file_digest(handle, "sha256").digest())
            h.update(bytes([bool(f.stat().st_mode & 0o111)]))
    return h.hexdigest()


def measure(source, revision, pin, binary, scratch, rounds, compare_packed):
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow(("family", "operation", "round", "system", "elapsed_ns",
                     "stdout_bytes", "checked_rows_or_digest"))
    with tempfile.TemporaryDirectory(prefix="ravel-matched-", dir=scratch) as tmp:
        root = Path(tmp)
        git_root, native, remote, work, exported = [root / n for n in
                                                    ("git", "native", "remote", "work", "roundtrip")]
        g = lambda *args: ["git", "-C", str(git_root), *args]
        r = lambda where, *args: [str(binary), "--at", str(where), "--json", *args]
        git_source = ["git", "-C", str(source)]
        source_tip = run([*git_source, "rev-parse", f"{pin or revision}^{{commit}}"]).strip()
        base = run([*git_source, "rev-parse", f"{source_tip.decode()}~16"]).strip()
        print(f"source_tip={source_tip.decode()} base={base.decode()} git={run(['git','--version']).decode().strip()} ravel_sha256={hashlib.sha256(binary.read_bytes()).hexdigest()} fs={run(['findmnt','-n','-o','FSTYPE','-T',str(root)]).decode().strip()}", file=sys.stderr)
        run(["git", "-c", "protocol.file.allow=always", "clone", "--no-local", "--single-branch",
             "--no-tags", "--quiet", "-b", revision, str(source), str(git_root)])
        checkout = "ravel-holdout-pin"
        run(g("switch", "-C", checkout, source_tip.decode()))
        if revision != checkout:
            run(g("branch", "-D", revision))
        run(g("remote", "remove", "origin"))
        run(g("reflog", "expire", "--expire=now", "--all"))
        run(g("gc", "--prune=now", "--quiet"))
        assert run(g("rev-parse", "HEAD")).strip() == source_tip
        run(g("branch", "measure-base", base.decode()))
        run(r(root, "git", "import", str(git_root), "--into", str(native)))
        run(r(native, "git", "export", "--algorithm", run(g("rev-parse", "--show-object-format")).decode().strip(), "--into", str(exported)))
        assert run(["git", "-C", str(exported), "rev-parse", "HEAD"]).strip() == source_tip
        assert run(["git", "-C", str(exported), "rev-parse", "refs/heads/measure-base"]).strip() == base
        run(["git", "-C", str(exported), "fsck", "--strict"])
        shutil.rmtree(exported)
        run(r(root, "remote", "init", str(remote)))
        run(r(native, "remote", "push", str(remote), "--from", "@", "--branch", "main"))
        run(r(root, "remote", "clone", str(remote), "--branch", "main", "--into", str(work)))

        def git_history():
            return g("log", "--first-parent", "-n", "200", "--format=%B%x00", "HEAD")

        def ravel_history(where=work, *args):
            return r(where, "log", "--limit", "200", *args)

        expected_log = [m.strip(b"\n") for m in run(git_history()).split(b"\0") if m.strip(b"\n")]
        native_first = json.loads(run(ravel_history()))["commits"][0]["id"]
        exact = relative_list(run(g("ls-files", "-z")))
        digest = exported_files(git_root, exact)
        assert exported_files(work, exact) == digest
        expected_objects = json.loads(run(r(work, "verify", "--deep")))["verification"]["objects"]

        def inventory(path):
            files = set()
            for folder, dirs, names in os.walk(path):
                if Path(folder) == path:
                    dirs[:] = [d for d in dirs if d not in (".git", ".ravel")]
                for name in names:
                    files.add((Path(folder) / name).relative_to(path).as_posix())
            return files
        def verify_log(who, _, data):
            history = ([m.strip(b"\n") for m in data.split(b"\0") if m.strip(b"\n")] if who == "git"
                       else [bytes(row["message_bytes"]).strip(b"\n") for row in json.loads(data)["commits"]])
            assert history == expected_log
            return len(history)
        def verify_clone(who, i, raw):
            destination = root / f"clone-{i}-{who}"
            assert inventory(destination) == set(exact)
            assert exported_files(destination, exact) == digest
            if who == "git":
                assert run(["git", "-C", str(destination), "rev-parse", "HEAD"]).strip() == source_tip
                run(["git", "-C", str(destination), "fsck", "--strict"])
            else:
                assert json.loads(run(r(destination, "log", "--limit", "1")))["commits"][0]["id"] == native_first
                assert json.loads(run(r(destination, "verify", "--deep")))["verification"]["objects"] == expected_objects
                if who == "ravel-packed":
                    receipt = json.loads(raw)
                    assert receipt["pack"]["entries"] > 0 and receipt["metadata_pack"]["records"] > 0
            marker = destination / (".git" if who == "git" else ".ravel")
            alloc = int(run(["du", "-s", "-B1", str(marker)]).split()[0])
            print(f"clone_metadata_bytes arm={who} round={i+1} bytes={alloc}", file=sys.stderr)
            # Keep peak storage within one fresh physical checkout.
            shutil.rmtree(destination)
            return digest

        def clone(who, i):
            dest = root / f"clone-{i}-{who}"
            if who == "git":
                return ["git", "-c", "protocol.file.allow=always", "clone", "--no-local",
                        "--quiet", "--no-tags", "-b", checkout, str(git_root), str(dest)]
            flags = ("--packed",) if who == "ravel-packed" else ()
            return r(root, "remote", "clone", str(remote), "--branch", "main", "--into", str(dest), *flags)

        pairs(rounds, lambda who, _: git_history() if who == "git" else ravel_history(),
              verify_log, writer, "actual", "first_parent_log_200")

        git_diff = g("diff", "--no-renames", "--numstat", "-z", "measure-base", "HEAD")
        ravel_diff = r(native, "diff", "--stat", "--from", "measure-base", "--to", "@")
        expected_diff = numstat_paths(run(git_diff))
        def verify_diff(who, _, data):
            paths = numstat_paths(data) if who == "git" else stat_paths(data)
            assert paths == expected_diff
            return len(paths)
        pairs(rounds, lambda who, _: git_diff if who == "git" else ravel_diff,
              verify_diff, writer, "actual", "revision_diff_stat")

        git_status = g("--no-optional-locks", "status", "--porcelain=v1", "-uno", "-z")
        ravel_status = r(work, "status", "--tracked-only")
        for condition in ("clean", "dirty"):
            changed = ["src/main.rs", "src/repository.rs", "Cargo.toml"] if condition == "dirty" else []
            for folder in (git_root, work):
                for path in changed:
                    with (folder / path).open("ab") as handle:
                        handle.write(b"\n# fixed benchmark edit\n")
            expected = {path: " M" for path in changed}
            def verify_status(who, _, data):
                found = changed_git(data) if who == "git" else changed_ravel(data)
                assert found == expected
                return len(found)
            pairs(rounds, lambda who, _: git_status if who == "git" else ravel_status,
                  verify_status, writer, "actual", f"tracked_status_{condition}")
        for name, path, marker in (("git", git_root, ".git"), ("ravel", work, ".ravel")):
            metadata = path / marker
            print(f"{name}_fresh_metadata_allocated={run(['du','-s','-B1',str(metadata)]).split()[0].decode()}", file=sys.stderr)
        shutil.rmtree(work)
        shutil.rmtree(native)
        clone_arms = ("git", "ravel", "ravel-packed") if compare_packed else ("git", "ravel")
        pairs(rounds, clone, verify_clone, writer, "actual", "fresh_clone", clone_arms)


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("source", type=Path)
    ap.add_argument("revision", help="actual source branch, pinned by its verified tip")
    ap.add_argument("ravel", type=Path)
    ap.add_argument("scratch", type=Path)
    ap.add_argument("--rounds", type=int, default=6)
    ap.add_argument("--pin", help="replay this exact ancestor of the supplied source branch")
    ap.add_argument("--compare-packed", action="store_true",
                    help="include the explicit grouped packed native receiver")
    a = ap.parse_args()
    if a.rounds < 4:
        ap.error("at least four alternated rounds are required")
    if a.compare_packed and a.rounds % 6:
        ap.error("packed three-arm comparisons require complete six-order blocks")
    try:
        measure(a.source.resolve(), a.revision, a.pin, a.ravel.resolve(), a.scratch.resolve(), a.rounds, a.compare_packed)
    except subprocess.CalledProcessError as exc:
        sys.stderr.buffer.write(exc.stderr)
        raise


if __name__ == "__main__":
    main()
