#!/usr/bin/env bash
# Rebind a disposable enrolled repository to a verified wide offline generation.
set -euo pipefail
test "$#" -eq 8 || {
    echo 'Usage: shared-metadata-group-qemu-holdout.sh RAVEL OLD_RAVEL NATIVE_REMOTE NATIVE_TIP LOCAL_GIT GIT_TIP EXACT_FILE SCRATCH' >&2
    exit 2
}
bin=$(realpath "$1")
old_bin=$(realpath "$2")
remote=$(realpath "$3")
native_tip=$4
git_source=$(realpath "$5")
git_tip=$6
sample=$7
root=$(mktemp -d "$(realpath "$8")/ravel-qemu-shared-groups.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
budget=$((8 << 30))
r() { local at=$1; shift; "$bin" --json --at "$root/$at" "$@"; }
pool=$(r . pool init "$root/source" | jq -er .pool.id)
mkdir "$root/member"
r member init --pool "$root/source" >/dev/null
r member remote fetch "$remote" --into retained --expect-head "$native_tip" --byte-budget "$budget" >"$root/fetch.json"
test "$(r member show branch:retained |jq -er .id)" = "$native_tip"
r . pool audit "$root/source" --deep --freeze-roots >"$root/roots.json"
roots=$(jq -er .audit.frozen_root_capture.root_set <"$root/roots.json")
du -sB1 "$root/source" |cut -f1 >"$root/source-physical"
declare -a image_options=()
if [[ "${RAVEL_POOL_GROUPED_IMAGE:-0}" == 1 ]]; then
    image_options+=(--group-metadata)
fi
r . pool checkpoint "$root/source" --expect-root-set "$roots" --into "$root/image" \
    --packed --byte-budget "$budget" "${image_options[@]}" >"$root/image.json"
expected=$(jq -er .checkpoint.checkpoint <"$root/image.json")
schema=$(jq -er .schema <"$root/image/RETAINED_CHECKPOINT.json")
if [[ "${RAVEL_POOL_GROUPED_IMAGE:-0}" == 1 ]]; then
    test "$schema" = 2
    r . pool verify-checkpoint "$root/image" --byte-budget "$budget" >"$root/verify-image.json"
    cmp <(jq -cS .checkpoint "$root/image.json") <(jq -cS .checkpoint "$root/verify-image.json")
    if "$old_bin" pool verify-checkpoint "$root/image" >"$root/old-image.out" 2>"$root/old-image.err"; then
        echo 'Old binary unexpectedly opened the version-2 checkpoint' >&2
        exit 1
    fi
    grep -q 'groups\|format\|layout' "$root/old-image.err"
fi
mv -- "$root/source" "$root/original-offline"
r . pool recover-checkpoint "$root/image" --into "$root/recovered"     --expect-checkpoint "$expected" --packed-live --group-metadata --byte-budget "$budget" >"$root/recovery.json"
test "$(jq -er .checkpoint.installed_pool_format <"$root/recovery.json")" = 3
if "$old_bin" --json pool status "$root/recovered" >"$root/old-reader.out" 2>"$root/old-reader.err"; then
    printf '%s\n' 'Old binary unexpectedly opened the format-3 pool' >&2
    exit 1
fi
grep -q 'not a ready Ravel shared pool' "$root/old-reader.err"
r member pool rebind "$root/recovered" --expect "$pool" >"$root/rebind.json"
test "$(r member show branch:retained | jq -er .id)" = "$native_tip"
r member materialize "commit:$native_tip" --path "$sample" --into "$root/exact" >/dev/null
git -C "$git_source" show "$git_tip:$sample" >"$root/git-file"
cmp "$root/git-file" "$root/exact/$sample"
r . pool audit "$root/recovered" --deep --freeze-roots >"$root/recovered-audit.json"
test "$(jq -er .audit.frozen_root_capture.root_set <"$root/recovered-audit.json")" = "$roots"
du -sB1 "$root/recovered" |cut -f1 >"$root/recovered-physical"
jq -cn --arg git_tip "$git_tip" --arg native_tip "$native_tip" --arg root_set "$roots"     --argjson image_schema "$schema" --argjson source_physical "$(cat "$root/source-physical")" --argjson final_physical "$(cat "$root/recovered-physical")"     --slurpfile recovered "$root/recovery.json" --slurpfile audit "$root/recovered-audit.json"     '{git_tip:$git_tip,native_tip:$native_tip,root_set:$root_set,
      image_schema:$image_schema,image:$recovered[0].checkpoint,source_allocated_bytes:$source_physical,
      recovered_allocated_bytes:$final_physical,grouped_metadata:$audit[0].audit.grouped_metadata,
      exact_git_file:true,original_pool_offline:true,old_reader_refused:true}'
