#!/usr/bin/env bash
# Use existing exact read-only native owners, then test a separate S3-only consumer.
set -euo pipefail
test "$#" -eq 8 || {
    echo 'Usage: s3-project-real-history-path-holdout.sh RAVEL NATIVE_QEMU QEMU_NATIVE_TIP QEMU_GIT QEMU_GIT_TIP NATIVE_QOI QOI_GIT SCRATCH' >&2
    exit 2
}
bin=$(realpath "$1")
app=$(realpath "$2")
app_tip=$3
qemu_git=$(realpath "$4")
qemu_pin=$(git -C "$qemu_git" rev-parse --verify "$5^{commit}")
lib=$(realpath "$6")
qoi_git=$(realpath "$7")
qoi_pin=97bacc86a9c4abf5a2d452102dc26546c4c670b9
root=$(mktemp -d "$(realpath "$8")/ravel-qemu-s3-catalog.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
full_component=${RAVEL_S3_QEMU_FULL_COMPONENT:-0}
whole_packed=${RAVEL_S3_QEMU_WHOLE_PACKED:-0}
flag=--paged-bank
if [[ "$whole_packed" == 1 ]]; then flag=--compact-catalog; fi
required_gib=11
available=$(df -PB1 "$root" | awk 'NR==2 {print $4}')
if ! [[ "$available" =~ ^[0-9]+$ ]] || (( available < required_gib << 30 )); then
    echo "Insufficient disposable space for this real-history test ($required_gib GiB required)." >&2
    exit 2
fi
cap=$((8 << 30))
: "${RAVEL_S3_TEST_ENDPOINT:?loopback fixture endpoint}"
: "${RAVEL_S3_TEST_BUCKET:?disposable fixture bucket}"
case "$RAVEL_S3_TEST_ENDPOINT" in
    http://127.0.0.1:*|http://localhost:*) ;;
    *) echo 'This holdout requires a disposable loopback S3 fixture' >&2; exit 2 ;;
esac
ns="ravel-real-$(basename "$root")"
r() { local at=$1; shift; "$bin" --json --at "$root/$at" "$@"; }
remote() { local at=$1; shift; r "$at" remote s3 --endpoint "$RAVEL_S3_TEST_ENDPOINT" \
    --bucket "$RAVEL_S3_TEST_BUCKET" --region us-east-1 --prefix "$ns" "$@"; }
mkdir "$root/project" "$root/consumer"
r project project init real-wide-history >/dev/null
r project project component add qemu --repo "$app" --mount qemu >/dev/null
r project project component add qoi --repo "$lib" --mount qoi >/dev/null
project=$(r project project show | jq -er .project.id)
snapshot=$(r project project snapshot create --pin "qemu=commit:$app_tip" --pin qoi=@ | jq -er .snapshot.id)
remote project init --wide-blobs >/dev/null
remote project project-push --from "$snapshot" "$flag" --byte-budget "$cap" >"$root/push.json"
mv "$root/project" "$root/original-project-offline"
remote consumer project-describe --project "$project" >"$root/described.json"
test "$(jq -er .inventory.snapshot "$root/described.json")" = "$snapshot"
remote consumer project-export-paths --project "$project" --expect-snapshot "$snapshot" \
    --component qemu --select VERSION --select include/qemu/osdep.h --select linux-user/syscall.c \
    --into "$root/qemu-selected" >"$root/qemu.json"
remote consumer project-export-paths --project "$project" --expect-snapshot "$snapshot" \
    --component qoi --select qoi.h --into "$root/qoi-selected" >"$root/qoi.json"
for path in VERSION include/qemu/osdep.h linux-user/syscall.c; do
    git -C "$qemu_git" show "$qemu_pin:$path" | cmp - "$root/qemu-selected/$path"
done
git -C "$qoi_git" show "$qoi_pin:qoi.h" | cmp - "$root/qoi-selected/qoi.h"
remote consumer project-export-workspace --project "$project" --expect-snapshot "$snapshot" \
    --select qemu/VERSION --select qoi/qoi.h --into "$root/composed" >"$root/composed.json"
