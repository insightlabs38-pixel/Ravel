#!/usr/bin/env bash
# Disposable guarded pool with real Ravel and QOI source histories.
set -euo pipefail
if [[ "$#" != 8 ]]; then
    echo 'Usage: guarded-loose-compaction-holdout.sh NEW_RAVEL OLD_RAVEL SCRATCH RAVEL_GIT OLD_PIN NEW_PIN QOI_GIT QOI_PIN' >&2
    exit 2
fi
candidate=$(realpath "$1")
previous=$(realpath "$2")
root=$(mktemp -d "$(realpath "$3")/ravel-guarded-duplicates.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
source=$(realpath "$4"); older=$5; newer=$6; qoi=$(realpath "$7"); qoi_pin=$8
export GIT_OPTIONAL_LOCKS=0
run() { local at=$1; shift; "$candidate" --json --at "$root/$at" "$@"; }
mkdir "$root/engine" "$root/companion" "$root/old-tree" "$root/project" "$root/offline"
pool=$(run . pool init --guarded "$root/bank" | jq -er .pool.id)
run engine init --pool "$root/bank" >/dev/null
run companion init --pool "$root/bank" >/dev/null
git -C "$source" archive "$older" src | tar -x -C "$root/engine"
git -C "$qoi" archive "$qoi_pin" qoi.h qoiconv.c README.md LICENSE | tar -x -C "$root/companion"
cp "$root/companion/qoi.h" "$root/engine/shared-qoi.h"
cp -R "$root/engine/src" "$root/old-tree/src"
run engine add --recursive . >"$root/first-stage"
run engine commit --author-name Fixture --author-email fixture@example.test -m 'Earlier engine source' >/dev/null
early=$(run engine show @ | jq -er .id)
rm -rf -- "$root/engine/src" # Replace only the disposable fixture subtree.
git -C "$source" archive "$newer" src | tar -x -C "$root/engine"
run engine add --recursive --include-deletions . >"$root/next-stage"
run engine commit --author-name Fixture --author-email fixture@example.test -m 'Later engine source' >/dev/null
late=$(run engine show @ | jq -er .id)
run companion add --recursive . >"$root/companion-stage"
run companion commit --author-name Fixture --author-email fixture@example.test -m 'Independent QOI source' >/dev/null
video=$(run companion show @ | jq -er .id)
run project project init compacted-source >/dev/null
run project project component add engine --repo "$root/engine" --mount engine >/dev/null
run project project component add companion --repo "$root/companion" --mount companion >/dev/null
intent=$(run project project snapshot prepare | jq -er .intent.operation)
snapshot=$(run project project snapshot resume "$intent" | jq -er .snapshot.id)

# Keep one other staged Blob (legitimate retained, not part of the selected pack).
echo 'leave this independent staged data untouched' >"$root/companion/loose-only"
extra=$(run companion add loose-only | jq -er '.staged[0].object')
mapfile -t ids < <(jq -r '.staged[].object' "$root/first-stage" "$root/next-stage" "$root/companion-stage" | sort -u)
test "${#ids[@]}" -gt 100
run engine pack create --compact --into "$root/donor.pack" "${ids[@]}" >/dev/null
pack=$(run engine pack attach "$root/donor.pack" | jq -er .attachment.pack)
roots=$(run . pool audit "$root/bank" --deep --freeze-roots | jq -er .audit.frozen_root_capture.root_set)
alloc_before=$(du -s -B1 "$root/bank/objects" | cut -f1)
flags=()
for id in "${ids[@]}"; do flags+=(--blob "$id"); done
run . pool compact-loose "$root/bank" --expect-pool "$pool" --expect-root-set "$roots" --expect-pack "$pack" "${flags[@]}" >"$root/plan"
test "$(jq -er .loose_compaction.removed_loose_files "$root/plan")" -eq 0
run . pool compact-loose "$root/bank" --expect-pool "$pool" --expect-root-set "$roots" --expect-pack "$pack" "${flags[@]}" --apply >"$root/apply"
test "$(jq -er .loose_compaction.removed_loose_files "$root/apply")" -eq "${#ids[@]}"
alloc_after=$(du -s -B1 "$root/bank/objects" | cut -f1)
test "$alloc_before" -gt "$alloc_after"
test -f "$root/bank/objects/${extra:0:2}/${extra:2}"
for name in engine companion; do
    "$previous" --at "$root/$name" verify --deep >/dev/null
    run "$name" verify --deep >/dev/null
done
test "$(run engine show @ | jq -er .id)" = "$late"
test "$(run companion show @ | jq -er .id)" = "$video"
run engine materialize "commit:$early" --into "$root/rebuilt-old" >/dev/null
run engine materialize "commit:$late" --into "$root/rebuilt-new" >/dev/null
run companion materialize "commit:$video" --into "$root/rebuilt-qoi" >/dev/null
diff -qr "$root/old-tree/src" "$root/rebuilt-old/src"
diff -qr "$root/engine/src" "$root/rebuilt-new/src"
for path in qoi.h qoiconv.c README.md LICENSE; do cmp "$root/companion/$path" "$root/rebuilt-qoi/$path"; done
test "$(run . pool audit "$root/bank" --deep --freeze-roots | jq -er .audit.frozen_root_capture.root_set)" = "$roots"
"$previous" --at "$root/project" project doctor --deep "$snapshot" >/dev/null
run project project doctor --deep "$snapshot" >/dev/null
run project project bundle "$snapshot" --into "$root/recovery.rav" >/dev/null
mv "$root/engine" "$root/engine-offline"
mv "$root/companion" "$root/companion-offline"
mv "$root/bank" "$root/bank-offline"
run offline project verify-bundle "$root/recovery.rav" --scratch "$root/offline" >/dev/null
jq -ecn --arg older "$older" --arg newer "$newer" --arg qoi "$qoi_pin" \
  --arg early "$early" --arg late "$late" --arg companion "$video" --arg snapshot "$snapshot" \
  --argjson before "$alloc_before" --argjson after "$alloc_after" --slurpfile apply "$root/apply" '
  {git_sources:{engine_old:$older,engine_new:$newer,qoi:$qoi}, native_pins:[$early,$late,$companion],
   loose_namespace_allocated_bytes:{before:$before,after:$after},
   compaction:$apply[0].loose_compaction, same_roots:true, two_readers_verified:true,
   old_and_new_trees_exact:true, retained_unique_staged_data:true,
   verified_offline_snapshot:$snapshot}'
