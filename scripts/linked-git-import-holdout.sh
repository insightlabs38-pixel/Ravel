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
layout="$root/layout"
mkdir "$layout"
git init --quiet --bare --initial-branch=main --object-format="$algorithm" "$layout/common"
git -C "$layout/common" fetch --quiet --no-tags "$source" "$pin:refs/heads/main"
head=exact-linked
mode=attached
flags=(--branch "$head")
if [[ "${RAVEL_GIT_LINKED_DETACHED:-0}" == 1 ]]; then
    mode=detached_relative_moved
    head=main
    flags=(--from-commit "$pin")
    git -C "$layout/common" worktree add --quiet --no-checkout --detach --relative-paths "$layout/linked" "$pin"
    grep -q '^gitdir: \.\./' "$layout/linked/.git"
    mv "$layout" "$root/relocated"
    layout="$root/relocated"
    test "$(git -C "$layout/linked" rev-parse HEAD)" = "$pin"
else
    git -C "$layout/common" worktree add --quiet --no-checkout -b exact-linked "$layout/linked" main
fi
printf 'not present in the retained Git history\n' >"$layout/linked/local-only"
"$binary" --json git import "$layout/linked" --linked-common "$layout/common" "${flags[@]}" \
    --preserve-signed --preserve-encoding --preserve-gitlinks --into "$root/native" >"$root/import.json"
count="$(git -C "$layout/common" rev-list --count "$pin")"
mv "$layout/common" "$root/common-offline"
mv "$layout/linked" "$root/linked-offline"
"$binary" --at "$root/native" verify --deep >/dev/null
"$binary" --at "$root/native" git export --algorithm "$algorithm" --into "$root/back" >/dev/null
test "$(git -C "$root/back" rev-parse "refs/heads/$head")" = "$pin"
test "$(git -C "$root/back" for-each-ref refs/heads --format='%(refname)')" = "refs/heads/$head"
test ! -e "$root/native/local-only"
git -C "$root/back" fsck --full --strict >/dev/null
python3 - "$root/import.json" "$pin" "$count" "$mode" <<'PY'
import json,sys
record=json.load(open(sys.argv[1]))["import"]
print(json.dumps({"git":sys.argv[2],"commits":int(sys.argv[3]),"import":record,
                  "mode":sys.argv[4],"common_offline":True,"linked_checkout_offline":True,"exact_reverse_git_ref":True,"independent_fsck":True},sort_keys=True))
PY
