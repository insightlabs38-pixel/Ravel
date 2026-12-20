#!/usr/bin/env bash
# Put a real binary and a small control into an actual local Git LFS store.
set -euo pipefail
test "$#" -eq 3 || { echo 'Usage: git-lfs-offline-holdout.sh RAVEL REAL_BINARY SCRATCH' >&2; exit 2; }
ravel=$(realpath "$1")
asset=$(realpath "$2")
touchroot=$(realpath "$3")
root=$(mktemp -d "$touchroot/ravel-lfs.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
export GIT_AUTHOR_NAME=Fixture GIT_AUTHOR_EMAIL=fixture@example.test
export GIT_COMMITTER_NAME="$GIT_AUTHOR_NAME" GIT_COMMITTER_EMAIL="$GIT_AUTHOR_EMAIL"
git init -q --initial-branch=main "$root/fresh"
git -C "$root/fresh" lfs install --local --skip-smudge >/dev/null
git -C "$root/fresh" lfs track '*.bin' >/dev/null
mkdir "$root/fresh/nested"
cp -- "$asset" "$root/fresh/engine.bin"
printf 'independent local LFS control\n' >"$root/fresh/nested/control.bin"
printf 'ordinary versioned file\n' >"$root/fresh/not-requested"
logical=$(( $(wc -c < "$root/fresh/engine.bin") + $(wc -c < "$root/fresh/nested/control.bin") ))
tag=$(git lfs version | cut -d' ' -f1)
git -C "$root/fresh" add .gitattributes engine.bin nested/control.bin not-requested
git -C "$root/fresh" commit -qm 'Real local Git LFS control and engine'
tip=$(git -C "$root/fresh" rev-parse HEAD)
git -C "$root/fresh" show "$tip:engine.bin" >"$root/engine.pointer"
git lfs pointer --check --strict --file="$root/engine.pointer"
"$ravel" git import "$root/fresh" --checkout --into "$root/native" >/dev/null
cmp "$root/engine.pointer" "$root/native/engine.bin"
mv "$root/fresh/.git/lfs/objects" "$root/donor"
mv "$root/fresh" "$root/source-offline"
r() { "$ravel" --at "$root/native" --json "$@"; }
if r git materialize-lfs --store "$root/donor" --path engine.bin --path nested/control.bin \
    --byte-budget "$((logical - 1))" --into "$root/under-budget" >/dev/null 2>&1; then exit 1; fi
test ! -e "$root/under-budget"
r git materialize-lfs --store "$root/donor" --path engine.bin --path nested/control.bin \
    --byte-budget "$logical" --into "$root/hydrated" > "$root/receipt.json"
cmp "$asset" "$root/hydrated/engine.bin"
cmp "$root/source-offline/nested/control.bin" "$root/hydrated/nested/control.bin"
cmp "$root/engine.pointer" "$root/native/engine.bin"
test ! -e "$root/hydrated/not-requested"
mv "$root/donor" "$root/donor-offline"
r verify --deep >/dev/null
r git export --into "$root/git-back" >/dev/null
test "$(git -C "$root/git-back" rev-parse HEAD)" = "$tip"
git -C "$root/git-back" show HEAD:engine.bin | cmp - "$root/engine.pointer"
git -C "$root/git-back" fsck --full --strict >/dev/null
jq -c --arg git_lfs "$tag" --arg git_tip "$tip" --argjson real_binary_bytes "$(wc -c <"$asset")" \
   '{git_lfs:$git_lfs, git_tip:$git_tip,real_binary_bytes:$real_binary_bytes,receipt:.materialized_lfs,
     verified_offline_projection:true,budget_short_by_one_refused:true,exact_offline_reverse_git:true}' "$root/receipt.json"
