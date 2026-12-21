#!/usr/bin/env bash
# Prove that a sealed source-only S3 transfer can be carried to an offline
# host, checked, and used to rebuild an exact independent service.
set -euo pipefail
test "$#" -eq 1 || { echo 'Usage: holdout-sealed-release-source.sh RAVEL' >&2; exit 2; }
case "${RAVEL_S3_TEST_ENDPOINT:?}" in
    http://127.0.0.1:*|http://localhost:*) ;;
    *) echo 'This holdout requires a disposable loopback S3 fixture' >&2; exit 2 ;;
esac
root=$(cd "$(dirname "$0")/.." && pwd)
fixture="$root/tests/fixtures/portable-archive-selective"
bin=$(realpath "$1")
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
prefix="sealed-source-$(basename "$scratch")"
remote() {
    "$bin" --json remote s3 --endpoint "$RAVEL_S3_TEST_ENDPOINT" --region us-east-1 \
        --bucket "${RAVEL_S3_TEST_BUCKET:?}" --prefix "$prefix" "$@"
}
local_ravel() { env -u AWS_ACCESS_KEY_ID -u AWS_SECRET_ACCESS_KEY -u AWS_SESSION_TOKEN "$bin" --json "$@"; }
id=$(jq -er .id "$fixture/receipt.json")
snapshot=$(jq -er .snapshot "$fixture/receipt.json")
wire=$(wc -c <"$fixture/archive/source.rvp")
remote init >"$scratch/init.json"
remote release-push "$fixture/archive" --expect "$id" >"$scratch/published.json"
# Remove an original output from this fixture only; retain the exact sealed source.
body=$(jq -er '.artifacts[0].entries[0].blob' "$fixture/archive/REPRODUCTION.json")
curl -fsS --max-time 30 --aws-sigv4 aws:amz:us-east-1:s3 \
    --user "${AWS_ACCESS_KEY_ID:?}:${AWS_SECRET_ACCESS_KEY:?}" -X DELETE \
    "$RAVEL_S3_TEST_ENDPOINT/$RAVEL_S3_TEST_BUCKET/$prefix/project-object-parts/v1/$body" >/dev/null
if remote release-fetch "$id" --into "$scratch/full" >"$scratch/full.log" 2>&1; then
    echo 'Full transfer unexpectedly passed without an original output' >&2; exit 1
fi
test ! -e "$scratch/full"
if remote release-fetch-source "$id" --capsule --into "$scratch/narrow" \
    --transfer-byte-budget "$((wire - 1))" >"$scratch/narrow.log" 2>&1; then
    echo 'Source capsule incorrectly admitted a one-byte-short transfer' >&2; exit 1
fi
grep -q 'release transfer.*byte budget' "$scratch/narrow.log"
test ! -e "$scratch/narrow"
for attempt in download retry; do
    remote release-fetch-source "$id" --capsule --packed-source \
        --into "$scratch/$attempt" --transfer-byte-budget "$wire" \
        --resume-dir "$scratch/resume" >"$scratch/$attempt.json"
    diff -u <(printf 'REPRODUCTION.json\nsource.rvp\n') \
        <(find "$scratch/$attempt" -mindepth 1 -maxdepth 1 -printf '%f\n' | LC_ALL=C sort)
    for name in REPRODUCTION.json source.rvp; do
        cmp "$fixture/archive/$name" "$scratch/$attempt/$name"
    done
done
jq -e --arg id "$id" --arg snapshot "$snapshot" --argjson wire "$wire" \
    '.release_source_capsule | .archive == $id and .source.snapshot == $snapshot
      and .source_wire_bytes == $wire and (.artifact_bodies_verified | not)
      and (.publication_eligible | not) and (.source.packed_repositories | length) == 2' \
    "$scratch/download.json" >/dev/null
jq -e '.resume_parts | .fetched_parts > 0 and .reused_parts == 0' "$scratch/download.json" >/dev/null
jq -e '.resume_parts | .fetched_parts == 0 and .reused_parts > 0' "$scratch/retry.json" >/dev/null
if local_ravel project verify-release-archive "$scratch/download" --expect "$id" >/dev/null 2>&1; then
    echo 'Full local verification unexpectedly accepted a capsule with no output bodies' >&2; exit 1
fi
local_ravel project rebuild-release-archive "$scratch/download" --expect "$id" \
    --source-only --trusted-host --service page >"$scratch/rebuild.json"
jq -e '.archive_rebuild | .matches and .archived_outputs == "manifest_only"
    and (.publication_eligible | not) and (.rebuilt.full_coverage | not)
    and (.services | length) == 1
    and .services[0].expected_artifact == .services[0].rebuilt_artifact' "$scratch/rebuild.json" >/dev/null
jq -n --arg id "$id" --arg snapshot "$snapshot" --argjson wire "$wire" \
    --slurpfile first "$scratch/download.json" --slurpfile retry "$scratch/retry.json" \
    --slurpfile build "$scratch/rebuild.json" \
    '{archive:$id,snapshot:$snapshot,downloaded_sealed_source_bytes:$wire,
      full_release_refused_missing_original_body:true,one_byte_short_refused:true,
      first:$first[0].resume_parts,retry:$retry[0].resume_parts,
      rebuilt:$build[0].archive_rebuild.services[0],publication_eligible:false}'
