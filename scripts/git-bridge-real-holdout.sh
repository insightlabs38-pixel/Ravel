#!/usr/bin/env bash
set -euo pipefail
binary="$(realpath "${1:?usage: git-bridge-real-holdout.sh RAVEL GIT_SOURCE [WIDE_SCRATCH]}")"
source_repo="$(realpath "${2:?provide a local Git source with a full-holdout branch}")"
wide_scratch="${3:-${TMPDIR:-/tmp}}"
"$binary" git bridge-fetch --help >/dev/null
cold=$(mktemp -d /tmp/ravel-git-bridge-packed.XXXX)
live=$(mktemp -d "$wide_scratch"/ravel-git-bridge-target.XXXX)
trap 'rm -rf -- "$cold" "$live"' EXIT
git init -q --bare --object-format=sha1 "$cold/source.git"
tip="$(git --git-dir="$source_repo" rev-parse refs/heads/full-holdout)"
git --git-dir="$cold/source.git" fetch --quiet --no-tags "$source_repo" "$tip:refs/heads/full"
early="$(git --git-dir="$cold/source.git" rev-parse refs/heads/full~7)"
git --git-dir="$cold/source.git" update-ref refs/heads/bridge "$early"
mkdir "$live/native"
r() { "$binary" --json --at "$live/native" "$@"; }
git_tip() { git --git-dir="$cold/source.git" rev-parse refs/heads/bridge; }
r init >/dev/null
printf 'staged locally\n' >"$live/native/local"
r add local >/dev/null
printf 'dirty after staging\n' >"$live/native/local"
r status >"$cold/before.json"
r git bridge-fetch "$cold/source.git" --branch bridge --expect-git "$early" --into upstream --preserve-signed --plan >"$cold/plan.json"
r git bridge-fetch "$cold/source.git" --branch bridge --expect-git "$early" --into upstream --preserve-signed >"$cold/first.json"
native_base="$(python3 -c 'import json,sys;print(json.load(sys.stdin)["bridge"]["native_tip"])' < "$cold/first.json")"
git --git-dir="$cold/source.git" update-ref refs/heads/bridge "$tip" "$early"
r git bridge-fetch "$cold/source.git" --branch bridge --expect-git "$tip" --into upstream --expect-local "$native_base" --preserve-signed >"$cold/second.json"
native_tip="$(python3 -c 'import json,sys;print(json.load(sys.stdin)["bridge"]["native_tip"])' < "$cold/second.json")"
r git bridge-fetch "$cold/source.git" --branch bridge --expect-git "$tip" --into upstream --expect-local "$native_tip" --preserve-signed >"$cold/retry.json"
test "$(git_tip)" = "$tip"
r status >"$cold/after.json"
cmp "$cold/before.json" "$cold/after.json"
mv "$cold/source.git" "$cold/source.offline"
r git export --from branch:upstream --branch bridge --algorithm sha1 --into "$cold/roundtrip.git" >"$cold/export.json"
test "$(git --git-dir="$cold/roundtrip.git" rev-parse HEAD)" = "$tip"
git --git-dir="$cold/roundtrip.git" fsck --full >"$cold/fsck" 2>&1
python3 - "$cold" <<'PY'
import json,sys
from pathlib import Path
p=Path(sys.argv[1])
reports={k:json.loads((p/f"{k}.json").read_text())["bridge"] for k in ("plan","first","second","retry")}
assert reports["plan"]["published"] is False
assert reports["plan"]["native_tip"]==reports["first"]["native_tip"]
assert reports["second"]["action"]=="fast_forward" and reports["second"]["preserved_signed_commits"]==982
assert reports["retry"]["action"]=="unchanged" and not reports["retry"]["published"]
reports.update(exact_offline_git_export=True,working_and_staging_preserved=True)
print(json.dumps(reports,sort_keys=True))
PY
