#!/usr/bin/env bash
# Restore a source-sealed static release whose retained (not checked-out) history is wide.
set -euo pipefail
test "$#" -eq 6 || {
    echo 'Usage: wide-release-source-holdout.sh RAVEL APP_GIT APP_PIN COMPANION_GIT COMPANION_PIN SCRATCH' >&2
    exit 2
}
bin=$(realpath "$1")
app=$(realpath "$2")
app_pin=$(git -C "$app" rev-parse --verify "$3^{commit}")
companion=$(realpath "$4")
companion_pin=$(git -C "$companion" rev-parse --verify "$5^{commit}")
scratch=$(realpath "$6")
size=${RAVEL_WIDE_RELEASE_HISTORY_BYTES:-2164260864}
[[ "$size" =~ ^[1-9][0-9]{6,9}$ ]]
available=$(df -P -B1 "$scratch" | awk 'NR==2{print $4}')
(( available >= 3 * size + (1 << 30) )) || { echo 'Insufficient disposable workspace for wide release source' >&2; exit 2; }
d=$(mktemp -d "$scratch/ravel-wide-release-source.XXXXXX")
trap 'rm -rf -- "$d"' EXIT
export TMPDIR="$d/tmp"
mkdir "$d"/{project,tmp}
r() { local at=$1; shift; "$bin" --json --at "$d/$at" "$@"; }
j() { jq -er "$1"; }
deny() {
    local message=$1; shift
    if "$@" >"$d/refused.out" 2>"$d/refused.err"; then
        echo "Unexpected release source admission: $*" >&2; exit 1
    fi
    if ! grep -Ei "$message" "$d/refused.err"; then
        cat "$d/refused.err" >&2
        return 1
    fi
}
for label in app companion; do
    if [[ "$label" == app ]]; then source=$app; pin=$app_pin; else source=$companion; pin=$companion_pin; fi
    r project git import "$source" --from-commit "$pin" --preserve-signed --preserve-encoding \
        --compact-blobs --group-metadata --checkout --into "$d/$label" >/dev/null
done
cat >"$d/app/wide-release.toml" <<'TOML'
schema=1
name='retained-wide-source'
[[tasks]]
name='build'
argv=['/bin/sh','-ec','test -f app/Cargo.toml && test ! -e app/old-input.bin && sha256sum companion/qoi.h > index.html']
outputs=['index.html']
TOML
commit() { r app commit -m "$1" --author-name Fixture --author-email fixture@example.test >/dev/null; }
if [[ -n "${RAVEL_WIDE_RELEASE_HISTORY_INPUT:-}" ]]; then
    cp -- "${RAVEL_WIDE_RELEASE_HISTORY_INPUT}" "$d/app/old-input.bin"
    test "$(wc -c <"$d/app/old-input.bin")" -eq "$size"
else
    truncate -s "$size" "$d/app/old-input.bin"
    printf 'exact old release source, removed from current checkout' |
        dd of="$d/app/old-input.bin" seek=524287 bs=1 conv=notrunc status=none
fi
payload_hash=$(sha256sum "$d/app/old-input.bin" |cut -d' ' -f1)
r app add old-input.bin wide-release.toml >/dev/null
commit 'Retain a large historical input'
old_commit=$(r app show @ |j .id)
r project project init wide-source >/dev/null
r project project component add app --repo "$d/app" --mount app >/dev/null
r project project component add companion --repo "$d/companion" --mount companion >/dev/null
old_snapshot=$(r project project snapshot create |j .snapshot.id)
r app rm old-input.bin >/dev/null
commit 'Remove the old input before the active release'
snapshot=$(r project project snapshot create --expect "$old_snapshot" --pin app=@ |j .snapshot.id)
run=$(r project pipeline run wide-release.toml --snapshot "$snapshot" --component app --trusted-host |j .run.id)
cat >"$d/route.toml" <<'TOML'
schema=1
migration='none'
[[services]]
name='site'
task='build'
TOML
port=$(python3 -c 'import socket;s=socket.socket();s.bind(("127.0.0.1",0));print(s.getsockname()[1])')
r project project rollout init local --port "$port" >/dev/null
r project project rollout promote local "$d/route.toml" --snapshot "$snapshot" --run "$run" >/dev/null
generation=$(r project project rollout status local |j .rollout.desired)
exporter() { r project project rollout export-generation local --generation "$generation" --body-bank "$@"; }
over='2 GiB|decoded byte|archive.*byte budget|payload.*budget|family archive reconstruction exceeds the admitted bytes'
if (( size > 2 << 30 )); then
    deny "$over" exporter --into "$d/default-archive" >"$d/export-denied"
    test ! -e "$d/default-archive"
