#!/usr/bin/env bash
# Cross the old catalog count with an imported chain and a separate real QOI repo.
set -euo pipefail
test "$#" -eq 5 || {
    echo 'Usage: s3-project-paged-bank-holdout.sh NEW_RAVEL OLD_RAVEL QOI_GIT QOI_PIN SCRATCH' >&2
    exit 2
}
bin=$(realpath "$1")
old=$(realpath "$2")
qoi=$(realpath "$3")
qoi_pin=$(git -C "$qoi" rev-parse --verify "$4^{commit}")
root=$(mktemp -d "$(realpath "$5")/ravel-project-pages.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
count=${RAVEL_S3_PAGED_COMMITS:-131073}
[[ "$count" =~ ^[1-9][0-9]{0,5}$ ]]
: "${RAVEL_S3_TEST_ENDPOINT:?loopback fixture endpoint}"
: "${RAVEL_S3_TEST_BUCKET:?disposable fixture bucket}"
case "$RAVEL_S3_TEST_ENDPOINT" in
    http://127.0.0.1:*|http://localhost:*) ;;
    *) echo 'This holdout requires a disposable loopback S3 fixture' >&2; exit 2 ;;
esac
ns="paged-$(basename "$root")"
r() { local at=$1; shift; "$bin" --json --at "$root/$at" "$@"; }
remote() { local at=$1; shift; r "$at" remote s3 --endpoint "$RAVEL_S3_TEST_ENDPOINT" \
    --bucket "$RAVEL_S3_TEST_BUCKET" --region us-east-1 --prefix "$ns" "$@"; }
get() {
    curl -fsS --max-time 20 --aws-sigv4 'aws:amz:us-east-1:s3' \
        --user "$AWS_ACCESS_KEY_ID:$AWS_SECRET_ACCESS_KEY" \
        "$RAVEL_S3_TEST_ENDPOINT/$RAVEL_S3_TEST_BUCKET/$ns/$1"
}
git init -q --bare --initial-branch=main "$root/native-input.git"
python3 - "$count" <<'PY' | git -C "$root/native-input.git" fast-import --quiet
import sys
amount = int(sys.argv[1])
out = sys.stdout.buffer
out.write(b"blob\nmark :1\ndata 25\nunmodified fixture bytes!\n")
for i in range(amount):
    msg = f"catalog history {i}".encode()
    out.write(f"commit refs/heads/main\ncommitter Fixture <fixture@example.test> {1600000000+i} +0000\ndata {len(msg)}\n".encode())
    out.write(msg + b"\n")
    if i == 0:
        out.write(b"M 100644 :1 payload\n")
    out.write(b"\n")
out.write(b"done\n")
PY
git_tip=$(git -C "$root/native-input.git" rev-parse --verify HEAD)
test "$(git -C "$root/native-input.git" rev-list --count HEAD)" = "$count"
r . git import "$root/native-input.git" --from-commit "$git_tip" --group-metadata --compact-blobs --into "$root/app" >/dev/null
r . git import "$qoi" --from-commit "$qoi_pin" --preserve-signed --preserve-encoding --preserve-gitlinks --group-metadata --compact-blobs --into "$root/lib" >/dev/null
app_tip=$(r app show @ | jq -er .id)
lib_tip=$(r lib show @ | jq -er .id)
mkdir "$root/project"
r project project init catalog-scale >/dev/null
components=(app lib)
if [[ "${RAVEL_S3_PAGED_SPARSE_COMPONENT:-0}" == 1 ]]; then
    components+=(tiny)
    mkdir "$root/tiny"
    r tiny init >/dev/null
    git -C "$qoi" show "$qoi_pin:qoi.h" >"$root/tiny/qoi.h"
    r tiny add qoi.h >/dev/null
    r tiny commit -m 'Exact real QOI header packaging component' --author-name Fixture \
        --author-email fixture@example.test >/dev/null
fi
for component in "${components[@]}"; do
    r project project component add "$component" --repo "$root/$component" --mount "$component" >/dev/null
done
project=$(r project project show | jq -er .project.id)
snapshot=$(r project project snapshot create | jq -er .snapshot.id)
remote project init >/dev/null
if (( count >= 131072 )); then
    if remote project project-push --from "$snapshot" >"$root/refused.out" 2>"$root/refused.err"; then
        echo 'Legacy catalog unexpectedly accepted the wide history' >&2; exit 1
    fi
    grep -q 'legacy record limit' "$root/refused.err"
