#!/usr/bin/env bash
# Replay an exact structural edit over a real immutable Ravel source.
set -euo pipefail
[[ "$#" -eq 4 || ("$#" -eq 5 && "$5" = "--selected-only") ]] ||
  { echo "Usage: $0 RAVEL GIT_SOURCE GIT_PIN SCRATCH [--selected-only]" >&2; exit 2; }
verification=()
if [[ $# == 5 ]]; then verification=("$5"); fi
bin=$(realpath "$1"); origin=$(realpath "$2"); pin=$(git -C "$origin" rev-parse --verify "$3^{commit}")
root=$(mktemp -d "$(realpath "$4")/ravel-topology.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
r() { local at=$1; shift; "$bin" --json --at "$root/$at" "$@"; }
item=examples/static/README.md
control=examples/dev/dev.toml
for owner in sender recipient; do
    r . git import "$origin" --from-commit "$pin" --preserve-signed --preserve-encoding --checkout --into "$root/$owner" >/dev/null
done
old=$(r sender show @|jq -er .id)
git -C "$origin" show "$pin:$item" >"$root/gold-file"
r sender rm --cached "$item" >/dev/null
rm -- "$root/sender/$item"
mkdir "$root/sender/$item"
printf 'Retained independent notes.\n' >"$root/sender/$item/notes"
printf 'Exact peer-readable fixture.\n' >"$root/sender/$item/manifest"
for name in notes manifest; do cp "$root/sender/$item/$name" "$root/gold-$name"; done
r sender add "$item/notes" "$item/manifest" >/dev/null
r sender commit --author-name Fixture --author-email fixture@example.test -m 'Expand one real documentation path' >/dev/null
new=$(r sender show @|jq -er .id)
r sender patch create --from "$old" --to "$new" --path "$item" --topology --compact --into "$root/expand" >"$root/expand.json"
r sender patch create --from "$new" --to "$old" --path "$item" --topology --compact --into "$root/contract" >"$root/contract.json"
mv "$root/sender" "$root/sender-offline"
printf '\n# independently committed\n' >>"$root/recipient/$control"
r recipient add "$control" >/dev/null
r recipient commit --author-name Fixture --author-email fixture@example.test -m 'Unrelated recipient change' >/dev/null
printf '# dirty working bytes\n' >>"$root/recipient/$control"
sha256sum "$root/recipient/$control" >"$root/dirty.sha"
for move in expand contract; do
    active=$(r recipient show @|jq -er .id)
    patch=$(jq -er .patch.id "$root/$move.json")
    r recipient patch stage "$root/$move" --expect "$active" --expect-patch "$patch" "${verification[@]}" --check >/dev/null
    r recipient patch stage "$root/$move" --expect "$active" --expect-patch "$patch" "${verification[@]}" >/dev/null
    r recipient commit --author-name Fixture --author-email fixture@example.test -m "Adopt exact $move" >/dev/null
    r recipient materialize @ --path "$item" --into "$root/view-$move" >/dev/null
    # The regular working file never changes on either side of this history-only transfer.
    cmp "$root/recipient/$item" "$root/gold-file"
    sha256sum -c "$root/dirty.sha" >/dev/null
done
cmp "$root/view-expand/$item/notes" "$root/gold-notes"
cmp "$root/view-expand/$item/manifest" "$root/gold-manifest"
cmp "$root/view-contract/$item" "$root/gold-file"
jq -cn --arg git "$pin" --argjson selected_only "$([[ ${#verification[@]} -eq 1 ]] && echo true || echo false)" --slurpfile e "$root/expand.json" --slurpfile c "$root/contract.json" \
  '{git_revision:$git,selected_only:$selected_only,expanded_patch:$e[0].patch,collapsed_patch:$c[0].patch,exact_selected_bytes_both_directions:true,
    original_owner_offline:true,unrelated_commit_and_dirty_work_retained:true,working_path_unchanged:true}'