fi
budget=$((4 << 30))
object_options=()
source_objects=0
if [[ "${RAVEL_RELEASE_COMPARE_SOURCE_OBJECT_BUDGET:-0}" == 1 ]]; then
    source_objects=$(r project project doctor "$snapshot" --deep | j '[.verification.objects[]] | add')
    object_options=(--source-object-budget "$source_objects")
    deny 'object budget|verification.*budget' exporter --into "$d/object-refused-export" \
        --source-byte-budget "$budget" --source-object-budget "$((source_objects - 1))" >"$d/object-export-denied"
    test ! -e "$d/object-refused-export"
fi
exporter --into "$d/archive" --source-byte-budget "$budget" "${object_options[@]}" >"$d/export.json"
archive=$(j .release_archive.id <"$d/export.json")
wire=$(j .release_archive.source_bytes <"$d/export.json")
family=$(j '.release_archive.family_source // false | tostring' <"$d/export.json")
compat=null
if [[ -n "${RAVEL_RELEASE_EXPECT_SOURCE_FORMAT:-}" ]]; then
    case "$RAVEL_RELEASE_EXPECT_SOURCE_FORMAT" in
        family) test "$family" = true ;;
        compact) test "$family" = false ;;
        *) echo 'Expected source format must be family or compact' >&2; exit 2 ;;
    esac
    exporter --compact-source --into "$d/compatibility" --source-byte-budget "$budget" \
        "${object_options[@]}" >"$d/compat-export.json"
    compat_wire=$(j .release_archive.source_bytes <"$d/compat-export.json")
    compat_id=$(j .release_archive.id <"$d/compat-export.json")
    jq -e '(.release_archive.family_source // false) == false' "$d/compat-export.json" >/dev/null
    diff -qr "$d/archive/blobs" "$d/compatibility/blobs"
    if [[ "$family" == true ]]; then
        test "$archive" != "$compat_id"
        ((wire * 100 <= compat_wire * 80))
    else
        test "$archive" = "$compat_id"
        diff -qr "$d/archive" "$d/compatibility"
    fi
fi
admission=null
if [[ "${RAVEL_INSPECT_RELEASE_ADMISSION:-0}" == 1 ]]; then
    mkdir "$d/manifest-only"
    cp "$d/archive/REPRODUCTION.json" "$d/manifest-only/REPRODUCTION.json"
    r . project inspect-release-archive "$d/manifest-only" --expect "$archive" >"$d/admission.json"
    jq -e --argjson wire "$wire" --arg id "$archive" '.release_admission
      | .archive == $id and .source_wire_bytes == $wire and .expected_archive_id_checked
        and (.bodies_verified | not) and (.publication_eligible | not)' "$d/admission.json" >/dev/null
    if r . project verify-release-archive "$d/manifest-only" --expect "$archive" >"$d/not-verified" 2>&1; then exit 1; fi
    admission=$(jq -c .release_admission "$d/admission.json")