fi
remote project project-push --from "$snapshot" --paged-bank >"$root/push.json"
remote project project-push --from "$snapshot" --expect "$snapshot" >"$root/reconcile.json"
compact_control=null
if [[ "${RAVEL_S3_PAGED_COMPACT_CONTROL:-0}" == 1 ]]; then
    plain_bank=$(get "projects/$project/refs/main"|jq -er .bank)
    get "project-object-banks/$plain_bank" >"$root/plain-catalog-root"
    plain_catalog_bytes=$(( $(wc -c <"$root/plain-catalog-root") +
        $(tail -n +2 "$root/plain-catalog-root"|jq -er '[.pages[].bytes]|add') ))
    remote . project-clone-component --project "$project" --component lib --expect-snapshot "$snapshot" \
        --sparse-catalog --packed --into "$root/plain-verified" >"$root/plain-verified.json"
    remote project project-push --from "$snapshot" --expect "$snapshot" --compact-catalog >"$root/compact-upgrade.json"
    upgraded=$(get "projects/$project/refs/main"|jq -er .bank)
    test "$plain_bank" != "$upgraded"
    remote project project-push --from "$snapshot" --expect "$snapshot" >"$root/compact-reconcile.json"
    test "$(get "projects/$project/refs/main"|jq -er .bank)" = "$upgraded"
    jq -e '.project_transfer.object_transfer.copied_records == 0' "$root/compact-upgrade.json" >/dev/null
    remote . project-clone-component --project "$project" --component lib --expect-snapshot "$snapshot" \
        --sparse-catalog --packed --into "$root/compact-verified" >"$root/compact-verified.json"
    jq -S '.projection | del(.catalog_bytes)' "$root/plain-verified.json" >"$root/plain-exact"
    jq -S '.projection | del(.catalog_bytes)' "$root/compact-verified.json"|cmp - "$root/plain-exact"
    get "project-object-banks/$upgraded" >"$root/compact-catalog-root"
    compressed_pages=$(tail -n +2 "$root/compact-catalog-root"|jq -er '[.pages[]|select(.decoded_bytes != null)]|length')
    test "$compressed_pages" -gt 0
    compact_catalog_bytes=$(( $(wc -c <"$root/compact-catalog-root") +
        $(tail -n +2 "$root/compact-catalog-root"|jq -er '[.pages[].bytes]|add') ))
    test "$compact_catalog_bytes" -lt "$plain_catalog_bytes"
    compact_control=$(jq -cn --arg before "$plain_bank" --arg after "$upgraded" \
        --argjson ordinary "$plain_catalog_bytes" --argjson compact "$compact_catalog_bytes" \
        --argjson pages "$compressed_pages" --slurpfile old "$root/plain-verified.json" \
        --slurpfile new "$root/compact-verified.json" \
        '{plain_bank:$before,compact_bank:$after,compressed_pages:$pages,
          plain_catalog_bytes:$ordinary,compact_catalog_bytes:$compact,
          plain_selected_bytes:$old[0].projection.catalog_bytes,
          compact_selected_bytes:$new[0].projection.catalog_bytes,
          exact_same_snapshot:true,exact_packed_receipts:true,uploaded_no_object_bodies:true,
          default_repeat_retained_compact_bank:true}')
fi
for part in project "${components[@]}"; do mv "$root/$part" "$root/$part-offline"; done
if "$old" --json remote s3 --endpoint "$RAVEL_S3_TEST_ENDPOINT" \
    --bucket "$RAVEL_S3_TEST_BUCKET" --region us-east-1 --prefix "$ns" \
    project-describe --project "$project" >"$root/old.out" 2>"$root/old.err"; then
    echo 'Old reader unexpectedly opened a paged native bank' >&2; exit 1
fi
test "$(remote . project-describe --project "$project" | jq -er .inventory.snapshot)" = "$snapshot"
remote . project-clone-component --project "$project" --component lib --expect-snapshot "$snapshot" --into "$root/lib-only" >"$root/selected.json"
test "$(r lib-only show @ | jq -er .id)" = "$lib_tip"
remote . project-export-paths --project "$project" --component lib --expect-snapshot "$snapshot" --select qoi.h --into "$root/qoi-only" >"$root/qoi-path.json"
git -C "$qoi" show "$qoi_pin:qoi.h"|cmp - "$root/qoi-only/qoi.h"
composed_bytes=0
if [[ "${RAVEL_S3_PAGED_COMPOSED:-0}" == 1 ]]; then
    remote . project-export-workspace --project "$project" --expect-snapshot "$snapshot" \
        --select app/payload --select lib/qoi.h --into "$root/composed" >"$root/composed.json"
    git -C "$root/native-input.git" show "$git_tip:payload"|cmp - "$root/composed/app/payload"
    cmp "$root/qoi-only/qoi.h" "$root/composed/lib/qoi.h"
    composed_bytes=$(jq -er .transferred_descriptor_bytes "$root/composed.json")
