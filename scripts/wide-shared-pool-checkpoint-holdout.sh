#!/usr/bin/env bash
# Exact offline replacement of a wide shared native pool in disposable scratch.
set -euo pipefail
test "$#" -eq 6 || {
    printf '%s\n' 'Usage: wide-shared-pool-checkpoint-holdout.sh RAVEL GIT_A PIN_A GIT_B PIN_B SCRATCH' >&2
    exit 2
}
bin=$(realpath "$1")
a=$(realpath "$2")
pin_a=$(git -C "$a" rev-parse --verify "$3^{commit}")
b=$(realpath "$4")
pin_b=$(git -C "$b" rev-parse --verify "$5^{commit}")
root=$(mktemp -d "$(realpath "$6")/ravel-wide-pool.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
size=${RAVEL_WIDE_POOL_BYTES:-2155872256}
[[ "$size" =~ ^[1-9][0-9]{0,9}$ ]]
budget=$(( (3 << 30) + size ))
r() { local at=$1; shift; "$bin" --json --at "$root/$at" "$@"; }
j() { jq -er "$1"; }
deny_budget() {
    if "$@" >"$root/refused.stdout" 2>"$root/refused.stderr"; then
        echo 'Unexpected under-budget success' >&2
        exit 1
    fi
    grep -q 'decoded byte budget' "$root/refused.stderr"
}
init_flags=()
checkpoint_flags=()
recover_flags=(--packed-live)
if [[ "${RAVEL_WIDE_POOL_GUARDED:-0}" == 1 ]]; then
    init_flags=(--guarded)
    recover_flags=(--guarded-live --pack-blobs)
    if [[ "${RAVEL_WIDE_POOL_GUARDED_GROUPED:-0}" == 1 ]]; then
        recover_flags+=(--group-metadata)
    fi
    test "${RAVEL_WIDE_POOL_COMPARE_PACK_REUSE:-0}" = 0
fi
pool_id=$(r . pool init "$root/pool" "${init_flags[@]}" |j .pool.id)
if (( ${#init_flags[@]} )); then
    checkpoint_flags=(--expect-pool "$pool_id")
fi
for label in app lib; do
    if [[ "$label" == app ]]; then source="$a"; pin="$pin_a"; else source="$b"; pin="$pin_b"; fi
    r . git import "$source" --from-commit "$pin" --preserve-signed --preserve-encoding         --preserve-gitlinks --compact-blobs --group-metadata --into "$root/import-$label" >/dev/null
    tip=$(r "import-$label" show @ |j .id)
    printf '%s\n' "$tip" >"$root/$label.git-import-tip"
    r . remote init "$root/remote-$label" --seed "$root/import-$label" --seed-commit "$tip" >/dev/null
    mkdir "$root/$label"
    r "$label" init --pool "$root/pool" >/dev/null
    r "$label" remote fetch "$root/remote-$label" --into prior --expect-head "$tip" >/dev/null
    rm -rf -- "$root/import-$label" "$root/remote-$label"
done
wide="$root/app/retained-wide.bin"
truncate -s "$size" "$wide"
if [[ "${RAVEL_WIDE_POOL_RANDOM:-0}" == 1 ]]; then
    python3 - "$wide" "$size" <<'PY_RANDOM'
import random, sys
seeded = random.Random(20261220)
remaining = int(sys.argv[2])
with open(sys.argv[1], "wb") as out:
    while remaining:
        amount = min(remaining, 1 << 20)
        out.write(seeded.randbytes(amount))
        remaining -= amount
PY_RANDOM
fi
printf 'exact retained pool fixture' | dd of="$wide" bs=1 seek=50001 conv=notrunc status=none
sha256sum "$wide" |cut -d' ' -f1 >"$root/wide.sha256"
r app add retained-wide.bin >/dev/null
r app commit -m 'Large retained component input' --author-name Fixture     --author-email fixture@example.test >/dev/null
app_head=$(r app show @ |j .id)
rm -- "$wide"
if (( ${#init_flags[@]} )); then
    r . pool maintenance-plan "$root/pool" --expect-pool "$pool_id" >"$root/audit.json"
    roots=$(j .maintenance_inventory.frozen_root_capture.root_set <"$root/audit.json")
else
    r . pool audit "$root/pool" --deep --freeze-roots >"$root/audit.json"
    roots=$(j .audit.frozen_root_capture.root_set <"$root/audit.json")
fi
if (( size > 2 << 30 )); then
    deny_budget r . pool checkpoint "$root/pool" "${checkpoint_flags[@]}" --expect-root-set "$roots"         --into "$root/default-refused" --packed
    test ! -e "$root/default-refused"
fi
deny_budget r . pool checkpoint "$root/pool" "${checkpoint_flags[@]}" --expect-root-set "$roots"     --into "$root/refused" --packed --byte-budget 1
test ! -e "$root/refused"
r . pool checkpoint "$root/pool" "${checkpoint_flags[@]}" --expect-root-set "$roots" --packed     --into "$root/checkpoint" --byte-budget "$budget" >"$root/create.json"
receipt=$(j .checkpoint.checkpoint <"$root/create.json")
deny_budget r . pool verify-checkpoint "$root/checkpoint" --byte-budget 1
r . pool verify-checkpoint "$root/checkpoint" --byte-budget "$budget" >"$root/verify.json"
cmp "$root/create.json" "$root/verify.json"
r . pool check-recovery "$root/pool" "$root/checkpoint" "${checkpoint_flags[@]}" --expect-checkpoint "$receipt"     --byte-budget "$budget" >"$root/compatible.json"
test "$(j .recovery_check.exact_root_set <"$root/compatible.json")" = true
mv -- "$root/pool" "$root/original-offline"
deny_budget r . pool recover-checkpoint "$root/checkpoint" --into "$root/refused-recovery"     --expect-checkpoint "$receipt" "${recover_flags[@]}" --byte-budget 1
test ! -e "$root/refused-recovery"
if [[ "${RAVEL_WIDE_POOL_COMPARE_PACK_REUSE:-0}" == 1 ]]; then
    row=0
    for mode in ordinary reuse reuse ordinary; do
        row=$((row + 1))
        declare -a policy=()
        if [[ "$mode" == reuse ]]; then policy+=(--reuse-image-blob-pack); fi
        # Identical native target, verified once before the next run. The
        # stage is disposable and the archived input is never deleted here.
        python3 - "$root/replays.txt" "$mode" \
            "$bin" --json pool recover-checkpoint "$root/checkpoint" --into "$root/target-$row" \
            --expect-checkpoint "$receipt" --packed-live --byte-budget "$budget" "${policy[@]}" \
            >"$root/run-$row.json" <<'PY_TIME'
import json, resource, subprocess, sys, time
path, mode, *command = sys.argv[1:]
start = time.perf_counter()
subprocess.run(command, check=True)
wall = time.perf_counter() - start
usage = resource.getrusage(resource.RUSAGE_CHILDREN)
with open(path, "a", encoding="utf-8") as file:
    file.write(json.dumps(dict(mode=mode, wall_s=wall, user_s=usage.ru_utime,
                               system_s=usage.ru_stime, maxrss_kib=usage.ru_maxrss)) + "\n")
PY_TIME
        jq -e --arg receipt "$receipt" --arg mode "$mode" \
            '.checkpoint.checkpoint == $receipt and ((.checkpoint.reused_image_blob_pack == true) == ($mode == "reuse"))' \
            "$root/run-$row.json" >/dev/null
        find "$root/target-$row/packs" -maxdepth 1 -name '*.pack' -printf '%f\n' | sort >"$root/pack-id-$row"
        test -s "$root/pack-id-$row"
        cmp "$root/pack-id-1" "$root/pack-id-$row"
        rm -rf -- "$root/target-$row"
    done
    r . pool recover-checkpoint "$root/checkpoint" --into "$root/recovered" \
        --expect-checkpoint "$receipt" --packed-live --reuse-image-blob-pack --byte-budget "$budget" >"$root/recovered.json"
    cat "$root/replays.txt" >&2
else
    r . pool recover-checkpoint "$root/checkpoint" --into "$root/recovered" \
        --expect-checkpoint "$receipt" "${recover_flags[@]}" --byte-budget "$budget" >"$root/recovered.json"
fi
older_refused=false
format4_allocated=null
installed_allocated=null
if (( ${#init_flags[@]} )); then
    if [[ "${RAVEL_WIDE_POOL_GUARDED_GROUPED:-0}" == 1 ]]; then
        jq -e '.checkpoint.installed_pool_format == 5 and
               .checkpoint.reused_image_blob_pack == true' "$root/recovered.json" >/dev/null
        compgen -G "$root/recovered/objects/metadata-*.pack" >/dev/null
        r . pool recover-checkpoint "$root/checkpoint" --into "$root/format4-control" \
            --expect-checkpoint "$receipt" --guarded-live --pack-blobs --byte-budget "$budget" >"$root/format4.json"
        test "$(j .checkpoint.installed_pool_format <"$root/format4.json")" = 4
        format4_allocated=$(du -s -B1 "$root/format4-control" |cut -f1)
        installed_allocated=$(du -s -B1 "$root/recovered" |cut -f1)
        if [[ -n "${RAVEL_WIDE_POOL_LEGACY_READER:-}" ]]; then
            if "$RAVEL_WIDE_POOL_LEGACY_READER" pool status "$root/recovered" >"$root/old.out" 2>"$root/old.err"; then
                printf '%s\n' 'Older reader unexpectedly accepted the guarded metadata floor' >&2
                exit 1
            fi
            grep -Eq 'not a ready Ravel shared pool|unknown or mismatched shared pool format floor' "$root/old.err"
            older_refused=true
        fi
    else
        jq -e '.checkpoint.installed_pool_format == 4 and
               .checkpoint.reused_image_blob_pack == true' "$root/recovered.json" >/dev/null
        # The grouped count in the receipt describes the archive, not
        # the newly installed loose metadata.
        if compgen -G "$root/recovered/objects/metadata-*.pack" >/dev/null; then
            printf '%s\n' 'Guarded recovery unexpectedly installed grouped metadata' >&2
            exit 1
        fi
    fi
    r . pool maintenance-check "$root/recovered" --expect "$pool_id" >/dev/null
fi
for label in app lib; do
    r "$label" pool rebind "$root/recovered" --expect "$pool_id" >"$root/$label.rebind"
    test "$(r "$label" show branch:prior |j .id)" = "$(cat "$root/$label.git-import-tip")"
    r "$label" verify --deep >"$root/$label.verify"
done
test "$(r app show @ |j .id)" = "$app_head"
r app materialize --path retained-wide.bin --into "$root/out" >"$root/materialize.json"
sha256sum "$root/out/retained-wide.bin" |cut -d' ' -f1 |cmp - "$root/wide.sha256"
jq -cn --arg a "$pin_a" --arg b "$pin_b" --arg root_set "$roots" --argjson selected_bytes "$size" --argjson older_refused "$older_refused" --argjson format4_allocated "$format4_allocated" --argjson installed_allocated "$installed_allocated"     --slurpfile image "$root/create.json" --slurpfile installed "$root/recovered.json"     --slurpfile a_verify "$root/app.verify" --slurpfile b_verify "$root/lib.verify"     '{source_git_pins:[$a,$b],root_set:$root_set,selected_bytes:$selected_bytes,
      image:$image[0].checkpoint,installed:$installed[0].checkpoint,
      independent_deep_checks:($a_verify[0].verification.deep and $b_verify[0].verification.deep),
      exact_materialized_payload:true,dependents_explicitly_rebound:true,
      under_budget_left_no_publication:true,original_pool_offline:true,
      older_guarded_format_refusal_verified:$older_refused,
      format4_allocated_bytes:$format4_allocated,installed_allocated_bytes:$installed_allocated}'