cmp "$root/qemu-selected/VERSION" "$root/composed/qemu/VERSION"
cmp "$root/qoi-selected/qoi.h" "$root/composed/qoi/qoi.h"
if [[ -n "${RAVEL_REAL_S3_RECEIPTS_DIR:-}" ]]; then
    receipts=$(realpath "$RAVEL_REAL_S3_RECEIPTS_DIR")
    test -d "$receipts"
    for receipt in push described qemu qoi composed; do
        cp -- "$root/$receipt.json" "$receipts/$receipt.json"
    done
    printf '%s\n' "$project" >"$receipts/project.id"
    printf '%s\n' "$snapshot" >"$receipts/snapshot.id"
    printf '%s\n' 'Four exact selected Git paths and two composed paths passed.' >"$receipts/selected.exit"
fi
if [[ "$full_component" == 1 ]]; then
    # The provider's retained data is now reflected in the filesystem
    # count. Admit the distinct full reconstruction after that phase.
    available=$(df -PB1 "$root" | awk 'NR==2 {print $4}')
    if ! [[ "$available" =~ ^[0-9]+$ ]] || (( available < 8 << 30 )); then
        echo 'The verified published real bank needs 8 GiB of additional scratch for full component recovery.' >&2
        exit 2
    fi
    remote consumer project-clone-component --project "$project" --expect-snapshot "$snapshot" \
        --component qemu --byte-budget "$cap" --into "$root/qemu-clone" >"$root/qemu-clone.json"
    test "$(r qemu-clone show @ | jq -er .id)" = "$app_tip"
    r qemu-clone verify --deep >"$root/qemu-verified.json"
    r qemu-clone git gitlinks @ >"$root/qemu-gitlinks.json"
    git -C "$qemu_git" ls-tree -r "$qemu_pin" | awk '$1 == "160000" {print $4 " " $3}' |
        LC_ALL=C sort >"$root/qemu-expected-links"
    jq -r '.gitlinks[] | [.path,.commit] | join(" ")' "$root/qemu-gitlinks.json" |
        LC_ALL=C sort | cmp - "$root/qemu-expected-links"
    test "$(wc -l <"$root/qemu-expected-links")" -gt 0
    r qemu-clone materialize --path VERSION --into "$root/full-path" >/dev/null
    cmp "$root/qemu-selected/VERSION" "$root/full-path/VERSION"
    if [[ -n "${RAVEL_REAL_S3_RECEIPTS_DIR:-}" ]]; then
        for receipt in qemu-clone qemu-verified qemu-gitlinks; do
            cp -- "$root/$receipt.json" "$receipts/$receipt.json"
        done
    fi
