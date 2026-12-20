#!/usr/bin/env bash
# Disposable guarded pool with real Ravel and QOI source histories.
# RAVEL_TEST_QUARANTINE=1 also checks safe quarantine of a superseded pack.
# RAVEL_TEST_RELEASE_QUARANTINE=1 additionally tests reclaiming the archive name.
# RAVEL_TEST_QUARANTINE_UNSEEN=1 qualifies reversible quarantine of an unstaged Blob.
# RAVEL_TEST_RELEASE_UNSEEN=1 qualifies release of loose archives against retained packs.
# RAVEL_TEST_RELEASE_UNSEEN_PACK=1 qualifies retiring an independently backed packed-only cohort.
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
roots=$(run . pool audit "$root/bank" --deep --freeze-roots | jq -er .audit.frozen_root_capture.root_set)
printf '%s\n' null >"$root/unseen.json"
if [[ "${RAVEL_TEST_QUARANTINE_UNSEEN:-0}" == 1 ]]; then
    # These bytes were used by a real staging command, not placed by
    # constructing a loose record outside the CLI.
    head -c 33554432 /dev/zero >"$root/companion/unseen"
    orphan=$(run companion add unseen | jq -er '.staged[0].object')
    run companion unstage unseen >/dev/null
    rm "$root/companion/unseen"
    test "$(run . pool audit "$root/bank" --deep --freeze-roots | jq -er .audit.frozen_root_capture.root_set)" = "$roots"
    original="$root/bank/objects/${orphan:0:2}/${orphan:2}"
    cp "$original" "$root/original-loose"
    if run . pool quarantine-loose "$root/bank" --expect-pool "$pool" --expect-root-set "$roots" --blob "$extra" --blob "$orphan" >"$root/blocked" 2>&1; then
        echo 'A staged Blob was incorrectly approved for quarantine.' >&2
        exit 1
    fi
    test ! -e "$root/bank/loose-quarantine"
    plan=$(run . pool quarantine-loose "$root/bank" --expect-pool "$pool" --expect-root-set "$roots" --blob "$orphan" | jq -er .loose_quarantine.plan)
    test -f "$original"
    run . pool quarantine-loose "$root/bank" --expect-pool "$pool" --expect-root-set "$roots" --blob "$orphan" --expect-plan "$plan" >"$root/unseen-apply.json"
    test ! -e "$original"
    cmp "$root/original-loose" "$root/bank/loose-quarantine/$plan/$orphan"
    test -f "$root/bank/objects/${extra:0:2}/${extra:2}"
    "$previous" --at "$root/companion" verify --deep >/dev/null
    run project project doctor --deep "$snapshot" >/dev/null
    run . pool restore-loose-quarantine "$root/bank" --expect-pool "$pool" --plan "$plan" >"$root/unseen-restore.json"
    cmp "$root/original-loose" "$original"
    jq -n --arg orphan "$orphan" --slurpfile applied "$root/unseen-apply.json" --slurpfile restored "$root/unseen-restore.json" \
      '{orphan:$orphan,logical_bytes:33554432,applied:$applied[0].loose_quarantine,restored:$restored[0].loose_quarantine,
        exact_loose_record:true,staged_member_guard:true,previous_reader_passed:true}' >"$root/unseen.json"