fi
for item in app companion project; do mv "$d/$item" "$d/$item-offline"; done
# These are disposable imported fixture copies. Reclaim their blocks before
# retaining independent recovered source and re-materializing the old file.
rm -rf -- "$d/app-offline" "$d/companion-offline" "$d/project-offline"
if [[ -n "${RAVEL_RELEASE_EXPECT_SOURCE_FORMAT:-}" ]]; then
    r . project verify-release-archive "$d/compatibility" --expect "$compat_id" \
        --source-byte-budget "$budget" --source-wire-budget "$compat_wire" \
        "${object_options[@]}" --restore-project "$d/compat-source" >"$d/compat-receipt.json"
    r compat-source project doctor "$snapshot" --deep >/dev/null
    project_id=$(j .release_archive.project <"$d/export.json")
    for mode in archive compatibility; do
        r . project recover-bundle-paths "$d/$mode/source.rvp" --expect-project "$project_id" \
            --expect-snapshot "$snapshot" --path app/Cargo.toml --path companion/qoi.h \
            --into "$d/selected-$mode" >"$d/selected-$mode.json"
        git -C "$app" show "$app_pin:Cargo.toml" | cmp - "$d/selected-$mode/app/Cargo.toml"
        git -C "$companion" show "$companion_pin:qoi.h" | cmp - "$d/selected-$mode/companion/qoi.h"
        jq -e '.project_archive_workspace_path_export
          | (.workspace.components | length) == 2 and (.full_archive_verified | not)' "$d/selected-$mode.json" >/dev/null
    done
    if [[ "$family" == true ]]; then
        jq -e --argjson full_wire "$wire" '.project_archive_workspace_path_export.family_frame_work
            | .encoded_bytes > 0 and .encoded_bytes < $full_wire' "$d/selected-archive.json" >/dev/null
    fi
    compat=$(jq -cn --arg id "$compat_id" --argjson wire "$compat_wire" \
        --slurpfile automatic "$d/selected-archive.json" --slurpfile compact "$d/selected-compatibility.json" \
        '{id:$id,source_wire_bytes:$wire,independent_exact_source_recovered:true,same_output_bodies:true,
          selected_source_paths_exact:true,
          automatic_selected_work:($automatic[0].project_archive_workspace_path_export
            | {family_frame_work,decoded_compact_bytes,verified_payload_bytes,full_archive_verified}),
          compact_selected_work:($compact[0].project_archive_workspace_path_export
            | {family_frame_work,decoded_compact_bytes,verified_payload_bytes,full_archive_verified})}')
