#!/usr/bin/env bash
# Replay independent real Git history, taking the native source offline before capture.
set -euo pipefail
test "$#" -eq 5 || { echo "Usage: $0 RAVEL GIT_SOURCE GIT_PIN PROFILE SCRATCH" >&2; exit 2; }
bin=$(realpath "$1")
origin=$(realpath "$2")
pin=$(git -C "$origin" rev-parse --verify "$3^{commit}")
root=$(mktemp -d "$(realpath "$5")/ravel-portable-slice.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
r() { local at=$1; shift; "$bin" --json --at "$root/$at" "$@"; }
case "$4" in
    ravel)
        scope=examples/static
        picks=(--path "$scope")
        gold=("$scope")
        edited=$scope/source.html; deleted=$scope/README.md; added=$scope/portable-note.txt
        guard=examples/dev/dev.toml
        ;;
    qoi)
        picks=(--path qoi.h --path README.md)
        gold=(qoi.h README.md)
        edited=qoi.h; deleted=README.md; added=
        guard=Makefile
        ;;
    *) echo "Expected ravel or qoi profile." >&2; exit 2 ;;
esac
r . git import "$origin" --from-commit "$pin" --preserve-signed --preserve-encoding --compact-blobs --into "$root/source" >/dev/null
r . git import "$origin" --from-commit "$pin" --preserve-signed --preserve-encoding --checkout --into "$root/recipient" >/dev/null
base=$(r source show @ | jq -er .id)
r source patch slice --from "$base" "${picks[@]}" --portable --into "$root/slice" >"$root/slice.json"
id=$(jq -er .edit_slice.id "$root/slice.json")
test ! -e "$root/slice/files/$guard"
mkdir "$root/expected" "$root/offline-empty"
git -C "$origin" archive "$pin" "${gold[@]}" | tar -xf - -C "$root/expected"
for edit in "$root/expected" "$root/slice/files"; do
    printf '\n/* offline retained patch note */\n' >>"$edit/$edited"
    rm -- "$edit/$deleted"
    if [[ -n $added ]]; then printf 'New file in precisely admitted scope.\n' >"$edit/$added"; fi
done
r source patch capture-slice "$root/slice" --expect-slice "$id" --include-removals --compact --into "$root/online.patch" >"$root/online.json"
mv "$root/source" "$root/source-offline"
r offline-empty patch capture-slice "$root/slice" --expect-slice "$id" --include-removals --compact --offline --into "$root/offline.patch" >"$root/offline.json"
cmp "$root/online.patch" "$root/offline.patch"
cmp "$root/online.json" "$root/offline.json"
test -z "$(ls -A "$root/offline-empty")"
printf '\n# independent dirty data\n' >>"$root/recipient/$guard"
sha256sum "$root/recipient/$guard" >"$root/guard.sha"
r recipient patch stage "$root/offline.patch" --expect "$base" --check >/dev/null
r recipient patch stage "$root/offline.patch" --expect "$base" >/dev/null
r recipient commit -m 'Apply exact offline changes' --author-name Fixture --author-email fixture@example.test >/dev/null
r recipient materialize @ --into "$root/result" >/dev/null
cmp "$root/expected/$edited" "$root/result/$edited"
if [[ -n $added ]]; then cmp "$root/expected/$added" "$root/result/$added"; fi
test ! -e "$root/result/$deleted"
sha256sum -c "$root/guard.sha" >/dev/null
jq -cn --arg git "$pin" --arg profile "$4" --argjson patch_bytes "$(stat -c %s "$root/offline.patch")" \
  --slurpfile slice "$root/slice.json" --slurpfile patch "$root/offline.json" \
  '{profile:$profile,git_revision:$git,slice:$slice[0].edit_slice,patch:$patch[0].patch,patch_bytes:$patch_bytes,
    identical_online_and_offline_patch:true,source_and_repositoryless_capture:true,
    dirty_outside_unchanged:true,result_identical_to_independent_git_archive:true}'
