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
pool_id=$(r . pool init "$root/pool" |j .pool.id)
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
r . pool audit "$root/pool" --deep --freeze-roots >"$root/audit.json"
roots=$(j .audit.frozen_root_capture.root_set <"$root/audit.json")
if (( size > 2 << 30 )); then
    deny_budget r . pool checkpoint "$root/pool" --expect-root-set "$roots"         --into "$root/default-refused" --packed
    test ! -e "$root/default-refused"
fi
deny_budget r . pool checkpoint "$root/pool" --expect-root-set "$roots"     --into "$root/refused" --packed --byte-budget 1
test ! -e "$root/refused"
r . pool checkpoint "$root/pool" --expect-root-set "$roots" --packed     --into "$root/checkpoint" --byte-budget "$budget" >"$root/create.json"
receipt=$(j .checkpoint.checkpoint <"$root/create.json")
deny_budget r . pool verify-checkpoint "$root/checkpoint" --byte-budget 1
r . pool verify-checkpoint "$root/checkpoint" --byte-budget "$budget" >"$root/verify.json"
cmp "$root/create.json" "$root/verify.json"
r . pool check-recovery "$root/pool" "$root/checkpoint" --expect-checkpoint "$receipt"     --byte-budget "$budget" >"$root/compatible.json"
test "$(j .recovery_check.exact_root_set <"$root/compatible.json")" = true
mv -- "$root/pool" "$root/original-offline"
deny_budget r . pool recover-checkpoint "$root/checkpoint" --into "$root/refused-recovery"     --expect-checkpoint "$receipt" --packed-live --byte-budget 1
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
r . pool recover-checkpoint "$root/checkpoint" --into "$root/recovered"     --expect-checkpoint "$receipt" --packed-live --byte-budget "$budget" >"$root/recovered.json"
fi
for label in app lib; do
    r "$label" pool rebind "$root/recovered" --expect "$pool_id" >"$root/$label.rebind"
    test "$(r "$label" show branch:prior |j .id)" = "$(cat "$root/$label.git-import-tip")"
    r "$label" verify --deep >"$root/$label.verify"
done
test "$(r app show @ |j .id)" = "$app_head"
r app materialize --path retained-wide.bin --into "$root/out" >"$root/materialize.json"
sha256sum "$root/out/retained-wide.bin" |cut -d' ' -f1 |cmp - "$root/wide.sha256"
jq -cn --arg a "$pin_a" --arg b "$pin_b" --arg root_set "$roots" --argjson selected_bytes "$size"     --slurpfile image "$root/create.json" --slurpfile installed "$root/recovered.json"     --slurpfile a_verify "$root/app.verify" --slurpfile b_verify "$root/lib.verify"     '{source_git_pins:[$a,$b],root_set:$root_set,selected_bytes:$selected_bytes,
      image:$image[0].checkpoint,installed:$installed[0].checkpoint,
      independent_deep_checks:($a_verify[0].verification.deep and $b_verify[0].verification.deep),
      exact_materialized_payload:true,dependents_explicitly_rebound:true,
      under_budget_left_no_publication:true,original_pool_offline:true}'
