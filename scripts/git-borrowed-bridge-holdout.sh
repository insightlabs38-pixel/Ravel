#!/usr/bin/env bash
# Bridge unique local records while every configured alternate is unavailable.
set -euo pipefail
if [[ $# != 4 ]]; then
    echo 'Usage: git-borrowed-bridge-holdout.sh RAVEL LOCAL_GIT BRANCH SCRATCH' >&2
    exit 2
fi
export GIT_OPTIONAL_LOCKS=0
export GIT_AUTHOR_DATE="1760000000 +0000" GIT_COMMITTER_DATE="1760000001 +0000"
ravel=$(realpath "$1")
origin=$(realpath "$2")
branch=$3
d=$(mktemp -d "$(realpath "$4")/ravel-borrowed-bridge.XXXXXX")
trap 'rm -rf -- "$d"' EXIT
format=$(git -C "$origin" rev-parse --show-object-format)
git clone -q --shared --single-branch --branch "$branch" "$origin" "$d/primary"
work="$d/primary"
profile=( "$work" )
linked=false
if [[ "${RAVEL_BORROWED_LINKED:-0}" == 1 ]]; then
    work="$d/linked"
    branch=borrowed-review
    git -C "$d/primary" worktree add -q -b "$branch" "$work"
    profile=( "$work" --linked-common "$d/primary" )
    linked=true
fi
marker="$d/primary/.git/objects/info/alternates"
cp "$marker" "$d/approved-during-fixture-creation"
append() {
    printf '%s\n' "$2" >"$work/$1"
    git -C "$work" add "$1"
    git -C "$work" -c user.name=Fixture -c user.email=fixture@example.test commit -qm "Record $1"
}
append bridge-first 'unique local body'
git -C "$d/primary" repack -a -d -l
git -C "$d/primary" pack-refs --all
first=$(git -C "$work" rev-parse HEAD)
printf '%s\n' "$d/unavailable" >"$marker"
mkdir "$d/native"
"$ravel" --at "$d/native" init >/dev/null
args=(git bridge-fetch "${profile[@]}" --branch "$branch" --into incoming --preserve-signed
      --missing-from "$origin" --borrowed-primary-budget 16777216)
"$ravel" --json --at "$d/native" "${args[@]}" --expect-git "$first" >"$d/base.json"
base=$(jq -er .bridge.native_tip "$d/base.json")
jq -e '.bridge.borrowed_primary_copy_bytes > 0 and .bridge.locally_recovered_objects > 100' "$d/base.json" >/dev/null
cp "$d/approved-during-fixture-creation" "$marker"
append bridge-next 'second retained source change'
next=$(git -C "$work" rev-parse HEAD)
printf '%s\n' "$d/unavailable" >"$marker"
printf 'dirty working copy ignored\n' >"$work/bridge-next"
sha256sum "$marker" "$d/primary/.git/"{HEAD,config,packed-refs,index} "$work/bridge-next" >"$d/source-before"
if $linked; then
    sha256sum "$work/.git" "$d/primary/.git/worktrees/linked/"{HEAD,index,commondir,gitdir} >>"$d/source-before"
fi
"$ravel" --json --at "$d/native" "${args[@]}" --expect-git "$next" --expect-local "$base" --reuse-boundary >"$d/next.json"
jq -e --arg base "$first" '.bridge.published and .bridge.reused_boundary.git_commit == $base' "$d/next.json" >/dev/null
tip=$(jq -er .bridge.native_tip "$d/next.json")
git init -q --bare --object-format="$format" "$d/returned"
"$ravel" --json --at "$d/native" git bridge-push "$d/returned" --branch review --from incoming \
    --expect-native "$tip" --expect-absent --packed >"$d/outbound.json"
test "$(git -C "$d/returned" rev-parse refs/heads/review)" = "$next"
git -C "$d/returned" show review:bridge-next | grep -qx 'second retained source change'
git -C "$d/returned" fsck --strict --no-dangling >&2
sha256sum --check --status "$d/source-before"
test ! -e "$d/unavailable"
"$ravel" --at "$d/native" verify --deep >/dev/null
jq -n --argjson linked "$linked" --slurpfile first "$d/base.json" --slurpfile next "$d/next.json" --slurpfile output "$d/outbound.json" \
  '{linked_worktree:$linked,initial:$first[0].bridge,advanced:$next[0].bridge,returned:$output[0].bridge,
    strict_fsck:true,source_controls_and_dirty_file_unchanged:true,alternate_unavailable:true}'
