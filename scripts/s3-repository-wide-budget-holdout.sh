#!/usr/bin/env bash
# Use only an explicitly supplied disposable local S3-compatible fixture.
set -euo pipefail
bin=$(realpath "${1:?Ravel executable}")
git_repo=$(realpath "${2:?complete local QOI Git repository}")
pin=${3:?exact QOI Git commit}
scratch=$(realpath "${4:?existing scratch directory}")
: "${RAVEL_S3_TEST_ENDPOINT:?loopback fixture endpoint}"
: "${RAVEL_S3_TEST_BUCKET:?disposable fixture bucket}"
case "$RAVEL_S3_TEST_ENDPOINT" in
    http://127.0.0.1:*|http://localhost:*) ;;
    *) echo 'This holdout requires a disposable loopback S3 fixture' >&2; exit 2 ;;
esac
bytes=${RAVEL_S3_WIDE_BYTES:-2147483648}
[[ "$bytes" =~ ^[1-9][0-9]{0,9}$ ]]
cap=$((3 << 30))
root=$(mktemp -d "$scratch/ravel-wide-s3-repository.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
namespace="ravel-native-wide-$(basename "$root")"
r() { local at=$1; shift; "$bin" --json --at "$root/$at" "$@"; }
s3() { local at=$1; shift; r "$at" remote s3 --endpoint "$RAVEL_S3_TEST_ENDPOINT"     --bucket "$RAVEL_S3_TEST_BUCKET" --region us-east-1 --prefix "$namespace" "$@"; }
deny_budget() {
    if "$@" >"$root/refused.out" 2>"$root/refused.err"; then
        echo 'Unexpected under-budget S3 success' >&2; exit 1
    fi
    grep -q 'byte limit\|byte budget' "$root/refused.err"
}
r . git import "$git_repo" --from-commit "$pin" --preserve-signed --checkout     --into "$root/native" >/dev/null
initial=$(r native show @ |jq -er .id)
s3 native init --wide-blobs >"$root/remote.json"
test "$(jq -er .segment_profile <"$root/remote.json")" = wide
s3 native push >"$root/initial.json"
s3 . clone --expect-head "$initial" --into "$root/peer" >/dev/null
s3 . clone --expect-head "$initial" --into "$root/working" >/dev/null
file="$root/native/ravel-large-s3.bin"
truncate -s "$bytes" "$file"
printf 'first exact segment' | dd of="$file" bs=1 seek=4784 conv=notrunc status=none
printf 'last exact segment' | dd of="$file" bs=1 seek="$((bytes - 32))" conv=notrunc status=none
sha256sum "$file"|cut -d' ' -f1 >"$root/expected.sha"
r native add ravel-large-s3.bin >/dev/null
r native commit -m 'Wide-profile full Blob fixture' --author-name Fixture --author-email fixture@example.test >/dev/null
tip=$(r native show @ |jq -er .id)
rm -- "$file"

if (( bytes >= 2 << 30 )); then
    deny_budget s3 native push --expect "$initial"
fi
deny_budget s3 native push --expect "$initial" --byte-budget 1
test "$(s3 . head |jq -er .head)" = "$initial"
s3 native push --expect "$initial" --byte-budget "$cap" >"$root/advanced.json"
test "$(s3 . head |jq -er .head)" = "$tip"
mv "$root/native" "$root/source-offline"
if (( bytes >= 2 << 30 )); then
    deny_budget s3 . clone --expect-head "$tip" --into "$root/default-no-clone"
    test ! -e "$root/default-no-clone"
fi
deny_budget s3 peer fetch --expect-head "$tip" --base "$initial" --into incoming --byte-budget 1
if r peer show branch:incoming >/dev/null 2>&1; then exit 1; fi
s3 peer fetch --expect-head "$tip" --base "$initial" --into incoming --byte-budget "$cap" >"$root/fetch.json"
test "$(r peer show branch:incoming |jq -er .id)" = "$tip"
test "$(r peer show @ |jq -er .id)" = "$initial"
test ! -e "$root/peer/ravel-large-s3.bin"
r peer verify --deep >"$root/fetch-deep.json"
rm -rf -- "$root/peer"

deny_budget s3 working pull --expect-head "$tip" --byte-budget 1
test "$(r working show @ |jq -er .id)" = "$initial"
s3 working pull --expect-head "$tip" --byte-budget "$cap" >"$root/pull.json"
test "$(r working show @ |jq -er .id)" = "$tip"
sha256sum "$root/working/ravel-large-s3.bin" |cut -d' ' -f1 |cmp - "$root/expected.sha"
r working verify --deep >"$root/pull-deep.json"
rm -rf -- "$root/working"
deny_budget s3 . clone --expect-head "$tip" --into "$root/refused" --byte-budget 1
test ! -e "$root/refused"
s3 . clone --expect-head "$tip" --into "$root/cloned" --byte-budget "$cap" >"$root/clone.json"
test "$(r cloned show @ |jq -er .id)" = "$tip"
sha256sum "$root/cloned/ravel-large-s3.bin" |cut -d' ' -f1 |cmp - "$root/expected.sha"
r cloned verify --deep >"$root/clone-deep.json"
jq -cn --arg git_pin "$pin" --arg initial "$initial" --arg tip "$tip" --argjson blob "$bytes"     --slurpfile push "$root/advanced.json" --slurpfile fetch "$root/fetch.json"     --slurpfile clone "$root/clone.json" --slurpfile a "$root/fetch-deep.json"     --slurpfile b "$root/pull-deep.json" --slurpfile c "$root/clone-deep.json"     '{git_pin:$git_pin,initial:$initial,final:$tip,blob_bytes:$blob,
      transported_upload_bytes:$push[0].transfer.payload_bytes,
      fetched_logical_bytes:$fetch[0].transfer.payload_bytes,
      cloned_logical_bytes:$clone[0].transfer.payload_bytes,
      independently_deep_verified:($a[0].verification.deep and $b[0].verification.deep and $c[0].verification.deep),
      fetch_tracking_only:true,exact_materialized_bytes:true,source_offline:true,
      smaller_budget_no_publication:true}'
