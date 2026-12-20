#!/usr/bin/env bash
# Import an actual attached linked worktree without using its working files.
set -euo pipefail
binary="$(realpath "${1:?RAVEL EXECUTABLE}")"
source="$(realpath "${2:?GIT SOURCE}")"
pin="${3:?EXACT GIT COMMIT}"
root="$(mktemp -d)"
trap 'rm -rf -- "$root"' EXIT
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
algorithm="$(git -C "$source" rev-parse --show-object-format)"
git init --quiet --bare --initial-branch=main --object-format="$algorithm" "$root/common"
git -C "$root/common" fetch --quiet --no-tags "$source" "$pin:refs/heads/main"
git -C "$root/common" worktree add --quiet --no-checkout -b exact-linked "$root/linked" main
printf 'not present in the retained Git branch\n' >"$root/linked/local-only"
"$binary" --json git import "$root/linked" --linked-common "$root/common" --branch exact-linked --into "$root/native" >"$root/import.json"
count="$(git -C "$root/common" rev-list --count refs/heads/exact-linked)"
mv "$root/common" "$root/common-offline"
"$binary" --at "$root/native" verify --deep >/dev/null
"$binary" --at "$root/native" git export --algorithm "$algorithm" --into "$root/back" >/dev/null
test "$(git -C "$root/back" rev-parse refs/heads/exact-linked)" = "$pin"
test "$(git -C "$root/back" for-each-ref refs/heads --format='%(refname)')" = refs/heads/exact-linked
test ! -e "$root/native/local-only"
git -C "$root/back" fsck --strict >/dev/null
python3 - "$root/import.json" "$pin" "$count" <<'PY'
import json,sys
record=json.load(open(sys.argv[1]))["import"]
print(json.dumps({"git":sys.argv[2],"commits":int(sys.argv[3]),"import":record,
                  "common_offline":True,"exact_reverse_git_ref":True,"independent_fsck":True},sort_keys=True))
PY
