#!/usr/bin/env bash
# A real shallow, blob-filtered checkout reconstructed without its promisor remote.
set -euo pipefail
if [[ $# != 4 ]]; then
    echo 'Usage: git-offline-bridge-holdout.sh RAVEL LOCAL_GIT BRANCH SCRATCH' >&2
    exit 2
fi
binary=$(realpath "$1")
source=$(realpath "$2")
branch=$3
d=$(mktemp -d "$(realpath "$4")/ravel-offline-bridge.XXXXXX")
trap 'rm -rf -- "$d"' EXIT
format=$(git -C "$source" rev-parse --show-object-format)
expected=$(git -C "$source" rev-parse "refs/heads/$branch")
git clone -q --bare --no-hardlinks --single-branch --branch "$branch" "$source" "$d/donor.git"
git -C "$d/donor.git" config uploadpack.allowFilter true
git clone -q --no-local --depth=1 --filter=blob:none --no-checkout --single-branch --branch "$branch" "$d/donor.git" "$d/primary"
git -C "$d/primary" remote set-url origin "$d/unavailable-promisor"
sha256sum "$d/primary/.git/shallow" "$d/primary/.git/config" >"$d/primary-pins"
mkdir "$d/native"
"$binary" --at "$d/native" init >/dev/null
args=(git bridge-fetch "$d/primary" --branch "$branch" --expect-git "$expected" --into incoming --preserve-signed)
if "$binary" --json --at "$d/native" "${args[@]}" >"$d/rejected.json" 2>&1; then
    echo 'An unapproved promisor source unexpectedly published a bridge.' >&2
    exit 1
fi
"$binary" --json --at "$d/native" "${args[@]}" --missing-from "$d/donor.git" >"$d/fetched.json"
jq -e '.bridge.published and .bridge.locally_recovered_objects > 0' "$d/fetched.json" >/dev/null
tip=$(jq -er .bridge.native_tip "$d/fetched.json")
sha256sum --check --status "$d/primary-pins"
"$binary" --at "$d/native" verify --deep >/dev/null
test ! -e "$d/unavailable-promisor"
git init -q --bare --object-format="$format" "$d/returned"
"$binary" --json --at "$d/native" git bridge-push "$d/returned" --branch review --from incoming \
    --expect-native "$tip" --expect-absent --packed >"$d/returned.json"
test "$(git -C "$d/returned" rev-parse refs/heads/review)" = "$expected"
git -C "$d/returned" fsck --strict --no-dangling >&2
jq -n --slurpfile input "$d/fetched.json" --slurpfile output "$d/returned.json" \
  '{incoming:$input[0].bridge,returned:$output[0].bridge,strict_fsck:true,
    source_metadata_unchanged:true,promisor_unavailable:true}'
