#!/usr/bin/env bash
# Exact S3 Project exchange and sibling-only recovery on a disposable provider.
set -euo pipefail
test "$#" -eq 6 || {
    echo 'Usage: s3-project-wide-budget-holdout.sh RAVEL APP_GIT APP_PIN LIB_GIT LIB_PIN SCRATCH' >&2
    exit 2
}
bin=$(realpath "$1")
app_git=$(realpath "$2")
app_pin=$(git -C "$app_git" rev-parse --verify "$3^{commit}")
lib_git=$(realpath "$4")
lib_pin=$(git -C "$lib_git" rev-parse --verify "$5^{commit}")
root=$(mktemp -d "$(realpath "$6")/ravel-wide-s3-project.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
image_bytes=${RAVEL_S3_PROJECT_WIDE_BYTES:-2147483648}
[[ "$image_bytes" =~ ^[1-9][0-9]{0,9}$ ]]
cap=$((4 << 30))
: "${RAVEL_S3_TEST_ENDPOINT:?loopback fixture endpoint}"
: "${RAVEL_S3_TEST_BUCKET:?disposable fixture bucket}"
case "$RAVEL_S3_TEST_ENDPOINT" in
    http://127.0.0.1:*|http://localhost:*) ;;
    *) echo 'This holdout requires a disposable loopback S3 fixture' >&2; exit 2 ;;
esac
ns="ravel-project-wide-$(basename "$root")"
r() { local at=$1; shift; "$bin" --json --at "$root/$at" "$@"; }
s3() { local at=$1; shift; r "$at" remote s3 --endpoint "$RAVEL_S3_TEST_ENDPOINT"     --bucket "$RAVEL_S3_TEST_BUCKET" --region us-east-1 --prefix "$ns" "$@"; }
deny_budget() {
    if "$@" >"$root/budget-refused.stdout" 2>"$root/budget-refused.stderr"; then
        echo 'Unexpected S3 Project under-budget success' >&2; exit 1
    fi
    grep -q 'byte limit\|byte budget' "$root/budget-refused.stderr"
}
mkdir "$root/project"
for label in app lib; do
    if [[ "$label" == app ]]; then input="$app_git"; pin="$app_pin"; else input="$lib_git"; pin="$lib_pin"; fi
    r . git import "$input" --from-commit "$pin" --preserve-signed --preserve-encoding         --preserve-gitlinks --group-metadata --compact-blobs --into "$root/$label" >/dev/null
    r "$label" show @ |jq -er .id >"$root/$label.native-base"
done
r project project init wide-portable >/dev/null
for label in app lib; do
    r project project component add "$label" --repo "$root/$label" --mount "$label" >/dev/null
done
project=$(r project project show |jq -er .project.id)
initial=$(r project project snapshot create |jq -er .snapshot.id)
s3 project init --wide-blobs >/dev/null
s3 project project-push --from "$initial" >/dev/null
s3 . project-clone --project "$project" --expect-snapshot "$initial" --into "$root/peer" >/dev/null
file="$root/app/ravel-project-wide.bin"
truncate -s "$image_bytes" "$file"
printf 'app head information' | dd of="$file" bs=1 seek=9361 conv=notrunc status=none
printf 'app tail information' | dd of="$file" bs=1 seek="$((image_bytes - 32))" conv=notrunc status=none
sha256sum "$file"|cut -d' ' -f1 >"$root/expected.sha256"
r app add ravel-project-wide.bin >/dev/null
r app commit -m 'Wide exact Project Blob' --author-name Fixture --author-email fixture@example.test >/dev/null
rm -- "$file"
tip=$(r project project snapshot create --expect "$initial" --pin app=@ --pin lib=@ |jq -er .snapshot.id)
deny_budget s3 project project-push --from "$tip" --expect "$initial" --byte-budget 1
if (( image_bytes >= 2 << 30 )); then
    deny_budget s3 project project-push --from "$tip" --expect "$initial"
fi
test "$(s3 . project-describe --project "$project" |jq -er .inventory.snapshot)" = "$initial"
declare -a paged=()
if [[ "${RAVEL_S3_PROJECT_PAGED_TRANSITION:-0}" == 1 ]]; then
    paged+=(--paged-bank)
fi
s3 project project-push --from "$tip" --expect "$initial" --byte-budget "$cap" "${paged[@]}" >"$root/push.json"
for label in project app lib; do mv "$root/$label" "$root/$label-offline"; done
test "$(s3 . project-describe --project "$project" |jq -er .inventory.snapshot)" = "$tip"

# The reader's body budget depends on what it selects, not unavailable sibling payload.
s3 . project-clone-component --project "$project" --component lib --expect-snapshot "$tip"     --into "$root/lib-only" >"$root/selected-lib.json"
test "$(r lib-only show @ |jq -er .id)" = "$(cat "$root/lib.native-base")"
s3 . project-export-paths --project "$project" --component lib --expect-snapshot "$tip"     --select qoi.h --into "$root/headers-only" >/dev/null
git -C "$lib_git" show "$lib_pin:qoi.h" >"$root/lib-header"
cmp "$root/headers-only/qoi.h" "$root/lib-header"