fi
printf '%s\n' null >"$root/release-unseen.json"
if [[ "${RAVEL_TEST_RELEASE_UNSEEN:-0}" == 1 ]]; then
    mkdir "$root/companion/discarded" "$root/donor-check"
    git -C "$source" archive "$newer" src | tar -x -C "$root/companion/discarded"
    mapfile -d '' -t discarded < <(cd "$root/companion" && find discarded -type f -print0)
    for path in "${discarded[@]}"; do
        printf '\nNative disposable source holdout: %s\n' "$path" >>"$root/companion/$path"
    done
    run companion add --recursive discarded >"$root/discarded-stage"
    mapfile -t dead < <(jq -r '.staged[].object' "$root/discarded-stage" | sort -u)
    test "${#dead[@]}" -gt 100
    run companion unstage "${discarded[@]}" >/dev/null
    rm -rf -- "$root/companion/discarded"
    req=()
    for id in "${dead[@]}"; do req+=(--blob "$id"); done
    clear=$(run . pool quarantine-loose "$root/bank" --expect-pool "$pool" --expect-root-set "$roots" "${req[@]}" | jq -er .loose_quarantine.plan)
    run . pool quarantine-loose "$root/bank" --expect-pool "$pool" --expect-root-set "$roots" "${req[@]}" --expect-plan "$clear" >"$root/clear.json"
    dir="$root/bank/loose-quarantine/$clear"
    raw_bytes=0
    for id in "${dead[@]}"; do
        test "$(stat -c %h "$dir/$id")" -eq 1
        raw_bytes=$((raw_bytes + $(stat -c %b "$dir/$id") * 512))
    done
    run . pool export-loose-quarantine "$root/bank" --expect-pool "$pool" --plan "$clear" --into "$root/external.pack" >"$root/exported.json"
    pack_id=$(jq -er .loose_quarantine_backup.pack "$root/exported.json")
    run . pool release-loose-quarantine "$root/bank" --expect-pool "$pool" --expect-root-set "$roots" --plan "$clear" --backup "$root/external.pack" --expect-backup "$pack_id" >"$root/released.json"
    test "$(jq -er .loose_quarantine_release.removed_names "$root/released.json")" -eq "${#dead[@]}"
    for id in "${dead[@]}"; do test ! -e "$dir/$id"; done
    run donor-check init >/dev/null
    recovered=$(run donor-check pack attach "$root/external.pack")
    test "$(jq -er .attachment.pack <<<"$recovered")" = "$pack_id"
    test "$(jq -er .attachment.entries <<<"$recovered")" -eq "${#dead[@]}"
    backup_bytes=$(($(stat -c %b "$root/external.pack") * 512))
    test "$backup_bytes" -lt "$raw_bytes"
    jq -n --argjson raw "$raw_bytes" --argjson backup "$backup_bytes" --slurpfile release "$root/released.json" \
      '{released_raw_allocated_bytes:$raw,standalone_pack_allocated_bytes:$backup,
        checked_in_independent_receiver:true,receipt:$release[0].loose_quarantine_release}' >"$root/release-unseen.json"
