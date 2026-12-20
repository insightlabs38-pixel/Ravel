#!/usr/bin/env bash
# Portable shape edits over independent native copies of an exact real Git history.
set -euo pipefail
test "$#" -eq 4 || { echo "Usage: $0 RAVEL GIT_SOURCE GIT_PIN SCRATCH" >&2; exit 2; }
bin=$(realpath "$1"); gitrepo=$(realpath "$2"); pin=$(git -C "$gitrepo" rev-parse --verify "$3^{commit}")
root=$(mktemp -d "$(realpath "$4")/ravel-structural-slice.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
r() { local at=$1; shift; "$bin" --json --at "$root/$at" "$@"; }
for owner in sender recipient; do
    r . git import "$gitrepo" --from-commit "$pin" --preserve-signed --preserve-encoding --checkout --into "$root/$owner" >/dev/null
done
mkdir "$root/no-repository" "$root/gold"
base=$(r sender show @ |jq -er .id)
expand=examples/static/README.md
collapse=examples/dev
r sender patch slice --from "$base" --path "$expand" --path "$collapse" --portable --into "$root/slice" >"$root/slice.json"
git -C "$gitrepo" archive "$pin" "$expand" "$collapse" | tar -xf - -C "$root/gold"
for at in "$root/slice/files" "$root/gold"; do
    rm -rf -- "$at/$expand" "$at/$collapse"
    mkdir -p "$at/$expand/chapter"
    printf 'Tiny chapter after exact expansion.\n' >"$at/$expand/chapter/one"
    printf 'Single file after exact contraction.\n' >"$at/$collapse"
done
id=$(jq -er .edit_slice.id "$root/slice.json")
flags=(patch capture-slice "$root/slice" --expect-slice "$id" --compact --topology --include-removals)
r sender "${flags[@]}" --into "$root/online" >"$root/online.json"
mv "$root/sender" "$root/source-offline"
r no-repository "${flags[@]}" --offline --into "$root/offline" >"$root/offline.json"
cmp "$root/online" "$root/offline"
cmp "$root/online.json" "$root/offline.json"
r recipient patch stage "$root/offline" --expect "$base" --expect-patch "$(jq -er .patch.id "$root/offline.json")" --selected-only >/dev/null
r recipient commit -m 'Adopt structural edits without mutating the checkout' --author-name Fixture --author-email fixture@example.test >/dev/null
r recipient materialize @ --path "$expand" --path "$collapse" --into "$root/result" >/dev/null
cmp "$root/result/$expand/chapter/one" "$root/gold/$expand/chapter/one"
cmp "$root/result/$collapse" "$root/gold/$collapse"
test -f "$root/recipient/$expand" && test -d "$root/recipient/$collapse"
jq -cn --arg git "$pin" --slurpfile receipt "$root/offline.json" \
  '{git_revision:$git,patch:$receipt[0].patch,online_offline_identical:true,original_owner_offline:true,
    exact_independent_shape_match:true,working_shape_unchanged:true}'
