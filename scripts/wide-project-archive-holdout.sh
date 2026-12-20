#!/usr/bin/env bash
# Two unrelated real Git histories, distinct large files, and exact ref recovery.
set -euo pipefail
test "$#" -eq 6 || {
    echo 'Usage: wide-project-archive-holdout.sh RAVEL APP_GIT APP_PIN LIB_GIT LIB_PIN SCRATCH' >&2
    exit 2
}
bin=$(realpath "$1")
app=$(realpath "$2")
ap=$(git -C "$app" rev-parse --verify "$3^{commit}")
lib=$(realpath "$4")
lp=$(git -C "$lib" rev-parse --verify "$5^{commit}")
root=$(mktemp -d "$(realpath "$6")/ravel-project-archive.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
each=${RAVEL_PROJECT_ARCHIVE_FIXTURE_BYTES:-1082130432}
[[ "$each" =~ ^[1-9][0-9]{6,9}$ ]]
cap=$((4 << 30))
r() { local at=$1; shift; "$bin" --json --at "$root/$at" "$@"; }
reject() {
    if "$@" >"$root/no.out" 2>"$root/no.err"; then
        echo 'Unexpected Project archive admission' >&2; exit 1
    fi
    grep -q 'byte budget\|byte limit\|2 GiB budget' "$root/no.err"
}
mkdir "$root/project"
for label in app lib; do
    if [[ "$label" == app ]]; then path=$app; pin=$ap; else path=$lib; pin=$lp; fi
    r . git import "$path" --from-commit "$pin" --preserve-signed --preserve-encoding \
        --preserve-gitlinks --group-metadata --compact-blobs --into "$root/$label" >/dev/null
done
r project project init wide-offline >/dev/null
for label in app lib; do
    r project project component add "$label" --repo "$root/$label" --mount "$label" >/dev/null
done
base=$(r project project snapshot create | jq -er .snapshot.id)
r project project snapshot fork baseline --from "$base" >/dev/null
for label in app lib; do
    file="$root/$label/archive-wide.bin"
    truncate -s "$each" "$file"
    printf '%s fixture front' "$label" | dd of="$file" bs=1 seek=9311 conv=notrunc status=none
    printf '%s fixture back' "$label" | dd of="$file" bs=1 seek="$((each - 32))" conv=notrunc status=none
    sha256sum "$file" | cut -d' ' -f1 >"$root/$label.hash"
    r "$label" add archive-wide.bin >/dev/null
    r "$label" commit -m "Wide $label archive fixture" --author-name Fixture --author-email fixture@example.test >/dev/null
    rm -- "$file"
done
tip=$(r project project snapshot create --expect "$base" --pin app=@ --pin lib=@ | jq -er .snapshot.id)
reject r project project bundle-refs --compact --into "$root/refused-write" --byte-budget "$each"
if (( 2*each > 2 << 30 )); then
    reject r project project bundle-refs --compact --into "$root/refused-write"
fi
test ! -e "$root/refused-write"
r project project bundle-refs --compact --into "$root/refs" --byte-budget "$cap" >"$root/refs.json"
r project project bundle "$tip" --compact --into "$root/snapshot" --byte-budget "$cap" >"$root/snapshot.json"
for label in project app lib; do mv "$root/$label" "$root/$label-offline"; done
if [[ "${RAVEL_ARCHIVE_DROP_DISPOSABLE_SOURCE:-0}" == 1 ]]; then
    # Only these newly generated fixture copies, never either Git input.
    rm -rf -- "$root/project-offline" "$root/app-offline" "$root/lib-offline"
fi
reject r . project verify-bundle-refs "$root/refs" --scratch "$root" --byte-budget "$each"
reject r . project restore-refs "$root/refs" --into "$root/refused-read" --byte-budget "$each"
test ! -e "$root/refused-read"
if (( 2*each > 2 << 30 )); then
    reject r . project restore-refs "$root/refs" --into "$root/refused-read"
fi
r . project verify-bundle "$root/snapshot" --scratch "$root" --byte-budget "$cap" >"$root/snapshot-verified.json"
cmp <(jq -cS .exchange "$root/snapshot.json") <(jq -cS .exchange "$root/snapshot-verified.json")
r . project verify-bundle-refs "$root/refs" --scratch "$root" --byte-budget "$cap" >"$root/refs-verified.json"
r . project restore-refs "$root/refs" --into "$root/restored" --byte-budget "$cap" >"$root/refs-restored.json"
cmp <(jq -cS .exchange "$root/refs.json") <(jq -cS .exchange "$root/refs-verified.json")
cmp <(jq -cS .exchange "$root/refs.json") <(jq -cS .exchange "$root/refs-restored.json")
r restored project doctor --all-refs --deep >"$root/deep.json"
test "$(jq -er .verification.refs.main "$root/deep.json")" = "$tip"
test "$(jq -er .verification.refs.baseline "$root/deep.json")" = "$base"
r restored project workspace create recovered --from "$tip" >/dev/null
r restored project workspace materialize recovered --into "$root/files" >/dev/null
for label in app lib; do
    sha256sum "$root/files/$label/archive-wide.bin" | cut -d' ' -f1 | cmp - "$root/$label.hash"
done
if [[ "${RAVEL_ARCHIVE_COMPARE_PACKED:-0}" == 1 ]]; then
    reject r . project restore-refs "$root/refs" --into "$root/refused-packed" --packed --byte-budget "$each"
    test ! -e "$root/refused-packed"
    r . project verify-bundle "$root/snapshot" --scratch "$root" --packed --byte-budget "$cap" >"$root/snapshot-packed.json"
    r . project verify-bundle-refs "$root/refs" --scratch "$root" --packed --byte-budget "$cap" >"$root/refs-packed-verified.json"
    r . project restore-refs "$root/refs" --into "$root/packed" --packed --byte-budget "$cap" >"$root/refs-packed.json"
    cmp <(jq -cS .exchange "$root/snapshot.json") <(jq -cS '.exchange | del(.packed_repositories)' "$root/snapshot-packed.json")
    cmp <(jq -cS .exchange "$root/refs.json") <(jq -cS '.exchange | del(.packed_repositories)' "$root/refs-packed-verified.json")
    cmp <(jq -cS .exchange "$root/refs.json") <(jq -cS '.exchange | del(.packed_repositories)' "$root/refs-packed.json")
    r packed project doctor --all-refs --deep >"$root/packed-deep.json"
    cmp <(jq -cS .verification "$root/deep.json") <(jq -cS .verification "$root/packed-deep.json")
    r packed project workspace create recovered --from "$tip" >/dev/null
    r packed project workspace materialize recovered --into "$root/packed-files" >/dev/null
    cmp "$root/files/app/Cargo.toml" "$root/packed-files/app/Cargo.toml"
    cmp "$root/files/lib/qoi.h" "$root/packed-files/lib/qoi.h"
    for label in app lib; do
        sha256sum "$root/packed-files/$label/archive-wide.bin" | cut -d' ' -f1 | cmp - "$root/$label.hash"
    done
    loose_bytes=$(du -s -B1 "$root/restored/.ravel-project/repositories" | cut -f1)
    packed_bytes=$(du -s -B1 "$root/packed/.ravel-project/repositories" | cut -f1)
    jq -ecn --arg app "$ap" --arg lib "$lp" --argjson loose "$loose_bytes" \
      --argjson packed "$packed_bytes" --slurpfile proof "$root/refs-packed.json" '
      $proof[0].exchange as $e
      | select(($e.packed_repositories | length) == 2)
      | {source_git_pins:[$app,$lib],exact_refs:$e.refs,object_count:$e.objects,decoded_bytes:$e.object_bytes,
         loose_allocated_bytes:$loose,packed_allocated_bytes:$packed,
         verified_pack_rows:[$e.packed_repositories[].packs[].entries],
         offline:true,decoded_budget_refused:true,exact_component_bytes:true,
         standalone_and_named_packed_rehearsals:true}'
fi
jq -cn --arg app "$ap" --arg lib "$lp" --arg baseline "$base" --arg tip "$tip" \
   --argjson each "$each" --argjson wire "$(stat -c %s "$root/refs")" --slurpfile refs "$root/refs.json" \
   '{source_git_pins:[$app,$lib],baseline:$baseline,tip:$tip,large_bytes_per_component:$each,encoded_archive_bytes:$wire,
     exact_refs:$refs[0].exchange.refs,decoded_bytes:$refs[0].exchange.object_bytes,
     matched_both_files:true,independent_budget_refusal:true,standalone_snapshot_verified:true,source_paths_offline:true}'