fi
if [[ "$whole_packed" == 1 ]]; then
    available=$(df -PB1 "$root" | awk 'NR==2 {print $4}')
    if ! [[ "$available" =~ ^[0-9]+$ ]] || (( available < 8 << 30 )); then
        echo 'The verified bank needs 8 GiB of scratch for whole packed recovery.' >&2
        exit 2
    fi
    bank=$(remote consumer project-bank-pin --project "$project" --expect-snapshot "$snapshot" |
        jq -er .project_bank_pin.bank)
    remote consumer project-clone --packed --project "$project" --expect-snapshot "$snapshot" --bank "$bank" \
        --byte-budget "$cap" --into "$root/whole" >"$root/whole.json"
    jq -e '.project_transfer.repositories == 2 and .storage == "packed_independent_repositories"' "$root/whole.json" >/dev/null
    r whole project doctor "$snapshot" --deep >"$root/whole-verified.json"
    r whole project snapshot show "$snapshot" >"$root/whole-snapshot.json"
    for component in qemu qoi; do
        id=$(jq -er --arg component "$component" '.inventory.components[] | select(.name==$component).repository' "$root/described.json")
        jq -e --arg owner "$id" '.snapshot.pins[] | select(.repository==$owner)' "$root/whole-snapshot.json" >"$root/whole-$component-pin.json"
    done
    test "$(jq -er .commit "$root/whole-qemu-pin.json")" = "$app_tip"
    expected_qoi=$("$bin" --json --at "$lib" show @ | jq -er .id)
    test "$(jq -er .commit "$root/whole-qoi-pin.json")" = "$expected_qoi"
    qemu_owner=$(jq -er .repository "$root/whole-qemu-pin.json")
    r "whole/.ravel-project/repositories/$qemu_owner" git gitlinks "commit:$app_tip" >"$root/whole-gitlinks.json"
    git -C "$qemu_git" ls-tree -r "$qemu_pin" | awk '$1 == "160000" {print $4 " " $3}' |
        LC_ALL=C sort >"$root/qemu-expected-links"
    jq -r '.gitlinks[] | [.path,.commit] | join(" ")' "$root/whole-gitlinks.json" |
        LC_ALL=C sort | cmp - "$root/qemu-expected-links"
    test "$(wc -l <"$root/qemu-expected-links")" -gt 0
    r whole project workspace create exact --from "$snapshot" >/dev/null
    r whole project workspace materialize exact --select qemu/VERSION --select qoi/qoi.h --into "$root/whole-paths" >/dev/null
    cmp "$root/composed/qemu/VERSION" "$root/whole-paths/qemu/VERSION"
    cmp "$root/composed/qoi/qoi.h" "$root/whole-paths/qoi/qoi.h"
    if [[ -n "${RAVEL_REAL_S3_RECEIPTS_DIR:-}" ]]; then
        for receipt in whole whole-snapshot whole-verified whole-gitlinks whole-qemu-pin whole-qoi-pin; do
            cp -- "$root/$receipt.json" "$receipts/$receipt.json"
        done
        du -sB1 "$root/whole/.ravel-project/repositories" | awk '{print $1}' >"$receipts/whole.repository.alloc"
    fi
fi
get() {
    curl -fsS --max-time 20 --aws-sigv4 'aws:amz:us-east-1:s3' \
        --user "$AWS_ACCESS_KEY_ID:$AWS_SECRET_ACCESS_KEY" \
        "$RAVEL_S3_TEST_ENDPOINT/$RAVEL_S3_TEST_BUCKET/$ns/$1"
}
bank=$(get "projects/$project/refs/main" | jq -er .bank)
get "project-object-banks/$bank" >"$root/catalog-root"
headers=$(( $(wc -c <"$root/catalog-root") + $(tail -n +2 "$root/catalog-root" | jq -er '[.pages[].bytes]|add') ))
test "$(jq -er .project_transfer.objects "$root/push.json")" -ge 327331
for row in "$root/qemu.json" "$root/qoi.json" "$root/composed.json"; do
    test "$(jq -er .transferred_descriptor_bytes "$row")" -lt "$((headers / 5))"
done
jq -cn --arg qemu "$qemu_pin" --arg tip "$app_tip" --arg qoi "$qoi_pin" --arg snapshot "$snapshot" \
    --argjson entire_catalog "$headers" --argjson full_component "$full_component" --argjson whole_packed "$whole_packed" --slurpfile push "$root/push.json" \
    --slurpfile qemu_result "$root/qemu.json" --slurpfile qoi_result "$root/qoi.json" \
    --slurpfile composed "$root/composed.json" \
    '{qemu_git_tip:$qemu,qemu_native_tip:$tip,qoi_git_pin:$qoi,snapshot:$snapshot,
      catalog_bytes:$entire_catalog,native_objects:$push[0].project_transfer.objects,
      logical_bytes:$push[0].project_transfer.object_bytes,
      selected_qemu_catalog_bytes:$qemu_result[0].transferred_descriptor_bytes,
      selected_qoi_catalog_bytes:$qoi_result[0].transferred_descriptor_bytes,
      composed_catalog_bytes:$composed[0].transferred_descriptor_bytes,exact_composed_paths:2,
      selected_qemu_bytes:$qemu_result[0].transferred_object_bytes,
      selected_qoi_bytes:$qoi_result[0].transferred_object_bytes,
      original_project_offline:true,independent_s3_only_consumer:true,
      exact_git_paths:4,full_catalog_described:true,full_project_clone:($whole_packed == 1),
      full_qemu_component_verified:($full_component == 1)}'
