#!/usr/bin/env bash
# Give a single real provider restore more than the legacy verified part cache.
set -euo pipefail
test "$#" -eq 2 || { echo 'Usage: s3-wide-resume-cache-holdout.sh RAVEL SCRATCH' >&2; exit 2; }
ravel=$(realpath "$1")
root=$(mktemp -d "$(realpath "$2")/ravel-wide-resume.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
: "${RAVEL_S3_TEST_ENDPOINT:?local S3 endpoint}"
: "${RAVEL_S3_TEST_BUCKET:?local S3 bucket}"
case "$RAVEL_S3_TEST_ENDPOINT" in http://127.0.0.1:*|http://localhost:*) ;; *) exit 2 ;; esac
namespace="wide-resume-${root##*.}"
r() { local at=$1; shift; "$ravel" --json --at "$root/$at" "$@"; }
s3() { local at=$1; shift; r "$at" remote s3 --endpoint "$RAVEL_S3_TEST_ENDPOINT" \
    --bucket "$RAVEL_S3_TEST_BUCKET" --region us-east-1 --prefix "$namespace" "$@"; }
part=$((8 << 20))
parts=72
bytes=$((parts * part))
mkdir "$root/source"
r source init >/dev/null
python3 - "$root/source/wide.bin" "$part" "$parts" <<'PY'
import sys
name, part, pieces = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
with open(name, 'wb') as f:
    f.truncate(part * pieces)
    for index in range(pieces):
        f.seek(part * index + 113)
        f.write(f'Exact unique segment {index:04d}'.encode())
PY
sha256sum "$root/source/wide.bin"|cut -d' ' -f1 >"$root/source.sha"
r source add wide.bin >/dev/null
r source commit -m '72 independent retained segments' --author-name Fixture --author-email fixture@example.test >/dev/null
tip=$(r source show @|jq -er .id)
s3 source init --wide-blobs >/dev/null
s3 source push >"$root/push"
mv "$root/source" "$root/source-offline"
clone() {
    local label=$1; shift
    s3 . clone --expect-head "$tip" --into "$root/target" --resume-dir "$root/cache" "$@" >"$root/$label"
    test "$(r target show @|jq -er .id)" = "$tip"
    sha256sum "$root/target/wide.bin"|cut -d' ' -f1|cmp - "$root/source.sha"
    r target verify --deep >/dev/null
    rm -rf -- "$root/target"
}
clone default
clone widened --resume-byte-budget "$bytes"
clone replay --resume-byte-budget "$bytes"
if s3 . clone --expect-head "$tip" --into "$root/refused" --resume-dir "$root/cache" \
  --resume-byte-budget "$((bytes - 1))" >"$root/bad.out" 2>"$root/bad.err"; then exit 1; fi
test ! -e "$root/refused"
grep -Eq 'cache byte budget|verified record budget' "$root/bad.err"
jq -ecn --arg tip "$tip" --argjson bytes "$bytes" --argjson parts "$parts" \
  --slurpfile default "$root/default" --slurpfile widened "$root/widened" --slurpfile replay "$root/replay" '
  $default[0].resume_parts as $a | $widened[0].resume_parts as $b | $replay[0].resume_parts as $c
  | select($a.fetched_parts==$parts and $a.retained_bytes==536870912
           and $b.fetched_parts==8 and $b.reused_parts==64 and $b.retained_bytes==$bytes
           and $c.fetched_parts==0 and $c.reused_bytes==$bytes)
  | {commit:$tip, bytes:$bytes, ordinary:$a, widened:$b, replay:$c,
     exact_clone:true, source_offline:true, smaller_cache_rejected:true}'
