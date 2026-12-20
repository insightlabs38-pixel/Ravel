#!/usr/bin/env bash
# Real Ravel/QOI histories, two Snapshots and an independent RustFS consumer.
set -euo pipefail
test "$#" -eq 6 || { echo 'Usage: s3-packed-project-holdout.sh RAVEL RAVEL_GIT RAVEL_PIN QOI_GIT QOI_PIN SCRATCH' >&2; exit 2; }
case "${RAVEL_S3_TEST_ENDPOINT:?}" in http://127.0.0.1:*) ;; *) exit 2;; esac
bin=$(realpath "$1")
engine=$(realpath "$2")
engine_pin=$(git -C "$engine" rev-parse --verify "$3^{commit}")
qoi=$(realpath "$4")
qoi_pin=$(git -C "$qoi" rev-parse --verify "$5^{commit}")
root=$(mktemp -d "$(realpath "$6")/ravel-packed-project.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
pack_target=${RAVEL_PROJECT_PACK_TARGET_BYTES:-0}
component_target=${RAVEL_PROJECT_COMPONENT_PACK_TARGET_BYTES:-0}
[[ "$pack_target" =~ ^[0-9]+$ && "$component_target" =~ ^[0-9]+$ ]]
mkdir "$root/project" "$root/gold"
prefix="ravel-packed-project/$(basename "$root")"
r() { local at=$1; shift; "$bin" --json --at "$root/$at" "$@"; }
s3() { local at=$1; shift; r "$at" remote s3 --endpoint "$RAVEL_S3_TEST_ENDPOINT" --region us-east-1 \
    --bucket "$RAVEL_S3_TEST_BUCKET" --prefix "$prefix" "$@"; }
git -C "$engine" show "$engine_pin:Cargo.toml" >"$root/gold/Cargo.toml"
git -C "$qoi" show "$qoi_pin:qoi.h" >"$root/gold/qoi.h"
r . git import "$engine" --from-commit "$engine_pin" --preserve-signed --preserve-encoding \
    --group-metadata --compact-blobs --checkout --into "$root/engine" >/dev/null
r . git import "$qoi" --from-commit "$qoi_pin" --preserve-signed --preserve-encoding --preserve-gitlinks \
    --group-metadata --compact-blobs --into "$root/qoi" >/dev/null
r project project init two-independent-histories >/dev/null
for owner in engine qoi; do
    r project project component add "$owner" --repo "$root/$owner" --mount "$owner" >/dev/null
done
project=$(r project project show |jq -er .project.id)
first=$(r project project snapshot create |jq -er .snapshot.id)
engine_id=$(r engine show @ |jq -er .id)
qoi_id=$(r qoi show @ |jq -er .id)
truncate -s 75497472 "$root/engine/asset"
printf 'exact segmented body' | dd of="$root/engine/asset" bs=1 seek=67123210 conv=notrunc status=none
payload=$(sha256sum "$root/engine/asset" | cut -d' ' -f1)
r engine add asset >/dev/null
r engine commit -m 'Exercise 72 MiB segmented Project data' --author-name Fixture --author-email fixture@example.test >/dev/null
engine_tip=$(r engine show @ |jq -er .id)
snapshot=$(r project project snapshot create --expect "$first" --pin engine=branch:main | jq -er .snapshot.id)
s3 project init --wide-blobs >/dev/null
s3 project project-push --from "$snapshot" --compact-catalog >"$root/push.json"
bank=$(s3 . project-bank-pin --project "$project" --expect-snapshot "$snapshot" | jq -er .project_bank_pin.bank)
for owner in engine qoi project; do mv "$root/$owner" "$root/$owner-offline"; done
if s3 . project-clone --packed --project "$project" --bank "$bank" --expect-snapshot "$first" \
    --into "$root/refused-pin" >"$root/rejected-pin" 2>&1; then exit 1; fi
test ! -e "$root/refused-pin"
if s3 . project-clone --packed --project "$project" --bank "$bank" --expect-snapshot "$snapshot" \
    --byte-budget 1048576 --into "$root/refused-budget" >"$root/rejected-budget" 2>&1; then exit 1; fi
test ! -e "$root/refused-budget"
if (( component_target > 0 )); then
    if s3 . project-clone-component --project "$project" --component engine --expect-snapshot "$snapshot" \
        --bank "$bank" --pack-target-bytes "$component_target" --into "$root/not-packed" >"$root/not-packed.log" 2>&1; then
        exit 1
    fi
    test ! -e "$root/not-packed"
    for mode in ordinary packed; do
        options=()
        if [[ "$mode" == packed ]]; then options+=(--packed --pack-target-bytes "$component_target"); fi
        s3 . project-clone-component --project "$project" --component engine --expect-snapshot "$snapshot" \
            --bank "$bank" "${options[@]}" --into "$root/$mode" >"$root/$mode.json"
        r "$mode" verify --deep >"$root/$mode-verify.json"
        test "$(r "$mode" show @ | jq -er .id)" = "$engine_tip"
        r "$mode" materialize @ --into "$root/$mode-files" >/dev/null
        cmp "$root/gold/Cargo.toml" "$root/$mode-files/Cargo.toml"
        test "$(sha256sum "$root/$mode-files/asset" | cut -d' ' -f1)" = "$payload"
        test ! -e "$root/$mode-files/qoi.h"
    done
    jq -S '.projection | del(.packed_storage)' "$root/packed.json" | cmp - <(jq -S '.projection' "$root/ordinary.json")
    jq -e --argjson target "$component_target" '
        .projection.packed_storage | [.pack] + .additional_packs
        | length > 1 and any(.[]; .entries == 1 and .bytes > $target)
    ' "$root/packed.json" >/dev/null
    jq -cn --arg engine "$engine_pin" --arg qoi "$qoi_pin" --arg native "$engine_tip" \
        --argjson target "$component_target" --slurpfile packed "$root/packed.json" '
        {provider:"RustFS",ravel_git_pin:$engine,qoi_git_pin:$qoi,exact_native_tip:$native,
         pack_target_bytes:$target,projection:$packed[0].projection,
         exact_ordinary_comparison:true,source_offline:true,wide_body_bytes:75497472}'
    exit 0
fi
for mode in ordinary packed; do
    options=()
    if [[ "$mode" == packed ]]; then
        options+=(--packed --progress)
        if (( pack_target > 0 )); then options+=(--pack-target-bytes "$pack_target"); fi
    fi
    python3 - "$root/$mode.time" "$bin" --json remote s3 --endpoint "$RAVEL_S3_TEST_ENDPOINT" \
        --region us-east-1 --bucket "$RAVEL_S3_TEST_BUCKET" --prefix "$prefix" project-clone \
        "${options[@]}" --project "$project" --expect-snapshot "$snapshot" --bank "$bank" --into "$root/$mode" \
        >"$root/$mode.json" 2>"$root/$mode.progress" <<'PYTHON'
import pathlib
import resource
import subprocess
import sys
import time
started = time.monotonic()
subprocess.run(sys.argv[2:], check=True)
pathlib.Path(sys.argv[1]).write_text(
    f"{time.monotonic()-started:.3f} {resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss}\n")
PYTHON
    r "$mode" project doctor "$first" --deep >"$root/$mode-first.json"
    r "$mode" project doctor "$snapshot" --deep >"$root/$mode-tip.json"
    r "$mode" project snapshot show "$first" >"$root/$mode-first-pins.json"
    r "$mode" project snapshot show "$snapshot" >"$root/$mode-tip-pins.json"
    r "$mode" project workspace create initial --from "$first" >/dev/null
    r "$mode" project workspace materialize initial --into "$root/$mode-old" >/dev/null
    r "$mode" project workspace create current --from "$snapshot" >/dev/null
    r "$mode" project workspace materialize current --into "$root/$mode-new" >/dev/null
    test ! -e "$root/$mode-old/engine/asset"
    for generation in old new; do
        cmp "$root/gold/Cargo.toml" "$root/$mode-$generation/engine/Cargo.toml"
        cmp "$root/gold/qoi.h" "$root/$mode-$generation/qoi/qoi.h"
    done
    test "$(sha256sum "$root/$mode-new/engine/asset" | cut -d' ' -f1)" = "$payload"
    du -sB1 "$root/$mode/.ravel-project/repositories" | awk '{print $1}' >"$root/$mode.bytes"
done
jq -S '.project_transfer | del(.packed_repositories)' "$root/packed.json" | cmp - <(jq -S '.project_transfer' "$root/ordinary.json")
if (( pack_target > 0 )); then
    jq -e --argjson target "$pack_target" '
      .project_transfer.packed_repositories as $p
      | ($p | length) == 2 and any($p[]; (.packs | length) > 1)
        and any($p[].packs[]; .entries == 1 and .bytes > $target)
    ' "$root/packed.json" >/dev/null
fi
for generation in first tip; do
    for tip in "$engine_id" "$qoi_id"; do
        if [[ "$generation" = first || "$tip" = "$qoi_id" ]]; then
            jq -e --arg c "$tip" ".snapshot.pins | any(.commit == \$c)" "$root/packed-$generation-pins.json" >/dev/null
        fi
    done
done
jq -e '.storage == "packed_independent_repositories"' "$root/packed.json" >/dev/null
jq -se '.[0].phase=="catalog" and .[-1].phase=="published"
  and ([.[] | select(.phase=="sealed")]|length)==2' "$root/packed.progress" >/dev/null
jq -cn --arg engine "$engine_pin" --arg qoi "$qoi_pin" --arg provider RustFS --argjson pack_target "$pack_target" \
    --argjson ordinary_bytes "$(cat "$root/ordinary.bytes")" --argjson packed_bytes "$(cat "$root/packed.bytes")" \
    --arg ordinary_time "$(cat "$root/ordinary.time")" --arg packed_time "$(cat "$root/packed.time")" \
    --slurpfile packed "$root/packed.json" \
    '{provider:$provider,ravel_git_pin:$engine,qoi_git_pin:$qoi,receipt:$packed[0].project_transfer,
     ordinary_allocated_repository_bytes:$ordinary_bytes,packed_allocated_repository_bytes:$packed_bytes,
     ordinary_wall_s_peak_rss_kib:$ordinary_time,packed_wall_s_peak_rss_kib:$packed_time,
     exact_offline_historical_and_current_workspaces:true,wrong_snapshot_refused:true,under_budget_refused:true,
     segmented_body_bytes:75497472,
     pack_target_bytes:(if $pack_target == 0 then null else $pack_target end),
     soft_target_accepts_wide_single_blob:($pack_target > 0)}'