fi
s3=false
remote_admission=null
packed_remote_source=false
source_only_receipt=null
if [[ "${RAVEL_WIDE_RELEASE_S3:-0}" == 1 ]]; then
    case "${RAVEL_S3_TEST_ENDPOINT:?}" in
        http://127.0.0.1:*|http://localhost:*) ;;
        *) echo 'This holdout requires a disposable loopback S3 fixture' >&2; exit 2 ;;
    esac
    remote() {
        r . remote s3 --endpoint "${RAVEL_S3_TEST_ENDPOINT:?}" --region us-east-1 \
            --bucket "${RAVEL_S3_TEST_BUCKET:?}" --prefix wide-release-history "$@"
    }
    remote init >/dev/null
    packed_options=()
    if [[ "${RAVEL_S3_PACKED_SOURCE_VERIFICATION:-0}" == 1 ]]; then packed_options+=(--packed-source); fi
    deny 'wire byte budget' remote release-push "$d/archive" --expect "$archive" \
        --source-wire-budget 1 --source-byte-budget "$budget" >"$d/remote-export-denied"
    if (( source_objects > 0 )); then
        deny 'object budget|verification.*budget' remote release-push "$d/archive" --expect "$archive" \
            --source-wire-budget "$wire" --source-byte-budget "$budget" \
            --source-object-budget "$((source_objects - 1))" >"$d/remote-object-push-denied"
    fi
    artifact=$(jq -er .artifacts[0].id "$d/archive/REPRODUCTION.json")
    body=$(jq -er '.artifacts[0].entries[] | select(.path == "index.html") | .blob' "$d/archive/REPRODUCTION.json")
    selected_bytes=$(jq -er '.artifacts[0].entries[] | select(.path == "index.html") | .bytes' "$d/archive/REPRODUCTION.json")
    payload=$((wire + selected_bytes))
    deny 'release transfer.*byte budget' remote release-push "$d/archive" --expect "$archive" \
        --source-wire-budget "$wire" --source-byte-budget "$budget" --transfer-byte-budget 1 >"$d/transport-export-denied"
    if remote release-inspect "$archive" >"$d/absent-descriptor" 2>&1; then exit 1; fi
    remote release-push "$d/archive" --expect "$archive" \
        --source-wire-budget "$wire" --source-byte-budget "$budget" --transfer-byte-budget "$payload" \
        "${object_options[@]}" "${packed_options[@]}" >"$d/upload.json"
    mv "$d/archive" "$d/archive-offline"
    remote release-inspect "$archive" --transfer-byte-budget "$selected_bytes" >"$d/remote-admission.json"
    jq -e --argjson payload "$payload" --arg id "$archive" '.release_admission
      | .payload_bytes == $payload and (.payload_fits_transfer_byte_budget | not)
        and .manifest.archive == $id and (.manifest.bodies_verified | not)' "$d/remote-admission.json" >/dev/null
    remote release-fetch-outputs "$archive" --artifact "$artifact" --select index.html \
        --transfer-byte-budget "$selected_bytes" --into "$d/selected-output" >"$d/selected-output.json"
    cmp "$d/archive-offline/blobs/$body" "$d/selected-output/index.html"
    deny 'release transfer.*byte budget' remote release-fetch "$archive" --into "$d/transport-remote-refused" \
        --source-wire-budget "$wire" --source-byte-budget "$budget" --transfer-byte-budget "$selected_bytes" >"$d/transport-fetch-denied"
    test ! -e "$d/transport-remote-refused"
    remote_admission=$(jq -c .release_admission "$d/remote-admission.json")
    if [[ "${RAVEL_S3_SOURCE_ONLY_VERIFICATION:-0}" == 1 ]]; then
        # Only this isolated loopback fixture is allowed to remove the one output part.
        output_key="$RAVEL_S3_TEST_ENDPOINT/$RAVEL_S3_TEST_BUCKET/wide-release-history/project-object-parts/v1/$body"
        signed() { curl -fsS --max-time 30 --aws-sigv4 'aws:amz:us-east-1:s3' \
            --user "$AWS_ACCESS_KEY_ID:$AWS_SECRET_ACCESS_KEY" "$@"; }
        signed -X DELETE "$output_key" >/dev/null
        if remote release-fetch "$archive" --into "$d/no-output-full" --source-wire-budget "$wire" \
            --source-byte-budget "$budget" --transfer-byte-budget "$payload" >"$d/no-output-full.log" 2>&1; then
            echo "A complete release unexpectedly verified without its output" >&2; exit 1
        fi
        test ! -e "$d/no-output-full"
        deny 'release transfer.*byte budget' remote release-fetch-source "$archive" --into "$d/source-narrow" \
            --source-wire-budget "$wire" --source-byte-budget "$budget" --transfer-byte-budget "$((wire - 1))" >/dev/null
        test ! -e "$d/source-narrow"
        for mode in first retry; do
            remote release-fetch-source "$archive" --into "$d/source-$mode" --packed-source \
                --source-wire-budget "$wire" --source-byte-budget "$budget" --transfer-byte-budget "$wire" \
                --resume-dir "$d/source-resume" >"$d/source-$mode.json"
            test ! -e "$d/source-$mode/.ravel-project/runtime"
            test ! -e "$d/source-$mode/source.rvp"
        done
        jq -e --arg id "$archive" --arg snap "$snapshot" --argjson wire "$wire" \
            '.release_source | .archive == $id and .source.snapshot == $snap and .source_wire_bytes == $wire
            and (.source.packed_repositories | length) == 2 and (.artifact_bodies_verified | not)
            and (.publication_eligible | not)' "$d/source-first.json" >/dev/null
        jq -e '.resume_parts | .fetched_parts > 0 and .reused_parts == 0' "$d/source-first.json" >/dev/null
        jq -e '.resume_parts | .fetched_parts == 0 and .reused_parts > 0' "$d/source-retry.json" >/dev/null
        r source-first project doctor "$snapshot" --deep >/dev/null
        repo=''
        for item in "$d/source-first/.ravel-project/repositories"/*; do
            if "$bin" --json --at "$item" show "$old_commit" >/dev/null 2>&1; then repo=$item; break; fi
        done
        test -n "$repo"
        "$bin" --at "$repo" materialize "$old_commit" --path old-input.bin --into "$d/source-history" >/dev/null
        test "$(sha256sum "$d/source-history/old-input.bin" |cut -d' ' -f1)" = "$payload_hash"
        source_only_receipt=$(jq -cn --slurpfile first "$d/source-first.json" --slurpfile retry "$d/source-retry.json" \
            '{full_fetch_refused_missing_output:true,exact_history:true,initial:$first[0],retry:$retry[0]}')
        if [[ "${RAVEL_S3_CHECK_RELEASE_CAPSULE:-0}" == 1 ]]; then
            for mode in first retry; do
                remote release-fetch-source "$archive" --capsule --packed-source \
                    --into "$d/capsule-$mode" --source-wire-budget "$wire" --source-byte-budget "$budget" \
                    --transfer-byte-budget "$wire" --resume-dir "$d/capsule-resume" >"$d/capsule-$mode.json"
                for name in REPRODUCTION.json source.rvp; do
                    cmp "$d/archive-offline/$name" "$d/capsule-$mode/$name"
                done
                test "$(find "$d/capsule-$mode" -mindepth 1 -maxdepth 1 -type f | wc -l)" -eq 2
            done
            jq -e --argjson wire "$wire" '.resume_parts | .fetched_bytes == $wire
                and .fetched_parts > 0 and .reused_parts == 0' "$d/capsule-first.json" >/dev/null
            jq -e --argjson wire "$wire" '.resume_parts | .reused_bytes == $wire
                and .fetched_parts == 0 and .fetched_bytes == 0' "$d/capsule-retry.json" >/dev/null
            [ "$wire" -le "$((8 << 20))" ] || jq -e '.resume_parts.fetched_parts >= 2' "$d/capsule-first.json" >/dev/null
            env -u AWS_ACCESS_KEY_ID -u AWS_SECRET_ACCESS_KEY -u AWS_SESSION_TOKEN "$bin" --json \
                project rebuild-release-archive "$d/capsule-first" --expect "$archive" --source-only \
                --trusted-host --packed-source --source-wire-budget "$wire" --source-byte-budget "$budget" \
                >"$d/capsule-rebuilt.json"
            jq -e '.archive_rebuild | .matches and .archived_outputs == "manifest_only"
                and (.publication_eligible | not) and (.rebuilt.full_coverage | not)
                and .services[0].expected_artifact == .services[0].rebuilt_artifact' "$d/capsule-rebuilt.json" >/dev/null
            source_only_receipt=$(jq -c --slurpfile first "$d/capsule-first.json" \
                --slurpfile retry "$d/capsule-retry.json" --slurpfile build "$d/capsule-rebuilt.json" \
                '. + {sealed_capsule:{first:$first[0].resume_parts,retry:$retry[0].resume_parts,
                  exact_offline_rebuild:$build[0].archive_rebuild.services[0]}}' <<<"$source_only_receipt")
        fi
        signed -X PUT --data-binary @"$d/archive-offline/blobs/$body" "$output_key" >/dev/null
    fi
    deny 'wire byte budget' remote release-fetch "$archive" --into "$d/wire-remote-refused" \
        --source-wire-budget 1 --source-byte-budget "$budget" >"$d/remote-wire-denied"
    test ! -e "$d/wire-remote-refused"
    if (( source_objects > 0 )); then
        deny 'object budget|verification.*budget' remote release-fetch "$archive" --into "$d/remote-object-refused" \
            --source-wire-budget "$wire" --source-byte-budget "$budget" \
            --source-object-budget "$((source_objects - 1))" >"$d/remote-object-fetch-denied"
        test ! -e "$d/remote-object-refused"
    fi
    remote release-fetch "$archive" --resume-dir "$d/resume" --into "$d/archive" \
        --source-wire-budget "$wire" --source-byte-budget "$budget" --transfer-byte-budget "$payload" "${object_options[@]}" "${packed_options[@]}" >"$d/received.json"
    diff -qr "$d/archive-offline" "$d/archive"
    if (( ${#packed_options[@]} > 0 )); then
        jq -e --arg id "$archive" '.release_transfer.archive
          | .id == $id and (.packed_source_repositories | length) == 2' "$d/upload.json" >/dev/null
        jq -e --arg id "$archive" '.release_archive
          | .id == $id and (.packed_source_repositories | length) == 2' "$d/received.json" >/dev/null
        test -z "$(find "$TMPDIR" -name '.ravel-verify-release-*' -print -quit)"
        packed_remote_source=true
    fi
    s3=true
fi
verify() { r . project verify-release-archive "$d/archive" --expect "$archive" "$@"; }
deny 'wire byte budget' verify --source-wire-budget 1 --source-byte-budget "$budget" \
    --restore-project "$d/wire-refused" >"$d/wire-denied"
test ! -e "$d/wire-refused"
low_decoded=1
if (( size > 2 << 30 )); then low_decoded=$((2 << 30)); fi
deny "$over" verify --source-byte-budget "$low_decoded" --source-wire-budget "$wire" \
    --restore-project "$d/decoded-refused" >"$d/decoded-denied"
test ! -e "$d/decoded-refused"
if (( source_objects > 0 )); then
    deny 'object budget|verification.*budget' verify --source-byte-budget "$budget" --source-wire-budget "$wire" \
        --source-object-budget "$((source_objects - 1))" --restore-project "$d/source-object-refused" >"$d/objects-denied"
    test ! -e "$d/source-object-refused"
fi
verify --source-byte-budget "$budget" --source-wire-budget "$wire" "${object_options[@]}" --restore-project "$d/recovered" >"$d/verify.json"
cmp "$d/export.json" "$d/verify.json"
test ! -e "$d/recovered/.ravel-project/runtime"
r recovered project doctor "$snapshot" --deep >"$d/doctor.json"
repo=''
for item in "$d/recovered/.ravel-project/repositories"/*; do
    if "$bin" --json --at "$item" show "$old_commit" >/dev/null 2>&1; then repo=$item; break; fi
done
test -n "$repo"
"$bin" --at "$repo" materialize "$old_commit" --path old-input.bin --into "$d/recovered-old" >/dev/null
test "$(stat -c %s "$d/recovered-old/old-input.bin")" -eq "$size"
test "$(sha256sum "$d/recovered-old/old-input.bin" |cut -d' ' -f1)" = "$payload_hash"
packed_details=null
packed_rebuild=false
if [[ "${RAVEL_COMPARE_PACKED_RELEASE_SOURCE:-0}" == 1 ]]; then
    verify --source-byte-budget "$budget" --source-wire-budget "$wire" "${object_options[@]}" \
        --packed-source --restore-project "$d/packed" >"$d/packed.json"
    jq -S 'del(.release_archive.packed_source_repositories)' "$d/packed.json" | cmp - <(jq -S . "$d/verify.json")
    jq -e '.release_archive.packed_source_repositories | length == 2' "$d/packed.json" >/dev/null
    test ! -e "$d/packed/.ravel-project/runtime"
    r packed project doctor "$snapshot" --deep >"$d/packed-doctor.json"
    repo=''
    for item in "$d/packed/.ravel-project/repositories"/*; do
        if "$bin" --json --at "$item" show "$old_commit" >/dev/null 2>&1; then repo=$item; break; fi
    done
    test -n "$repo"
    "$bin" --at "$repo" materialize "$old_commit" --path old-input.bin --into "$d/packed-old" >/dev/null
    cmp "$d/recovered-old/old-input.bin" "$d/packed-old/old-input.bin"
    packed_details=$(jq -c .release_archive.packed_source_repositories "$d/packed.json")
    rebuild() { r . project rebuild-release-archive "$d/archive" --expect "$archive" \
        --source-byte-budget "$budget" --source-wire-budget "$wire" "${object_options[@]}" --packed-source "$@"; }
    rebuild --plan >"$d/packed-plan.json"
    jq -e --arg id "$archive" '.archive_rebuild_plan
        | .archive.id == $id and (.archive.packed_source_repositories | length) == 2
          and .publication_eligible == false' "$d/packed-plan.json" >/dev/null
    rebuild --trusted-host >"$d/packed-rebuild.json"
    jq -e --arg id "$archive" '.archive_rebuild
        | .archive.id == $id and .matches and .publication_eligible == false' "$d/packed-rebuild.json" >/dev/null
    packed_rebuild=true
fi
jq -cn --arg a "$app_pin" --arg b "$companion_pin" --arg id "$archive" \
    --arg run "$run" --arg snapshot "$snapshot" --arg old "$old_snapshot" \
    --arg payload_hash "$payload_hash" --argjson size "$size" --argjson wire "$wire" --argjson source_objects "$source_objects" --argjson s3 "$s3" \
    --argjson family "$family" --argjson compatibility "$compat" \
    --argjson packed "$packed_details" --argjson rebuilt "$packed_rebuild" --argjson admission "$admission" --argjson remote "$remote_admission" --argjson remote_packed "$packed_remote_source" --argjson source_only "$source_only_receipt" \
    '{git_sources:[$a,$b],release:$id,run:$run,snapshot:$snapshot,old_snapshot:$old,
      retained_blob_bytes:$size,retained_sha256:$payload_hash,sealed_source_wire_bytes:$wire,
      family_source:$family,compatibility_release:$compatibility,
      admitted_source_objects:(if $source_objects == 0 then null else $source_objects end),
      checked_independent_object_budget:($source_objects > 0),
      budgets_independent:true,offline_exact_restore:true,history_materialization_exact:true,
      active_checkout_excludes_old_blob:true,actual_s3_transfer:$s3,packed_source_repositories:$packed,packed_rebuild_matches:$rebuilt,manifest_admission:$admission,remote_release_admission:$remote,wire_verified_with_packed_source:$remote_packed,source_only_recovery:$source_only}'
