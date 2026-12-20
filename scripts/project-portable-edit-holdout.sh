#!/usr/bin/env bash
# Native local Project exchange + offline multi-component edit handoff, with real Git pins.
set -euo pipefail
test "$#" -eq 6 || { echo "Usage: $0 RAVEL RAVEL_GIT RAVEL_PIN QOI_GIT QOI_PIN SCRATCH" >&2; exit 2; }
bin=$(realpath "$1"); ravel=$(realpath "$2"); qoi=$(realpath "$4")
rp=$(git -C "$ravel" rev-parse --verify "$3^{commit}"); qp=$(git -C "$qoi" rev-parse --verify "$5^{commit}")
root=$(mktemp -d "$(realpath "$6")/ravel-project-edit.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
r() { local at=$1; shift; "$bin" --json --at "$root/$at" "$@"; }
j() { jq -er "$1"; }
mkdir "$root/project" "$root/no-checkout" "$root/expected-ravel" "$root/expected-qoi"
r project project init portable-edit >/dev/null
for label in ravel qoi; do
    if [[ $label == ravel ]]; then repo=$ravel; pin=$rp; else repo=$qoi; pin=$qp; fi
    r . git import "$repo" --from-commit "$pin" --preserve-signed --preserve-encoding --compact-blobs \
        --into "$root/$label" >/dev/null
    r project project component add "$label" --repo "$root/$label" --mount "$label" >/dev/null
done
project=$(r project project show |j .project.id)
snapshot=$(r project project snapshot create |j .snapshot.id)
r project remote init "$root/bank" >/dev/null
r project remote project-push "$root/bank" --from "$snapshot" >"$root/push.json"
r . remote project-clone "$root/bank" --project "$project" --expect-snapshot "$snapshot" --into "$root/recipient" >"$root/clone.json"
r project patch project-slice --snapshot "$snapshot" --scope ravel:examples/static --scope qoi:qoi.h \
    --into "$root/slices" >"$root/slices.json"
git -C "$ravel" archive "$rp" examples/static | tar -xf - -C "$root/expected-ravel"
git -C "$qoi" archive "$qp" qoi.h | tar -xf - -C "$root/expected-qoi"
ravel_id=$(jq -er '.project_edit_slice.components[]|select(.name=="ravel").component' "$root/slices.json")
qoi_id=$(jq -er '.project_edit_slice.components[]|select(.name=="qoi").component' "$root/slices.json")
ravel_edit=examples/static/source.html
for path in "$root/slices/$ravel_id/files/$ravel_edit" "$root/expected-ravel/$ravel_edit"; do
    printf '\n<!-- joint detached review -->\n' >>"$path"
done
for path in "$root/slices/$qoi_id/files/qoi.h" "$root/expected-qoi/qoi.h"; do
    printf '\n/* joint detached review */\n' >>"$path"
done
for label in project bank ravel qoi; do mv "$root/$label" "$root/offline-$label"; done
id=$(jq -er .project_edit_slice.id "$root/slices.json")
r no-checkout patch capture-project-slice "$root/slices" --expect-slice "$id" --compact --into "$root/patches" >"$root/capture.json"
jq -e '.project_patches.patches|length==2' "$root/capture.json" >/dev/null
test -z "$(ls -A "$root/no-checkout")"
set=$(jq -er .project_patches.id "$root/capture.json")
r recipient patch check-project-set "$root/patches" --expect-set "$set" --snapshot "$snapshot" >"$root/preflight.json"
jq -e '.project_patch_preflight.components|length==2' "$root/preflight.json" >/dev/null
r recipient project workspace provision portable-adoption --from "$snapshot" --into "$root/independent" >/dev/null
for label in ravel qoi; do
    owner="$root/independent/$label"
    file=$(jq -er --arg label "$label" '.project_patches.patches[]|select(.name==$label).file' "$root/capture.json")
    expected=$(jq -er --arg label "$label" '.project_patches.patches[]|select(.name==$label).patch.id' "$root/capture.json")
    head=$("$bin" --json --at "$owner" show @ |j .id)
    if [[ $label == ravel ]]; then item=$ravel_edit; else item=qoi.h; fi
    "$bin" --at "$owner" patch stage "$root/patches/$file" --expect "$head" --expect-patch "$expected" --selected-only >/dev/null
    "$bin" --at "$owner" commit --author-name Fixture --author-email fixture@example.test -m 'Adopt independently captured detached Project edit' >/dev/null
    "$bin" --at "$owner" materialize @ --path "$item" --into "$root/result-$label" >/dev/null
    cmp "$root/result-$label/$item" "$root/expected-$label/$item"
done
proposal=$(r recipient project workspace propose portable-adoption --expect "$snapshot")
test "$(j .intent.expected <<<"$proposal")" = "$snapshot"
operation=$(j .intent.operation <<<"$proposal")
test "$(r recipient project snapshot show main |j .snapshot.id)" = "$snapshot"
r recipient project snapshot abort "$operation" >/dev/null
r recipient project doctor "$snapshot" --deep >/dev/null
jq -cn --arg ravel "$rp" --arg qoi "$qp" --arg snapshot "$snapshot" \
    --slurpfile result "$root/capture.json" --slurpfile restored "$root/clone.json" \
    '{ravel_git:$ravel,qoi_git:$qoi,snapshot:$snapshot,restored_native_objects:$restored[0].project_transfer.objects,
      patches:$result[0].project_patches.patches,original_owners_and_bank_offline:true,
      independently_matched_git_files:true,whole_set_checked_at_exact_recipient_snapshot:true,each_application_pinned:true,isolated_workspace_prepared_proposal:true,published_snapshot_unchanged:true}'
