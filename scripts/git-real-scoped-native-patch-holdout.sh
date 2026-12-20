#!/usr/bin/env bash
# Show exact scoped native patching of two real revisions and preserve local unrelated edits.
set -euo pipefail
test "$#" -eq 5 || { echo 'Usage: git-real-scoped-native-patch-holdout.sh RAVEL GIT_SOURCE BASE_COMMIT TARGET_COMMIT SCRATCH' >&2; exit 2; }
bin=$(realpath "$1")
origin=$(realpath "$2")
from=$(git -C "$origin" rev-parse --verify "$3^{commit}")
to=$(git -C "$origin" rev-parse --verify "$4^{commit}")
root=$(mktemp -d "$(realpath "$5")/ravel-native-patch-scope.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
scope=src/git_exchange
actual_git_paths=$(git -C "$origin" diff --name-only "$from" "$to" -- "$scope" |wc -l)
(( actual_git_paths > 0 ))
r() { local at=$1; shift; "$bin" --json --at "$root/$at" "$@"; }
r . git import "$origin" --from-commit "$to" --preserve-signed --preserve-encoding --compact-blobs --into "$root/sender" >/dev/null
r . git import "$origin" --from-commit "$from" --preserve-signed --preserve-encoding --checkout --into "$root/local" >/dev/null
base=$(r sender git map "$from" |jq -er .native)
next=$(r sender git map "$to" |jq -er .native)
test "$(r local show @ | jq -er .id)" = "$base"
r sender patch create --from "$base" --to "$next" --compact --into "$root/full" >"$root/full.json"
r sender patch create --from "$base" --to "$next" --compact --path "$scope" --into "$root/scoped" >"$root/scoped.json"
test "$(jq -er .patch.paths "$root/scoped.json")" -eq "$actual_git_paths"
full_bytes=$(stat -c %s "$root/full")
scoped_bytes=$(stat -c %s "$root/scoped")
(( scoped_bytes < full_bytes ))
printf '\n# independent local edit\n' >>"$root/local/Cargo.toml"
sha256sum "$root/local/Cargo.toml" >"$root/dirty.sha"
r local add Cargo.toml >/dev/null
commit() { r local commit -m "$1" --author-name Fixture --author-email fixture@example.test >/dev/null; }
commit 'Retain another owner-independent edit'
recipient=$(r local show @ |jq -er .id)
printf '# additional uncommitted local edit\n' >>"$root/local/Cargo.toml"
sha256sum "$root/local/Cargo.toml" >"$root/working.sha"
mv "$root/sender" "$root/sender-offline"
r local patch stage "$root/scoped" --expect "$recipient" --check >"$root/check.json"
r local patch stage "$root/scoped" --expect "$recipient" >"$root/stage.json"
sha256sum -c "$root/working.sha" >/dev/null
commit 'Adopt only selected source changes'
r local materialize @ --into "$root/received" >/dev/null
mkdir "$root/gold"
git -C "$origin" archive "$to" "$scope" |tar -xf - -C "$root/gold"
diff -qr --no-dereference "$root/gold/$scope" "$root/received/$scope"
test "$(sha256sum "$root/received/Cargo.toml" |cut -d' ' -f1)" = "$(cut -d' ' -f1 "$root/dirty.sha")"
jq -cn --arg base "$from" --arg tip "$to" --arg scope "$scope" \
    --argjson bytes "$scoped_bytes" --argjson full "$full_bytes" --argjson paths "$actual_git_paths" \
    '{git_base:$base,git_target:$tip,literal_scope:$scope,verified_git_paths:$paths,
      compressed_patch_bytes:$bytes,full_patch_bytes:$full,sender_offline:true,
      exact_selected_materialization:true,independent_committed_and_dirty_paths_preserved:true}'
