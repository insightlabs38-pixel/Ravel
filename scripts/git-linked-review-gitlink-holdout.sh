#!/usr/bin/env bash
# Exact submodule pin in a linked Git source, reviewed in a different working Git clone.
set -euo pipefail
if [[ $# != 4 ]]; then
    echo 'Usage: git-linked-review-gitlink-holdout.sh RAVEL SOURCE_GIT QOI_GIT SCRATCH' >&2
    exit 2
fi
export GIT_OPTIONAL_LOCKS=0
export GIT_AUTHOR_DATE="1803474930 +0000" GIT_COMMITTER_DATE="1803474931 +0000"
ravel=$(realpath "$1")
origin=$(realpath "$2")
qoi=$(realpath "$3")
d=$(mktemp -d "$(realpath "$4")/ravel-linked-gitlink-review.XXXXXX")
trap 'rm -rf -- "$d"' EXIT
git clone -q --no-hardlinks "$origin" "$d/input"
git clone -q --no-hardlinks "$origin" "$d/receiver"
original=$(git -C "$d/input" rev-parse HEAD)
submodule=$(git -C "$qoi" rev-parse HEAD)
git -C "$d/input" worktree add -q -b proposed "$d/source-link"
git -C "$d/receiver" worktree add -q -b protected-review "$d/receiver-link"
printf 'local bytes, not part of the review\n' >"$d/receiver-link/unpublished"
printf 'source local bytes\n' >"$d/source-link/unpublished"
cat >"$d/source-link/.gitmodules" <<MODULES
[submodule "qoi"]
    path = vendor/qoi
    url = ../unavailable-donor
MODULES
git -C "$d/source-link" add .gitmodules
git -C "$d/source-link" update-index --add --cacheinfo "160000,$submodule,vendor/qoi"
git -C "$d/source-link" -c user.name=Fixture -c user.email=fixture@example.test commit -qm 'Record exact QOI submodule pin'
first=$(git -C "$d/source-link" rev-parse HEAD)
mkdir "$d/native"
"$ravel" --at "$d/native" init >/dev/null
inbound=(git bridge-fetch "$d/source-link" --linked-common "$d/input" --branch proposed
         --into incoming --preserve-gitlinks --preserve-signed)
"$ravel" --at "$d/native" --json "${inbound[@]}" --expect-git "$first" >"$d/first.json"
native_base=$(jq -er .bridge.native_tip "$d/first.json")
printf 'source linked successor\n' >"$d/source-link/review.txt"
git -C "$d/source-link" add review.txt
git -C "$d/source-link" -c user.name=Fixture -c user.email=fixture@example.test commit -qm 'Advance linked review'
second=$(git -C "$d/source-link" rev-parse HEAD)
sha256sum "$d/input/.git/"{HEAD,index} "$d/source-link/.git" "$d/input/.git/worktrees/source-link/"{HEAD,index,commondir,gitdir} \
  "$d/receiver/.git/"{HEAD,index} "$d/receiver/.git/worktrees/receiver-link/"{HEAD,index,commondir,gitdir} \
  "$d/source-link/unpublished" "$d/receiver-link/unpublished" >"$d/worktree-pins"
"$ravel" --at "$d/native" --json "${inbound[@]}" --expect-git "$second" \
  --expect-local "$native_base" --reuse-boundary >"$d/inbound.json"
"$ravel" --at "$d/native" verify --deep >/dev/null
native=$(jq -er .bridge.native_tip "$d/inbound.json")
"$ravel" --at "$d/native" --json git bridge-push "$d/receiver" --review-ref refs-evidence/qoi \
  --from incoming --expect-native "$native" --expect-absent --packed >"$d/outbound.json"
review=refs/ravel/review/refs-evidence/qoi
test "$(git -C "$d/receiver" rev-parse "$review")" = "$second"
test "$(git -C "$d/receiver" rev-parse HEAD)" = "$original"
test "$(git -C "$d/receiver-link" rev-parse HEAD)" = "$original"
test "$(git -C "$d/input" rev-parse HEAD)" = "$original"
test "$(git -C "$d/receiver" ls-tree "$review" -- vendor/qoi)" = "$(printf '160000 commit %s\tvendor/qoi' "$submodule")"
git -C "$d/receiver" show "$review:.gitmodules" | cmp "$d/source-link/.gitmodules" -
git -C "$d/receiver" fsck --strict --no-dangling >&2
sha256sum --check --status "$d/worktree-pins"
test ! -e "$d/unavailable-donor" && test ! -e "$d/receiver-link/vendor/qoi" && test ! -e "$d/source-link/vendor/qoi"
jq -n --arg original "$original" --arg submodule "$submodule" --slurpfile input "$d/inbound.json" \
  --slurpfile output "$d/outbound.json" \
  '{original_git_tip:$original, exact_gitlink_commit:$submodule,
    incoming:$input[0].bridge,outgoing:$output[0].bridge,
    strict_fsck:true, four_worktrees_unmodified_by_bridge:true,
    succeeded_with_unavailable_submodule_source:true}'
