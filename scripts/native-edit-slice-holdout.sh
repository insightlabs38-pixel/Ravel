#!/usr/bin/env bash
# Capture an exact editable slice of real Ravel, apply it independently offline.
set -euo pipefail
test "$#" -eq 4 || { echo 'Usage: native-edit-slice-holdout.sh RAVEL GIT_SOURCE RAVEL_PIN SCRATCH' >&2; exit 2; }
bin=$(realpath "$1")
origin=$(realpath "$2")
pin=$(git -C "$origin" rev-parse --verify "$3^{commit}")
root=$(mktemp -d "$(realpath "$4")/ravel-edit-slice.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
scope=examples/static
r() { local at=$1; shift; "$bin" --json --at "$root/$at" "$@"; }
r . git import "$origin" --from-commit "$pin" --preserve-signed --preserve-encoding --compact-blobs --into "$root/source" >/dev/null
r . git import "$origin" --from-commit "$pin" --preserve-signed --preserve-encoding --checkout --into "$root/receiver" >/dev/null
base=$(r source show @ |jq -er .id)
r source patch slice --from "$base" --path "$scope" --into "$root/slice" >"$root/slice.json"
slice_id=$(jq -er .edit_slice.id "$root/slice.json")
test ! -e "$root/slice/files/examples/dev/dev.toml"
test ! -e "$root/slice/files/Cargo.toml"
mkdir "$root/gold"
git -C "$origin" archive "$pin" "$scope" | tar -xf - -C "$root/gold"
for root_to_edit in "$root/slice/files" "$root/gold"; do
    printf '\n<!-- local sparse edit -->\n' >>"$root_to_edit/$scope/source.html"
    printf 'Retained only inside the chosen example.\n' >"$root_to_edit/$scope/slice-note.txt"
    rm -- "$root_to_edit/$scope/README.md"
done
if r source patch capture-slice "$root/slice" --expect-slice "$slice_id" --into "$root/unconfirmed.patch" >/dev/null 2>&1; then exit 1; fi
test ! -e "$root/unconfirmed.patch"
r source patch capture-slice "$root/slice" --expect-slice "$slice_id" --into "$root/slice.patch" \
    --include-removals --compact >"$root/captured.json"
jq -e '.synthetic_target and .patch.paths == 3' "$root/captured.json" >/dev/null
test "$(r source show @ |jq -er .id)" = "$base"
mv "$root/source" "$root/source-offline"
mv "$root/slice" "$root/slice-offline"
printf '\n# separate local pipeline edit\n' >>"$root/receiver/examples/dev/dev.toml"
r receiver add examples/dev/dev.toml >/dev/null
commit() { r receiver commit -m "$1" --author-name Fixture --author-email fixture@example.test >/dev/null; }
commit 'Retain an unrelated local pipeline edit'
local_head=$(r receiver show @ |jq -er .id)
printf '# independent dirty work remains\n' >>"$root/receiver/examples/dev/dev.toml"
sha256sum "$root/receiver/examples/dev/dev.toml" >"$root/dirty.sha"
r receiver patch stage "$root/slice.patch" --expect "$local_head" --check >/dev/null
r receiver patch stage "$root/slice.patch" --expect "$local_head" >"$root/replayed.json"
sha256sum -c "$root/dirty.sha" >/dev/null
commit 'Adopt the explicitly captured sparse changes'
r receiver materialize @ --path "$scope" --into "$root/result" >/dev/null
diff -qr --no-dereference "$root/gold/$scope" "$root/result/$scope"
jq -cn --arg git "$pin" --arg base "$base" --arg slice "$slice_id" --argjson bytes "$(stat -c %s "$root/slice.patch")" \
    --slurpfile patch "$root/captured.json" '{git_revision:$git,native_base:$base,slice_id:$slice,compressed_bytes:$bytes,
      exact_patch:$patch[0].patch,unconfirmed_removals_refused:true,source_and_slice_offline:true,
      unrelated_worktree_bytes_unchanged:true,exact_selected_materialization:true}'
