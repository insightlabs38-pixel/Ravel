#!/usr/bin/env bash
# Real local provider holdout: reopen a full exact cache after part publication.
set -euo pipefail
test "$#" -eq 2 || { echo 'Usage: s3-resume-scratch-holdout.sh RAVEL SCRATCH' >&2; exit 2; }
ravel=$(realpath "$1")
root=$(mktemp -d "$(realpath "$2")/ravel-resume-cut.XXXXXX")
trap 'chmod u+w "$root/seed" 2>/dev/null || true; rm -rf -- "$root"' EXIT
: "${RAVEL_S3_TEST_ENDPOINT:?local S3 endpoint}"
: "${RAVEL_S3_TEST_BUCKET:?local S3 bucket}"
case "$RAVEL_S3_TEST_ENDPOINT" in http://127.0.0.1:*|http://localhost:*) ;; *) exit 2 ;; esac
namespace="resume-cut-${root##*.}"
r() { local at=$1; shift; "$ravel" --json --at "$root/$at" "$@"; }
s3() { local at=$1; shift; r "$at" remote s3 --endpoint "$RAVEL_S3_TEST_ENDPOINT" \
    --bucket "$RAVEL_S3_TEST_BUCKET" --region us-east-1 --prefix "$namespace" "$@"; }
part=$((8 << 20))
bytes=$((part * 8 + 37))
mkdir "$root/source"
r source init >/dev/null
python3 - "$root/source/wide.bin" "$part" "$bytes" <<'PY'
import sys
name, part, size = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
with open(name, 'wb') as f:
    f.truncate(size)
    for offset in range(0, size, part):
        f.seek(offset)
        f.write(f'Ravel part {offset // part:04d}'.encode())
PY
sha256sum "$root/source/wide.bin" | cut -d' ' -f1 >"$root/source.sha"
r source add wide.bin >/dev/null
r source commit -m 'Durable verified parts' --author-name Fixture --author-email fixture@example.test >/dev/null
tip=$(r source show @ | jq -er .id)
s3 source init --wide-blobs >/dev/null
s3 source push >/dev/null
mv "$root/source" "$root/source-offline"
s3 . clone --expect-head "$tip" --into "$root/first" --resume-dir "$root/cache" \
    --resume-byte-budget "$bytes" >"$root/first.json"
if [[ "${RAVEL_TEST_READ_ONLY_SEED:-0}" == 1 ]]; then
    mkdir "$root/seed"
    cp "$root/cache/repository-resume.json" "$root/seed/"
    cp "$root/cache"/part-* "$root/seed/"
    seed_parts=("$root/seed"/part-*)
    test "${#seed_parts[@]}" -eq 9
    missing=$(stat -c '%s' "${seed_parts[0]}")
    rm -- "${seed_parts[0]}" # A deliberately incomplete disposable imported seed.
    chmod a-w "$root/seed"/*
    chmod a-w "$root/seed"
    (cd "$root/seed"; sha256sum * | sort) >"$root/seed.before"
    s3 . clone --expect-head "$tip" --into "$root/recovered" --resume-dir "$root/seed" \
        --resume-read-only --resume-byte-budget "$bytes" >"$root/recovered.json"
    (cd "$root/seed"; sha256sum * | sort) >"$root/seed.after"
    cmp "$root/seed.before" "$root/seed.after"
    test ! -e "$root/seed/resume.lock"
    test "$(r recovered show @ | jq -er .id)" = "$tip"
    sha256sum "$root/recovered/wide.bin" | cut -d' ' -f1 | cmp - "$root/source.sha"
    r recovered verify --deep >/dev/null
    jq -ecn --arg tip "$tip" --argjson bytes "$bytes" --argjson missing "$missing" \
      --slurpfile recovered "$root/recovered.json" '
      $recovered[0].resume_parts as $r
      | if ($r.fetched_parts==1 and $r.fetched_bytes==$missing and $r.reused_parts==8
            and $r.reused_bytes==($bytes-$missing) and $r.retained_bytes==($bytes-$missing))
        then {commit:$tip, bytes:$bytes, portable_seed_unchanged:true, exact_clone:true,
              source_offline:true, recovered:$r}
        else error("unexpected read-only cache receipt") end'
    exit
fi
# The unit test makes three real process cuts. Here reproduce only the
# normal same-inode names left after linking a fully verified part.
cache_parts=("$root/cache"/part-*)
test "${#cache_parts[@]}" -eq 9
scratch="$root/cache/pending-00000000000000000000000000000000"
ln "${cache_parts[0]}" "$scratch"
s3 . clone --expect-head "$tip" --into "$root/recovered" --resume-dir "$root/cache" \
    --resume-byte-budget "$bytes" >"$root/recovered.json"
test ! -e "$scratch"
test "$(r recovered show @ | jq -er .id)" = "$tip"
sha256sum "$root/recovered/wide.bin" | cut -d' ' -f1 | cmp - "$root/source.sha"
r recovered verify --deep >/dev/null
jq -ecn --arg tip "$tip" --argjson bytes "$bytes" --slurpfile first "$root/first.json" \
  --slurpfile recovered "$root/recovered.json" '
  $first[0].resume_parts as $a | $recovered[0].resume_parts as $b
  | ($a.fetched_parts==9 and $a.retained_bytes==$bytes
     and $b.fetched_parts==0 and $b.reused_bytes==$bytes and $b.reused_parts==9)
    as $passed | if $passed then
  {commit:$tip, bytes:$bytes, first:$a, recovered:$b, scratch_removed:true,
   exact_clone:true, source_offline:true} else error("unexpected cache receipt") end'
