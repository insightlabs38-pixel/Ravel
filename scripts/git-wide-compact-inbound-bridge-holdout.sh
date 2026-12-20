#!/usr/bin/env bash
# Replay the pinned wide QOI history into an already reader-fenced repository.
set -euo pipefail
if [[ $# != 5 ]]; then
    echo 'Usage: git-wide-compact-inbound-bridge-holdout.sh RAVEL PACKED_SHA1_GIT EXACT_GIT EXACT_NATIVE SCRATCH' >&2
    exit 2
fi
binary=$(realpath "$1")
source=$(realpath "$2")
git_tip=$3
native_tip=$4
d=$(mktemp -d "$(realpath "$5")/ravel-wide-compact-inbound.XXXXXX")
trap 'rm -rf -- "$d"' EXIT
test "$(git -C "$source" rev-parse refs/heads/main)" = "$git_tip"
mkdir "$d/seed"
git -C "$d/seed" init -q --initial-branch=main --object-format=sha1
printf 'independent legacy branch\n' >"$d/seed/source"
git -C "$d/seed" add source
git -C "$d/seed" -c user.name=Fixture -c user.email=fixture@example.test commit -qm 'Legacy receipt'
"$binary" git import "$d/seed" --branch main --compact-blobs --into "$d/receiver" >/dev/null
"$binary" --json --at "$d/receiver" git bridge-fetch "$source" --branch main --expect-git "$git_tip" \
    --into wide --preserve-signed --object-budget 1002915 --packed >"$d/fetched.json"
test "$(jq -er '.bridge | select(.published and .packed_batches > 0 and .observed_objects==1002915 and
     .preserved_signed_commits==219) | .native_tip' "$d/fetched.json")" = "$native_tip"
test "$(git -C "$source" rev-parse refs/heads/main)" = "$git_tip"
"$binary" --json --at "$d/receiver" verify --deep --object-budget 1100000 >"$d/native.json"
du -s -B1 "$d/receiver/.ravel/pool" | cut -f1 >"$d/storage"
jq -n --slurpfile fetched "$d/fetched.json" --slurpfile verified "$d/native.json" \
  --argjson allocated "$(cat "$d/storage")" \
  '{exact_fetch:$fetched[0].bridge,native_verification:$verified[0].verification,pool_allocated_bytes:$allocated}'
