#!/usr/bin/env bash
set -euo pipefail
binary="$(realpath "${1:?usage: git-bridge-outbound-real-holdout.sh RAVEL GIT_SOURCE [WIDE_SCRATCH]}")"
src="$(realpath "${2:?provide a local Git source with a full-holdout branch}")"
wide_scratch="${3:-${TMPDIR:-/tmp}}"
"$binary" git bridge-push --help >/dev/null
cold="$(mktemp -d /tmp/ravel-push-real.XXXXXX)"
live="$(mktemp -d "$wide_scratch"/ravel-native-push-real.XXXXXX)"
trap 'rm -rf -- "$cold" "$live"' EXIT
source_branch=${RAVEL_GIT_BRIDGE_SOURCE_BRANCH:-full-holdout}
tip="$(git --git-dir="$src" rev-parse "refs/heads/$source_branch")"
early="$(git --git-dir="$src" rev-parse "refs/heads/$source_branch~7")"
git init -q --bare --initial-branch=bridge --object-format=sha1 "$cold/target.git"
git --git-dir="$cold/target.git" fetch --quiet --no-tags "$src" "$early:refs/heads/bridge"
"$binary" --json git import "$src" --branch "$source_branch" --preserve-signed --into "$live/native" >"$cold/import.json"
native="$("$binary" --json --at "$live/native" show @ | python3 -c 'import json,sys;print(json.load(sys.stdin)["id"])')"
git --git-dir="$cold/target.git" count-objects -v >"$cold/before"
run() { "$binary" --json --at "$live/native" git bridge-push "$cold/target.git" --branch bridge --expect-native "$native" --expect-git "$early" "$@"; }
if run --plan --object-budget 14261 >"$cold/narrow.out" 2>"$cold/narrow.err"; then
    echo 'Under-budget bridge preview unexpectedly succeeded' >&2
    exit 1
fi
grep -qi budget "$cold/narrow.err"
run --plan --object-budget 14262 >"$cold/plan.json"
git --git-dir="$cold/target.git" count-objects -v >"$cold/after"
cmp "$cold/before" "$cold/after"
test "$(git --git-dir="$cold/target.git" rev-parse HEAD)" = "$early"
run --object-budget 14262 >"$cold/applied.json"
test "$(git --git-dir="$cold/target.git" rev-parse HEAD)" = "$tip"
git --git-dir="$cold/target.git" fsck --full >"$cold/fsck" 2>&1
python3 - "$cold" <<'PY'
from pathlib import Path
import json,sys
p=Path(sys.argv[1])
r={k:json.loads((p/f'{k}.json').read_text())["bridge"] for k in ["plan","applied"]}
assert not r["plan"]["published"] and r["applied"]["published"]
assert r["plan"]["git_tip"]==r["applied"]["git_tip"] and r["applied"]["verified_objects"]==14262
assert 0<r["applied"]["installed_objects"]<=68
r["git_fsck"]="passed"; r["object_budget"]=14262; r["under_budget_refused"]=True; print(json.dumps(r,sort_keys=True))
PY
