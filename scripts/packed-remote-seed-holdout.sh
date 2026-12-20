#!/usr/bin/env bash
# Populate a new native remote from one exact repository without a worktree.
set -euo pipefail
test "$#" -eq 4 || { echo 'Usage: packed-remote-seed-holdout.sh RAVEL LOCAL_GIT EXACT_REVISION SCRATCH' >&2; exit 2; }
bin=$(realpath "$1")
source=$(realpath "$2")
tip=$(git -C "$source" rev-parse --verify "$3^{commit}")
algorithm=$(git -C "$source" rev-parse --show-object-format)
d=$(mktemp -d "$(realpath "$4")/ravel-remote-seed.XXXXXX")
trap 'rm -rf -- "$d"' EXIT
git -C "$source" rev-list --parents "$tip" >"$d/original.parents"
"$bin" --json git import "$source" --preserve-signed --preserve-encoding     --preserve-gitlinks --compact-blobs --group-metadata --from-commit "$tip"     --into "$d/native" >"$d/import.json"
native_tip=$("$bin" --json --at "$d/native" git map "$tip" |
    python3 -c 'import json,sys;print(json.load(sys.stdin)["native"])')
if "$bin" --json remote init "$d/refused" --seed "$d/native" --seed-commit "$native_tip"     --byte-budget 1 >"$d/refused.stdout" 2>"$d/refused.stderr"; then
    echo 'Unexpected publication of a remote from an undersized budget.' >&2; exit 1
fi
test ! -e "$d/refused"
grep -q 'decoded byte budget' "$d/refused.stderr"
"$bin" --json remote init "$d/remote" --seed "$d/native" --seed-commit "$native_tip"     --byte-budget 2147483648 >"$d/seed.json"
mv "$d/native" "$d/offline-source"
"$bin" --json remote clone "$d/remote" --expect-head "$native_tip"     --packed --no-checkout --byte-budget 2147483648 --into "$d/clone" >"$d/clone.json"
"$bin" --json --at "$d/clone" verify --deep >"$d/verify.json"
"$bin" --at "$d/clone" git export --algorithm "$algorithm" --into "$d/returned.git" >/dev/null
test "$(git -C "$d/returned.git" rev-parse HEAD)" = "$tip"
git -C "$d/returned.git" rev-list --parents HEAD >"$d/returned.parents"
cmp "$d/original.parents" "$d/returned.parents"
git -C "$d/returned.git" fsck --strict
python3 - "$d" "$tip" "$native_tip" "$algorithm" <<'PY'
import json, sys
from pathlib import Path
d, git_tip, native_tip, algorithm = Path(sys.argv[1]), *sys.argv[2:]
def load(file):
    return json.loads((d / (file + ".json")).read_text())
seed, clone, check = load("seed")["seed"], load("clone"), load("verify")["verification"]
assert seed["bundle"]["commit"] == clone["transfer"]["commit"] == native_tip
assert seed["bundle"]["payload_bytes"] == clone["transfer"]["payload_bytes"]
assert check["deep"] and check["branches"] == 1
assert list(row.name for row in (d / "remote/data").iterdir()) == [".ravel"]
assert list(row.name for row in (d / "clone").iterdir()) == [".ravel"]
print(json.dumps({"git_tip": git_tip, "native_tip": native_tip, "algorithm": algorithm,
                  "objects": seed["bundle"]["objects"], "commits": check["objects"]["commits"],
                  "decoded_bytes": seed["bundle"]["payload_bytes"], "offline_source": True,
                  "under_budget_no_destination": True, "strict_git_reexport": True}, sort_keys=True))
PY