deny_budget s3 . project-clone --project "$project" --expect-snapshot "$tip"     --into "$root/clone-refused" --byte-budget 1
test ! -e "$root/clone-refused"
s3 . project-clone --project "$project" --expect-snapshot "$tip" --into "$root/cloned"     --byte-budget "$cap" >"$root/clone.json"
r cloned project doctor "$tip" --deep >"$root/whole-deep.json"
rm -rf -- "$root/cloned"

deny_budget s3 peer project-fetch --into incoming --expect-snapshot "$tip" --byte-budget 1
test "$(r peer project snapshot tracking|jq -c .tracking)" = '[]'
s3 peer project-fetch --into incoming --expect-snapshot "$tip" --byte-budget "$cap" >"$root/fetch.json"
test "$(r peer project snapshot show tracking:incoming |jq -er .snapshot.id)" = "$tip"
test "$(r peer project snapshot show main |jq -er .snapshot.id)" = "$initial"
r peer project doctor tracking:incoming --deep >"$root/fetch-deep.json"
rm -rf -- "$root/peer"

deny_budget s3 . project-clone-component --project "$project" --component app     --expect-snapshot "$tip" --into "$root/app-refused" --byte-budget 1
test ! -e "$root/app-refused"
s3 . project-clone-component --project "$project" --component app --expect-snapshot "$tip"     --into "$root/app-only" --byte-budget "$cap" >"$root/selected-app.json"
r app-only verify --deep >"$root/app-deep.json"
r app-only materialize --path ravel-project-wide.bin --into "$root/recovered" >/dev/null
sha256sum "$root/recovered/ravel-project-wide.bin" |cut -d' ' -f1 |cmp - "$root/expected.sha256"
packed_proof=null
if [[ "${RAVEL_S3_PROJECT_PACKED_COMPONENT_PROOF:-0}" == 1 ]]; then
    deny_budget s3 . project-clone-component --project "$project" --component app --packed \
        --expect-snapshot "$tip" --into "$root/packed-refused" --byte-budget 1
    test ! -e "$root/packed-refused"
    if s3 . project-clone-component --project "$project" --component app --packed \
        --expect-snapshot "$initial" --into "$root/stale-packed" --byte-budget "$cap" >"$root/stale.json" 2>&1; then
        echo 'Unexpected stale packed component success' >&2; exit 1
    fi
    test ! -e "$root/stale-packed"
    s3 . project-clone-component --project "$project" --component app --packed \
        --expect-snapshot "$tip" --into "$root/app-packed" --byte-budget "$cap" >"$root/packed-app.json"
    r app-packed verify --deep >"$root/packed-deep.json"
    jq -e '.projection.packed_storage.pack.entries > 0' "$root/packed-app.json" >/dev/null
    jq -S '.projection | del(.packed_storage)' "$root/packed-app.json" >"$root/packed-logical.json"
    jq -S '.projection' "$root/selected-app.json" | cmp - "$root/packed-logical.json"
    jq -S '.verification' "$root/packed-deep.json" >"$root/packed-deep.sorted"
    jq -S '.verification' "$root/app-deep.json" | cmp - "$root/packed-deep.sorted"
    r app-packed materialize --path ravel-project-wide.bin --into "$root/recovered-packed" >/dev/null
    sha256sum "$root/recovered-packed/ravel-project-wide.bin" |cut -d' ' -f1 |
        cmp - "$root/expected.sha256"
    loose_allocated=$(du -s -B1 "$root/app-only"|cut -f1)
    pack_allocated=$(du -s -B1 "$root/app-packed"|cut -f1)
    packed_proof=$(jq -c --argjson loose "$loose_allocated" --argjson packed "$pack_allocated"         '{ordinary_allocated_bytes:$loose,packed_allocated_bytes:$packed,exact_projection:true,
          exact_materialized_blob:true,under_budget_and_stale_refused:true,
          storage:.projection.packed_storage}' "$root/packed-app.json")
fi
jq -cn --arg app "$app_pin" --arg lib "$lib_pin" --arg exact "$tip" --argjson blob "$image_bytes" --argjson packed "$packed_proof" --slurpfile push "$root/push.json" --slurpfile clone "$root/clone.json"     --slurpfile fetch "$root/fetch.json" --slurpfile lib_only "$root/selected-lib.json"     --slurpfile app_only "$root/selected-app.json"     '{source_git_pins:[$app,$lib],exact_snapshot:$exact,large_blob_bytes:$blob,
      published_project_bytes:$push[0].project_transfer.object_bytes,
      whole_project_bytes:$clone[0].project_transfer.object_bytes,
      tracking_copied_bytes:$fetch[0].project_fetch.copied_bytes,
      app_only_bytes:$app_only[0].projection.object_bytes,
      lib_only_bytes:$lib_only[0].projection.object_bytes,
      sibling_path_selected_at_default_budget:true,compared_materialized_bytes:true,
      multiple_deep_verifications:true,originals_offline:true,under_budget_no_publication:true,
      packed_component:$packed}'