fi
alloc_before=$(du -s -B1 "$root/bank/objects" | cut -f1)
attach() {
    local path=$1; shift
    run engine pack create --compact --into "$path" "$@" >/dev/null
    run engine pack attach "$path" | jq -er .attachment.pack
}
compact() {
    local pack=$1 out=$2; shift 2
    local flags=() id
    for id in "$@"; do flags+=(--blob "$id"); done
    run . pool compact-loose "$root/bank" --expect-pool "$pool" --expect-root-set "$roots" --expect-pack "$pack" "${flags[@]}" >"$out.plan"
    test "$(jq -er .loose_compaction.removed_loose_files "$out.plan")" -eq 0
    run . pool compact-loose "$root/bank" --expect-pool "$pool" --expect-root-set "$roots" --expect-pack "$pack" "${flags[@]}" --apply >"$out"
    test "$(jq -er .loose_compaction.removed_loose_files "$out")" -eq "$#"
}
printf '%s\n' null >"$root/release-unseen-pack.json"
if [[ "${RAVEL_TEST_RELEASE_UNSEEN_PACK:-0}" == 1 ]]; then
    mkdir "$root/companion/projection" "$root/packed-donor-check"
    git -C "$source" archive "$newer" src | tar -x -C "$root/companion/projection"
    mapfile -d '' -t projection < <(cd "$root/companion" && find projection -type f -print0)
    for path in "${projection[@]}"; do
        printf '\nDistinct packed-only candidate path: %s\n' "$path" >>"$root/companion/$path"
    done
    run companion add --recursive projection >"$root/projection-stage"
    mapfile -t projected < <(jq -r '.staged[].object' "$root/projection-stage" | sort -u)
    test "${#projected[@]}" -gt 100
    dead_pack=$(attach "$root/discarded-independent.pack" "${projected[@]}")
    request=(pool release-unseen-pack "$root/bank" --expect-pool "$pool"
             --expect-root-set "$roots" --pack "$dead_pack" --backup "$root/discarded-independent.pack")
    staged_roots=$(run . pool audit "$root/bank" --deep --freeze-roots | jq -er .audit.frozen_root_capture.root_set)
    pinned_staged=(pool release-unseen-pack "$root/bank" --expect-pool "$pool"
                    --expect-root-set "$staged_roots" --pack "$dead_pack" --backup "$root/discarded-independent.pack")
    if run . "${pinned_staged[@]}" >"$root/packed-staged-refusal" 2>&1; then
        echo 'Packed release must not admit an enrolled staged Blob.' >&2
        exit 1
    fi
    grep -q 'retained Blob' "$root/packed-staged-refusal"
    run companion unstage "${projection[@]}" >/dev/null
    rm -rf -- "$root/companion/projection"
    compact "$dead_pack" "$root/packed-only-cohort" "${projected[@]}"
    pack_path="$root/bank/packs/$dead_pack.pack"
    test "$(stat -c %h "$pack_path")" -eq 1
    physical=$(( $(stat -c %b "$pack_path") * 512 ))
    plan=$(run . "${request[@]}" | jq -er .unseen_pack_release.plan)
    test -f "$pack_path"
    run . "${request[@]}" --expect-plan "$plan" >"$root/release-pack-raw.json"
    test ! -e "$pack_path"
    run packed-donor-check init >/dev/null
    recovered=$(run packed-donor-check pack attach "$root/discarded-independent.pack")
    test "$(jq -er .attachment.pack <<<"$recovered")" = "$dead_pack"
    test "$(jq -er .attachment.entries <<<"$recovered")" -eq "${#projected[@]}"
    "$previous" --at "$root/companion" verify --deep >/dev/null
    run project project doctor --deep "$snapshot" >/dev/null
    jq -n --argjson allocated "$physical" --slurpfile receipt "$root/release-pack-raw.json" \
      '{local_allocated_bytes_released:$allocated,independent_receiver_verified:true,staged_refused:true,
        previous_reader_verified:true,release:$receipt[0].unseen_pack_release}' >"$root/release-unseen-pack.json"
fi
printf '%s\n' null >"$root/quarantine.json"
printf '%s\n' null >"$root/release.json"
if [[ "${RAVEL_TEST_RELEASE_QUARANTINE:-0}" == 1 && "${RAVEL_TEST_QUARANTINE:-0}" != 1 ]]; then
    printf '%s\n' 'Release proof also requires RAVEL_TEST_QUARANTINE=1.' >&2
    exit 2
fi
archive_blocks=0
if [[ "${RAVEL_TEST_QUARANTINE:-0}" == 1 ]]; then
    split=$(("${#ids[@]}" / 2))
    pack=$(attach "$root/donor.pack" "${ids[@]:0:split}")
    alternate=$(attach "$root/overlapping.pack" "${ids[0]}" "${ids[@]:split}")
    compact "$pack" "$root/apply" "${ids[@]:0:split}"
    compact "$alternate" "$root/apply-other" "${ids[@]:split}"
    replaced=$(run engine pack repack --from "$pack" --from "$alternate" --compact | jq -er .repacking.target)
    plan=$(run . pool quarantine-pack "$root/bank" --expect-pool "$pool" --expect-root-set "$roots" --pack "$pack" | jq -er .pack_quarantine.plan)
    test -f "$root/bank/packs/$pack.pack"
    test ! -e "$root/bank/pack-quarantine"
    run . pool quarantine-pack "$root/bank" --expect-pool "$pool" --expect-root-set "$roots" --pack "$pack" --expect-plan "$plan" >"$root/quarantine.json"
    test ! -e "$root/bank/packs/$pack.pack"
    test -f "$root/bank/packs/$replaced.pack"
    cmp "$root/donor.pack" "$root/bank/pack-quarantine/$pack.pack"
    run . pool quarantine-pack "$root/bank" --expect-pool "$pool" --expect-root-set "$roots" --pack "$pack" --expect-plan "$plan" >"$root/retry.json"
    test "$(jq -er '.pack_quarantine.registered_before | not' "$root/retry.json")" = true
    if [[ "${RAVEL_TEST_RELEASE_QUARANTINE:-0}" == 1 ]]; then
        archive="$root/bank/pack-quarantine/$pack.pack"
        # Measure the last physical name, not a duplicate hard link.
        test "$(stat -c %h "$archive")" -eq 1
        archive_blocks=$(($(stat -c %b "$archive") * 512))
        release=$(run . pool release-quarantine "$root/bank" --expect-pool "$pool" --expect-root-set "$roots" --pack "$pack" | jq -er .pack_quarantine_release.plan)
        test -f "$archive"
        run . pool release-quarantine "$root/bank" --expect-pool "$pool" --expect-root-set "$roots" --pack "$pack" --expect-plan "$release" >"$root/release.json"
        test "$(jq -er .pack_quarantine_release.released "$root/release.json")" = true
        test ! -e "$archive"
        test -f "$root/bank/packs/$replaced.pack"
    fi
