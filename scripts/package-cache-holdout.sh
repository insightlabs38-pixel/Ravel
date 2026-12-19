#!/usr/bin/env bash
# Warm and cold exact-revision packaging in independently rooted caches.
set -euo pipefail
[[ $# -eq 4 ]] || { printf 'Usage: %s GIT_ROOT REV_A REV_B DISPOSABLE_SCRATCH\n' "$0" >&2; exit 2; }
source_repo="$(cd -- "$1" && pwd -P)"
a="$2"
b="$3"
scratch="$(cd -- "$4" && pwd -P)"
root="$(mktemp -d "$scratch/ravel-package-cache-proof.XXXXXX")"
trap 'rm -rf -- "$root"' EXIT
git clone --quiet --no-hardlinks --single-branch --branch develop "$source_repo" "$root/repo"
cp "$(dirname -- "${BASH_SOURCE[0]}")/package-local.sh" "$root/repo/scripts/package-local.sh"
export RAVEL_PACKAGE_REUSE_DEPENDENCIES=1
run() {
    local case_name="$1" rev="$2" cache="$3" began ended artifact checksum bytes size
    artifact="$root/$case_name.tar.gz"
    began="$(date +%s%N)"
    CARGO_TARGET_DIR="$cache" bash "$root/repo/scripts/package-local.sh" \
        "$rev" "$artifact" full >"$root/$case_name.log" 2>&1 || { tail -60 "$root/$case_name.log" >&2; exit 1; }
    ended="$(date +%s%N)"
    checksum="$(sha256sum "$artifact" | awk '{print $1}')"
    bytes="$(stat -c %s "$artifact")"
    size="$(du -s -B1 "$cache" | awk '{print $1}')"
    printf '%s,%s,%s,%s,%s,%s\n' "$case_name" "$rev" "$((ended - began))" "$bytes" "$size" "$checksum"
}
printf 'case,revision,elapsed_ns,archive_bytes,cache_allocated_bytes,archive_sha256\n'
run a-cold "$a" "$root/cache-a"
run b-warm "$b" "$root/cache-a"
run a-restored "$a" "$root/cache-a"
cmp "$root/a-cold.tar.gz" "$root/a-restored.tar.gz"
# Only the fixture's own first dependency cache is removed. The independent
# second root has to build its dependencies exactly once, from B, not A.
rm -rf -- "$root/cache-a"
run b-cold "$b" "$root/independent/cache-b"
run a-independent "$a" "$root/independent/cache-b"
cmp "$root/b-warm.tar.gz" "$root/b-cold.tar.gz"
cmp "$root/a-cold.tar.gz" "$root/a-independent.tar.gz"
if cmp -s "$root/a-cold.tar.gz" "$root/b-warm.tar.gz"; then exit 1; fi
