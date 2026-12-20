#!/usr/bin/env bash
# Replace a real mixed pack using an explicitly selected survivor pack.
set -euo pipefail
if [[ $# != 7 ]]; then
    echo 'Usage: guarded-mixed-pack-holdout.sh RAVEL PREVIOUS SCRATCH RAVEL_GIT RAVEL_PIN QOI_GIT QOI_PIN' >&2
    exit 2
fi
ravel=$(realpath "$1")
previous=$(realpath "$2")
root=$(mktemp -d "$(realpath "$3")/ravel-mixed-pack.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
source=$(realpath "$4")
source_pin=$5
qoi=$(realpath "$6")
qoi_pin=$7
run() { local at=$1; shift; "$ravel" --json --at "$root/$at" "$@"; }
mkdir "$root/engine" "$root/companion" "$root/project" "$root/donor-check"
bank="$root/bank"
owner=$(run . pool init --guarded "$bank" | jq -er .pool.id)
run engine init --pool "$bank" >/dev/null
run companion init --pool "$bank" >/dev/null
git -C "$source" archive "$source_pin" src | tar -x -C "$root/engine"
git -C "$qoi" archive "$qoi_pin" qoi.h qoiconv.c README.md LICENSE | tar -x -C "$root/companion"
for member in engine companion; do
    run "$member" add --recursive . >"$root/$member-stage"
    run "$member" commit -m "Real $member source" --author-name Fixture --author-email fixture@example.test >/dev/null
done
run project project init mixed-pack-proof >/dev/null
run project project component add engine --repo "$root/engine" --mount engine >/dev/null
run project project component add companion --repo "$root/companion" --mount companion >/dev/null
draft=$(run project project snapshot prepare | jq -er .intent.operation)
pin=$(run project project snapshot resume "$draft" | jq -er .snapshot.id)
base_roots=$(run . pool audit "$bank" --deep --freeze-roots | jq -er .audit.frozen_root_capture.root_set)
mapfile -t retained < <(jq -r '.staged[].object' "$root/companion-stage" | sort -u)
test "${#retained[@]}" -eq 4
mkdir "$root/engine/discarded"
git -C "$source" archive "$source_pin" src | tar -x -C "$root/engine/discarded"
mapfile -d '' -t changed < <(cd "$root/engine" && find discarded -type f -print0)
for path in "${changed[@]}"; do
    printf '\nMixed-pack disposable path: %s\n' "$path" >>"$root/engine/$path"
done
run engine add --recursive discarded >"$root/discarded-stage"
mapfile -t dead < <(jq -r '.staged[].object' "$root/discarded-stage" | sort -u)
test "${#dead[@]}" -gt 100
run engine pack create --compact --into "$root/complete-backup.pack" "${retained[@]}" "${dead[@]}" >/dev/null
run engine pack create --compact --into "$root/survivors.pack" "${retained[@]}" >/dev/null
old=$(run engine pack attach "$root/complete-backup.pack" | jq -er .attachment.pack)
request=(pool release-unseen-pack "$bank" --expect-pool "$owner" --pack "$old" --backup "$root/complete-backup.pack")
staged_roots=$(run . pool audit "$bank" --deep --freeze-roots | jq -er .audit.frozen_root_capture.root_set)
if run . "${request[@]}" --expect-root-set "$staged_roots" --survivor-pack "$root/survivors.pack" >"$root/blocked" 2>&1; then
    echo 'A staged candidate was incorrectly omitted from the survivor pack.' >&2
    exit 1
fi
grep -q 'retained Blob' "$root/blocked"
run engine unstage "${changed[@]}" >/dev/null
rm -rf -- "$root/engine/discarded" # Exclusively disposable fixture data.
test "$(run . pool audit "$bank" --deep --freeze-roots | jq -er .audit.frozen_root_capture.root_set)" = "$base_roots"
if run . "${request[@]}" --expect-root-set "$base_roots" >"$root/blocked" 2>&1; then
    echo 'The full pack still contains retained QOI objects.' >&2
    exit 1
fi
grep -q 'retained Blob' "$root/blocked"
flags=()
for id in "${retained[@]}" "${dead[@]}"; do flags+=(--blob "$id"); done
run . pool compact-loose "$bank" --expect-pool "$owner" --expect-root-set "$base_roots" \
    --expect-pack "$old" "${flags[@]}" --apply >"$root/packed-all"
test "$(jq -er .loose_compaction.removed_loose_files "$root/packed-all")" -eq "$(( ${#retained[@]} + ${#dead[@]} ))"
old_file="$bank/packs/$old.pack"
before=$(( $(stat -c %b "$old_file") * 512 ))
plan=$(run . "${request[@]}" --expect-root-set "$base_roots" --survivor-pack "$root/survivors.pack" | jq -er .unseen_pack_release.plan)
run . "${request[@]}" --expect-root-set "$base_roots" --survivor-pack "$root/survivors.pack" --expect-plan "$plan" >"$root/applied"
test ! -e "$old_file"
new=$(jq -er .unseen_pack_release.survivor_pack "$root/applied")
after=$(( $(stat -c %b "$bank/packs/$new.pack") * 512 ))
test "$after" -lt "$before"
for member in engine companion; do
    "$previous" --at "$root/$member" verify --deep >/dev/null
    run "$member" verify --deep >/dev/null
done
run project project doctor --deep "$pin" >/dev/null
run project project bundle "$pin" --into "$root/project.ravel" >/dev/null
run donor-check init >/dev/null
recovered=$(run donor-check pack attach "$root/complete-backup.pack")
test "$(jq -er .attachment.pack <<<"$recovered")" = "$old"
test "$(jq -er .attachment.entries <<<"$recovered")" -eq "$(( ${#retained[@]} + ${#dead[@]} ))"
mv "$bank" "$root/bank-offline"
mv "$root/engine" "$root/engine-offline"
mv "$root/companion" "$root/companion-offline"
mkdir "$root/offline"
run offline project verify-bundle "$root/project.ravel" --scratch "$root/offline" >/dev/null
jq -n --arg source "$source_pin" --arg qoi "$qoi_pin" --arg pin "$pin" --argjson before "$before" \
    --argjson after "$after" --slurpfile applied "$root/applied" \
  '{source_git:{ravel:$source,qoi:$qoi},snapshot:$pin,live_pack_allocated_before:$before,live_pack_allocated_after:$after,
    independent_backup_verified:true,old_readers_verified:true,staged_blob_refused:true,offline_snapshot_verified:true,
    release:$applied[0].unseen_pack_release}'
