#!/usr/bin/env bash
# Complete one real shallow branch from an explicitly pinned offline donor.
set -euo pipefail
binary="$(realpath "${1:?RAVEL EXECUTABLE}")"
source="$(realpath "${2:?GIT SOURCE}")"
pin="${3:?EXACT GIT COMMIT}"
root="$(mktemp -d)"
trap 'rm -rf -- "$root"' EXIT
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
algorithm="$(git -C "$source" rev-parse --show-object-format)"
git init --quiet --bare --initial-branch=main --object-format="$algorithm" "$root/donor"
git -C "$root/donor" fetch --quiet --no-tags "$source" "$pin:refs/heads/main"
git clone --quiet --no-local --depth 2 "$root/donor" "$root/shallow"
shallow_count="$(git -C "$root/shallow" rev-list --count HEAD)"
count="$(git -C "$root/donor" rev-list --count HEAD)"
test "$count" -gt "$shallow_count"
"$binary" --json git import "$root/shallow" --complete-donor "$root/donor" --into "$root/native" >"$root/import.json"
test "$(git -C "$root/shallow" rev-parse --is-shallow-repository)" = true
test "$(git -C "$root/shallow" rev-parse HEAD)" = "$pin"
mv "$root/shallow" "$root/shallow-offline"
mv "$root/donor" "$root/donor-offline"
"$binary" --at "$root/native" verify --deep >/dev/null
"$binary" --at "$root/native" git export --algorithm "$algorithm" --into "$root/back" >/dev/null
test "$(git -C "$root/back" rev-parse HEAD)" = "$pin"
test "$(git -C "$root/back" rev-list --count HEAD)" = "$count"
test "$(git -C "$root/back" rev-parse --is-shallow-repository)" = false
git -C "$root/back" fsck --strict >/dev/null
python3 - "$root/import.json" "$pin" "$count" "$shallow_count" <<'PY'
import json,sys
record=json.load(open(sys.argv[1]))["import"]
print(json.dumps({"git":sys.argv[2],"initial_shallow_commits":int(sys.argv[4]),"recovered_commits":int(sys.argv[3]),
                  "import":record,"both_originals_offline":True,"independent_exact_ref_and_fsck":True},sort_keys=True))
PY