else
    pack=$(attach "$root/donor.pack" "${ids[@]}")
    compact "$pack" "$root/apply" "${ids[@]}"
fi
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
reattached=false
if [[ "${RAVEL_TEST_QUARANTINE:-0}" == 1 && "${RAVEL_TEST_RELEASE_QUARANTINE:-0}" != 1 ]]; then
    restored=$("$previous" --json --at "$root/engine" pack attach "$root/bank/pack-quarantine/$pack.pack")
    test "$(jq -er .attachment.pack <<<"$restored")" = "$pack"
    test "$(jq -er .attachment.new_pack <<<"$restored")" = true
    "$previous" --at "$root/engine" verify --deep >/dev/null
    run project project doctor --deep "$snapshot" >/dev/null
    cmp "$root/donor.pack" "$root/bank/pack-quarantine/$pack.pack"
    reattached=true
fi
mv "$root/engine" "$root/engine-offline"
mv "$root/companion" "$root/companion-offline"
mv "$root/bank" "$root/bank-offline"
run offline project verify-bundle "$root/recovery.rav" --scratch "$root/offline" >/dev/null
jq -ecn --arg older "$older" --arg newer "$newer" --arg qoi "$qoi_pin" \
  --arg early "$early" --arg late "$late" --arg companion "$video" --arg snapshot "$snapshot" \
  --argjson before "$alloc_before" --argjson after "$alloc_after" --argjson reattached "$reattached" --slurpfile apply "$root/apply" --slurpfile quarantine "$root/quarantine.json" --slurpfile release "$root/release.json" \
  --argjson archive_blocks "$archive_blocks" --slurpfile unseen "$root/unseen.json" --slurpfile released_unseen "$root/release-unseen.json" --slurpfile released_pack "$root/release-unseen-pack.json" '
  {git_sources:{engine_old:$older,engine_new:$newer,qoi:$qoi}, native_pins:[$early,$late,$companion],
   loose_namespace_allocated_bytes:{before:$before,after:$after},
   compaction:$apply[0].loose_compaction,
   quarantine:$quarantine[0].pack_quarantine, archived_pack_compatibly_reattached:$reattached, same_roots:true, two_readers_verified:true,
   old_and_new_trees_exact:true, retained_unique_staged_data:true,
   verified_offline_snapshot:$snapshot}
   + (if $release[0] == null then {} else
      {quarantine_release:$release[0].pack_quarantine_release,
       removed_last_archive_name_allocated_bytes:$archive_blocks} end)
   + (if $unseen[0] == null then {} else {reversible_unseen_quarantine:$unseen[0]} end)
   + (if $released_unseen[0] == null then {} else {released_with_independent_backup:$released_unseen[0]} end)
   + (if $released_pack[0] == null then {} else {released_unseen_pack:$released_pack[0]} end)'
