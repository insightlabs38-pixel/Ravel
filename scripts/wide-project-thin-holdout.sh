#!/usr/bin/env bash
# Reuse a large verified two-repository base without writing a full live delta target.
set -euo pipefail
test "$#" -eq 6 || {
    echo 'Usage: wide-project-thin-holdout.sh RAVEL APP_GIT APP_PIN LIB_GIT LIB_PIN SCRATCH' >&2
    exit 2
}
bin=$(realpath "$1")
app=$(realpath "$2")
ap=$(git -C "$app" rev-parse --verify "$3^{commit}")
lib=$(realpath "$4")
lp=$(git -C "$lib" rev-parse --verify "$5^{commit}")
root=$(mktemp -d "$(realpath "$6")/ravel-project-wide-thin.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
each=${RAVEL_THIN_PROJECT_FIXTURE_BYTES:-1082130432}
[[ "$each" =~ ^[1-9][0-9]{6,9}$ ]]
cap=$((4 << 30))
r() { local at=$1; shift; "$bin" --json --at "$root/$at" "$@"; }
reject() {
    if "$@" >"$root/no.out" 2>"$root/no.err"; then
        echo 'Unexpected thin archive admission' >&2; exit 1
    fi
    grep -q 'byte budget\|byte limit\|2 GiB budget' "$root/no.err"
}
mkdir "$root/project"
for label in app lib; do
    if [[ "$label" == app ]]; then git_repo=$app; pin=$ap; else git_repo=$lib; pin=$lp; fi
    r . git import "$git_repo" --from-commit "$pin" --preserve-signed --preserve-encoding \
        --preserve-gitlinks --group-metadata --compact-blobs --into "$root/$label" >/dev/null
done
r project project init thin-wide >/dev/null
for label in app lib; do
    r project project component add "$label" --repo "$root/$label" --mount "$label" >/dev/null
    file="$root/$label/base-wide.bin"
    truncate -s "$each" "$file"
    printf '%s baseline front' "$label" | dd of="$file" bs=1 seek=7901 conv=notrunc status=none
    printf '%s baseline tail' "$label" | dd of="$file" bs=1 seek="$((each - 32))" conv=notrunc status=none
    sha256sum "$file" |cut -d' ' -f1 >"$root/$label.sha"
    r "$label" add base-wide.bin >/dev/null
    r "$label" commit -m "Wide base $label" --author-name Fixture --author-email fixture@example.test >/dev/null
    rm -- "$file"
done
base=$(r project project snapshot create | jq -er .snapshot.id)
r project project snapshot fork previous --from "$base" >/dev/null
r project project bundle-refs --compact --into "$root/base" --byte-budget "$cap" >"$root/base.json"
printf 'small new application revision\n' >"$root/app/tiny"
r app add tiny >/dev/null
r app commit -m 'Small successor' --author-name Fixture --author-email fixture@example.test >/dev/null
head=$(r project project snapshot create --expect "$base" --pin app=@ | jq -er .snapshot.id)
if (( 2*each > 2 << 30 )); then
    reject r project project bundle-delta-live "$root/base" --into "$root/refused"
fi
reject r project project bundle-delta-live "$root/base" --into "$root/refused" --base-byte-budget 1 --target-byte-budget "$cap"
reject r project project bundle-delta-live "$root/base" --into "$root/refused" --base-byte-budget "$cap" --target-byte-budget 1
test ! -e "$root/refused"
r project project bundle-delta-live "$root/base" --into "$root/delta" --base-byte-budget "$cap" --target-byte-budget "$cap" >"$root/delta.json"
r project project bundle-refs --into "$root/expected" --byte-budget "$cap" >"$root/expected.json"
if [[ "${RAVEL_THIN_COMPARE_PACKED:-0}" == 1 ]]; then
    base_objects=$(jq -er .exchange.objects "$root/base.json")
    target_objects=$(jq -er .exchange.objects "$root/expected.json")
    r . project bundle-delta "$root/base" "$root/expected" --into "$root/file-delta" \
        --base-byte-budget "$cap" --target-byte-budget "$cap" \
        --base-object-budget "$base_objects" --target-object-budget "$target_objects" >"$root/file-delta.json"
    cmp <(jq -er '.delta | [.base_digest, .target_digest][]' "$root/file-delta.json") \
        <(jq -er '.delta | [.base_digest, .target_digest][]' "$root/delta.json")
    r . project expand-bundle "$root/base" "$root/file-delta" --into "$root/file-expanded" \
        --base-byte-budget "$cap" --target-byte-budget "$cap" \
        --base-object-budget "$base_objects" --target-object-budget "$target_objects" >/dev/null
    cmp "$root/file-expanded" "$root/expected"
    rm -- "$root/file-expanded"
fi
sha256sum "$root/expected" | cut -d' ' -f1 >"$root/expected.sha"
rm -- "$root/expected"
for label in project app lib; do mv "$root/$label" "$root/$label-offline"; done
if [[ "${RAVEL_ARCHIVE_DROP_DISPOSABLE_SOURCE:-0}" == 1 ]]; then
    rm -rf -- "$root/project-offline" "$root/app-offline" "$root/lib-offline"
fi
reject r . project restore-refs "$root/delta" --base "$root/base" --into "$root/refused" --base-byte-budget "$cap" --target-byte-budget 1
test ! -e "$root/refused"
r . project verify-bundle-refs "$root/delta" --base "$root/base" --scratch "$root" \
    --base-byte-budget "$cap" --target-byte-budget "$cap" >"$root/verified.json"
r . project expand-bundle "$root/base" "$root/delta" --into "$root/expanded" \
    --base-byte-budget "$cap" --target-byte-budget "$cap" >"$root/expanded.json"
sha256sum "$root/expanded" | cut -d' ' -f1 | cmp - "$root/expected.sha"
rm -- "$root/expanded"
r . project restore-refs "$root/delta" --base "$root/base" --into "$root/recovered" \
    --base-byte-budget "$cap" --target-byte-budget "$cap" >"$root/restored.json"
cmp <(jq -cS .exchange "$root/expected.json") <(jq -cS .exchange "$root/verified.json")
cmp <(jq -cS .exchange "$root/expected.json") <(jq -cS .exchange "$root/restored.json")
r recovered project doctor --all-refs --deep >"$root/deep.json"
test "$(jq -er .verification.refs.main "$root/deep.json")" = "$head"
test "$(jq -er .verification.refs.previous "$root/deep.json")" = "$base"
r recovered project workspace create check --from "$head" >/dev/null
r recovered project workspace materialize check --into "$root/files" >/dev/null
printf 'small new application revision\n' | cmp - "$root/files/app/tiny"
for label in app lib; do
    sha256sum "$root/files/$label/base-wide.bin" |cut -d' ' -f1|cmp - "$root/$label.sha"
done
if [[ "${RAVEL_THIN_COMPARE_PACKED:-0}" == 1 ]]; then
    for slice in base target; do
        allowed_base="$base_objects"; allowed_target="$target_objects"
        if [[ "$slice" == base ]]; then allowed_base=$((base_objects - 1))
        else allowed_target=$((target_objects - 1)); fi
        if r . project restore-refs "$root/delta" --base "$root/base" --packed --into "$root/refused-count" \
            --base-byte-budget "$cap" --target-byte-budget "$cap" \
            --base-object-budget "$allowed_base" --target-object-budget "$allowed_target" \
            >"$root/no.out" 2>"$root/no.err"; then exit 1; fi
        test ! -e "$root/refused-count"
        grep -Eq 'object budget|verification.*budget|too many Project increment segments' "$root/no.err"
    done
    r . project restore-refs "$root/delta" --base "$root/base" --packed --into "$root/packed" \
        --base-byte-budget "$cap" --target-byte-budget "$cap" \
        --base-object-budget "$base_objects" --target-object-budget "$target_objects" >"$root/packed.json"
    mkdir "$root/check-packed"
    r . project verify-bundle-refs "$root/delta" --base "$root/base" --packed --scratch "$root/check-packed" \
        --base-byte-budget "$cap" --target-byte-budget "$cap" \
        --base-object-budget "$base_objects" --target-object-budget "$target_objects" >"$root/packed-rehearsal.json"
    test -z "$(ls -A "$root/check-packed")"
    cmp <(jq -cS .exchange "$root/expected.json") <(jq -cS '.exchange | del(.packed_repositories)' "$root/packed.json")
    cmp <(jq -cS .exchange "$root/expected.json") <(jq -cS '.exchange | del(.packed_repositories)' "$root/packed-rehearsal.json")
    r packed project workspace create check --from "$head" >/dev/null
    r packed project workspace materialize check --into "$root/packed-files" >/dev/null
    cmp "$root/files/app/tiny" "$root/packed-files/app/tiny"
    for label in app lib; do
        sha256sum "$root/packed-files/$label/base-wide.bin" |cut -d' ' -f1|cmp - "$root/$label.sha"
    done
    jq -ecn --arg app "$ap" --arg lib "$lp" --argjson base "$base_objects" --argjson target "$target_objects" \
        --argjson thin_bytes "$(wc -c <"$root/delta")" --slurpfile proof "$root/packed.json" \
        --slurpfile delta "$root/delta.json" '
        $proof[0].exchange as $e
        | select(($e.packed_repositories | length) == 2)
        | {source_git_pins:[$app,$lib],base_object_count:$base,target_object_count:$target,
           thin_bytes:$thin_bytes,decoded_target_bytes:$e.object_bytes,
           both_increment_writers_reconstruct_exact_target:true,
           target_archive_digest:$delta[0].delta.target_digest,
           exact_refs:$e.refs,exact_files:true,object_budgets_independent:true,
           verified_pack_rows:[$e.packed_repositories[].packs[].entries],
           source_offline:true,packed_rehearsal_cleaned_scratch:true}'
fi
jq -cn --arg app "$ap" --arg lib "$lp" --arg before "$base" --arg after "$head" \
    --argjson each "$each" --argjson delta_size "$(stat -c %s "$root/delta")" \
    --slurpfile original "$root/base.json" --slurpfile target "$root/expected.json" --slurpfile delta "$root/delta.json" \
    '{source_git_pins:[$app,$lib],base_snapshot:$before,target_snapshot:$after,
      each_large_file_bytes:$each,base_payload:$original[0].exchange.object_bytes,
      target_payload:$target[0].exchange.object_bytes,
      exact_refs:$target[0].exchange.refs,thin_archive_bytes:$delta_size,
      delta_receipt:$delta[0].delta,exact_raw_reconstruction:true,
      exact_materialized_files:true,independent_admission_refusal:true,source_paths_offline:true}'