fi
sparse_component=null
if [[ "${RAVEL_S3_PAGED_SPARSE_COMPONENT:-0}" == 1 ]]; then
    remote . project-clone-component --project "$project" --component tiny --expect-snapshot "$snapshot" \
        --packed --into "$root/tiny-complete" >"$root/component-full.json"
    remote . project-clone-component --project "$project" --component tiny --expect-snapshot "$snapshot" \
        --packed --sparse-catalog --into "$root/tiny-sparse" >"$root/component-sparse.json"
    r tiny-sparse verify --deep >/dev/null
    r tiny-sparse materialize --into "$root/tiny-materialized" >/dev/null
    cmp "$root/tiny-offline/qoi.h" "$root/tiny-materialized/qoi.h"
    jq -S '.projection | del(.catalog_bytes)' "$root/component-full.json" >"$root/full-exact.json"
    jq -S '.projection | del(.catalog_bytes)' "$root/component-sparse.json" |cmp - "$root/full-exact.json"
    remote . project-clone-component --project "$project" --component lib --expect-snapshot "$snapshot" \
        --sparse-catalog --into "$root/full-qoi-sparse" >"$root/full-qoi-sparse.json"
    jq -S '.projection | del(.catalog_bytes)' "$root/selected.json" >"$root/qoi-exact.json"
    jq -S '.projection | del(.catalog_bytes)' "$root/full-qoi-sparse.json" |cmp - "$root/qoi-exact.json"
    r full-qoi-sparse verify --deep >/dev/null
    sparse_component=$(jq -cn --slurpfile before "$root/component-full.json" \
        --slurpfile after "$root/component-sparse.json" --slurpfile qoi "$root/full-qoi-sparse.json" \
        '{full_catalog_bytes:$before[0].projection.catalog_bytes,
          tiny_catalog_bytes:$after[0].projection.catalog_bytes, exact_selected_body:true,
          full_history_qoi_catalog_bytes:$qoi[0].projection.catalog_bytes,
          tiny_objects:$after[0].projection.objects, historic_qoi_objects:$qoi[0].projection.objects}')
    jq -e '.tiny_catalog_bytes < .full_catalog_bytes and .tiny_catalog_bytes < .full_history_qoi_catalog_bytes' \
        <<<"$sparse_component" >/dev/null
fi
# Independent provider read of the immutable root, not an inferred row estimate.
ref_id=$(get "projects/$project/refs/main" | jq -er .bank)
get "project-object-banks/$ref_id" >"$root/catalog-root"
catalog_bytes=$(( $(wc -c <"$root/catalog-root") + $(tail -n +2 "$root/catalog-root" | jq -er '[.pages[].bytes]|add') ))
catalog_path_bytes=$(jq -er .transferred_descriptor_bytes "$root/qoi-path.json")
test "$catalog_path_bytes" -lt "$catalog_bytes"
test "$composed_bytes" -lt "$catalog_bytes"
if (( count >= 131072 )); then
    test "$catalog_path_bytes" -lt "$((catalog_bytes / 5))"
fi
remote . project-clone --project "$project" --expect-snapshot "$snapshot" --into "$root/restored" >"$root/cloned.json"
r restored project doctor "$snapshot" --deep >/dev/null
push_count=$(jq -er .project_transfer.objects "$root/push.json")
test "$(jq -er .project_transfer.objects "$root/cloned.json")" = "$push_count"
test "$(jq -er .project_transfer.object_bytes "$root/cloned.json")" = "$(jq -er .project_transfer.object_bytes "$root/push.json")"
jq -cn --arg git_tip "$git_tip" --arg qoi_pin "$qoi_pin" --arg app "$app_tip" --arg lib "$lib_tip" \
    --arg snapshot "$snapshot" --argjson commits "$count" \
    --argjson catalog_bytes "$catalog_bytes" --argjson catalog_path_bytes "$catalog_path_bytes" --argjson composed_bytes "$composed_bytes" --slurpfile push "$root/push.json" \
    --argjson sparse_component "$sparse_component" \
    --argjson compact_control "$compact_control" \
    --slurpfile clone "$root/cloned.json" --slurpfile selected "$root/selected.json" \
    '{synthetic_git_commits:$commits,git_tip:$git_tip,qoi_pin:$qoi_pin,
      exact_native_tips:[$app,$lib],snapshot:$snapshot,objects:$push[0].project_transfer.objects,
      object_bytes:$push[0].project_transfer.object_bytes,cloned_objects:$clone[0].project_transfer.objects,
      selected_lib_bytes:$selected[0].projection.object_bytes,catalog_bytes:$catalog_bytes,
      selected_path_catalog_bytes:$catalog_path_bytes,composed_path_catalog_bytes:$composed_bytes,deep_qualified:true,
      old_reader_refused:true,source_paths_offline:true,exact_qoi_header:true,sparse_component:$sparse_component,compact_control:$compact_control}'
