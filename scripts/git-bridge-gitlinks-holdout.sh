#!/usr/bin/env bash
# Replay an actual SHA-1 source history with a local-only QOI Gitlink edit.
set -euo pipefail
if [[ $# != 5 ]]; then
    echo 'Usage: git-bridge-gitlinks-holdout.sh RAVEL SHA1_GIT SOURCE_BRANCH QOI_COMMIT SCRATCH' >&2
    exit 2
fi
binary=$(realpath "$1")
source=$(realpath "$2")
source_branch=$3
qoi=$4
d=$(mktemp -d "$(realpath "$5")/ravel-bridge-gitlinks.XXXXXX")
trap 'rm -rf -- "$d"' EXIT
git clone -q --no-hardlinks --single-branch --branch "$source_branch" "$source" "$d/source"
git -C "$d/source" branch -m bridge-source
git -C "$d/source" -c core.hooksPath=/dev/null log -1 --format=%H >"$d/prior-git"
mkdir "$d/receiver"
run() { "$binary" --json --at "$d/receiver" "$@"; }
run init >/dev/null
base=$(cat "$d/prior-git")
run git bridge-fetch "$d/source" --branch bridge-source --into incoming --expect-git "$base" --preserve-signed >"$d/base.json"
prior=$(jq -er .bridge.native_tip "$d/base.json")
printf '[submodule "qoi"]\n\tpath = deps/qoi\n\turl = ../unavailable-qoi\n' >>"$d/source/.gitmodules"
git -C "$d/source" add .gitmodules
git -C "$d/source" update-index --add --cacheinfo "160000,$qoi,deps/qoi"
git -C "$d/source" -c core.hooksPath=/dev/null -c commit.gpgSign=false -c user.name=Fixture -c user.email=fixture@example.test commit -qm 'Pin the independent QOI history'
next=$(git -C "$d/source" rev-parse HEAD)
flags=(--branch bridge-source --into incoming --expect-git "$next" --expect-local "$prior" --reuse-boundary --preserve-signed)
if run git bridge-fetch "$d/source" "${flags[@]}" >"$d/refused" 2>&1; then
    printf '%s\n' 'An explicit Gitlink admission decision was bypassed.' >&2
    exit 1
fi
run git bridge-fetch "$d/source" "${flags[@]}" --preserve-gitlinks >"$d/advanced.json"
tip=$(jq -er .bridge.native_tip "$d/advanced.json")
run verify --deep >/dev/null
test ! -e "$d/receiver/deps"
git init -q --bare --object-format=sha1 "$d/handoff"
run git bridge-push "$d/handoff" --branch incoming --from incoming --expect-native "$tip" --expect-absent >"$d/export.json"
test "$(git --git-dir="$d/handoff" rev-parse refs/heads/incoming)" = "$next"
test "$(git --git-dir="$d/handoff" ls-tree refs/heads/incoming:deps qoi)" = "$(printf '160000 commit %s\tqoi' "$qoi")"
git --git-dir="$d/handoff" fsck --strict --no-dangling >&2
jq -n --arg pin "$qoi" --arg exact "$next" --slurpfile earlier "$d/base.json"   --slurpfile advanced "$d/advanced.json" --slurpfile exported "$d/export.json"   '{qoi_pin:$pin,exact_git_round_trip:$exact,initial:$earlier[0].bridge,
    advanced:$advanced[0].bridge,exported:$exported[0].bridge,git_fsck:true,donor_accessed:false}'
