#!/usr/bin/env bash
# Fixture composes unmodified QOI and zlib source trees through two exact pins.
set -euo pipefail
bin=$(realpath "${1:?Ravel executable}")
middle=$(realpath "${2:?local complete QOI repository}")
middle_source=${3:?QOI commit}
leaf=$(realpath "${4:?local complete zlib repository}")
leaf_pin=${5:?zlib commit}
scratch=$(realpath "${6:?existing scratch directory}")
root=$(mktemp -d "$scratch/ravel-nested-gitlinks.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null GIT_DEFAULT_HASH=sha1
export GIT_AUTHOR_NAME=Fixture GIT_AUTHOR_EMAIL=fixture@example.test
export GIT_COMMITTER_NAME=Fixture GIT_COMMITTER_EMAIL=fixture@example.test
export GIT_AUTHOR_DATE='2026-12-19T10:00:00Z' GIT_COMMITTER_DATE='2026-12-19T10:00:00Z'
git -c protocol.file.allow=always clone --no-local --quiet --no-checkout "$middle" "$root/middle"
git -C "$root/middle" checkout --quiet --detach "$middle_source"
git -C "$root/middle" update-index --add --cacheinfo "160000,$leaf_pin,third-party/zlib"
git -C "$root/middle" -c commit.gpgSign=false commit --quiet -m 'Pin zlib for nested recovery fixture'
middle_pin=$(git -C "$root/middle" rev-parse HEAD)
git -C "$root/middle" -c commit.gpgSign=false commit --quiet --allow-empty -m 'Move donor HEAD beyond the required pin'
git init --quiet --initial-branch=main "$root/parent"
printf '%s\n' 'Independent native parent' >"$root/parent/intent.txt"
git -C "$root/parent" add intent.txt
git -C "$root/parent" update-index --add --cacheinfo "160000,$middle_pin,deps/qoi"
git -C "$root/parent" -c commit.gpgSign=false commit --quiet -m 'Pin exact QOI and its independent leaf'
"$bin" git import "$root/parent" --preserve-gitlinks --into "$root/native" >/dev/null
mv "$root/parent" "$root/parent-offline"
r() { "$bin" --json --at "$root/native" git materialize "$@"; }
if r --bind "deps/qoi=$root/middle" --into "$root/refused" >"$root/refusal" 2>&1; then
    exit 1
fi
test ! -e "$root/refused"
r --bind "deps/qoi/third-party/zlib=$leaf" --bind "deps/qoi=$root/middle"     --into "$root/result" >"$root/receipt"
python3 - "$root" "$middle" "$middle_source" "$middle_pin" "$leaf" "$leaf_pin" <<'PY'
import json
import os
from pathlib import Path
import stat
import subprocess
import sys

root = Path(sys.argv[1])
result = root / "result"
report = json.loads((root / "receipt").read_text())["materialized"]
assert len(report["bindings"]) == 2
assert [(b["path"], b["git_commit"]) for b in report["bindings"]] == [
    ("deps/qoi", sys.argv[4]), ("deps/qoi/third-party/zlib", sys.argv[6])]
assert (root / "parent-offline" / "intent.txt").read_bytes() == (result / "intent.txt").read_bytes()
counts = []
for repo, pin, output in [(sys.argv[2], sys.argv[3], result / "deps/qoi"),
                          (sys.argv[5], sys.argv[6], result / "deps/qoi/third-party/zlib")]:
    listing = subprocess.check_output(["git", "-C", repo, "ls-tree", "-rz", pin])
    count = 0
    for row in filter(None, listing.split(b"\0")):
        meta, name = row.split(b"\t", 1)
        mode, kind, oid = meta.split()
        assert kind == b"blob" and mode in [b"100644", b"100755"]
        expected = subprocess.check_output(["git", "-C", repo, "cat-file", "blob", oid])
        path = output / os.fsdecode(name)
        assert path.read_bytes() == expected
        assert bool(path.stat().st_mode & stat.S_IXUSR) == (mode == b"100755")
        count += 1
    counts.append(count)
assert report["files"] == 1 + sum(counts)
assert sum(f.is_file() for f in result.rglob("*")) == report["files"]
print(json.dumps({"parent_offline": True, "wrong_or_incomplete_scope_refused": True,
                  "qoi_source": sys.argv[3], "qoi_bound_commit": sys.argv[4],
                  "zlib_source": sys.argv[6], "independent_git_files": counts,
                  "receipt": report}, sort_keys=True))
PY
