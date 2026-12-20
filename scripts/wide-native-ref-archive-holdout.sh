#!/usr/bin/env bash
# Verify a portable native archive above both the old ref and header limits.
set -euo pipefail
test "$#" -eq 4 || {
    echo 'Usage: wide-native-ref-archive-holdout.sh RAVEL QOI_GIT PIN SCRATCH' >&2; exit 2;
}
bin=$(realpath "$1")
origin=$(realpath "$2")
pin=$(git -C "$origin" rev-parse --verify "$3^{commit}")
prev=$(git -C "$origin" rev-parse "$pin^")
root=$(mktemp -d "$(realpath "$4")/ravel-wide-native-refs.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
n=${RAVEL_NATIVE_ARCHIVE_EXTRA_REFS:-32768}
test "$n" -ge 8192
count=$((n+1))
cap=$((count+16))
r() { local at=$1; shift; "$bin" --json --at "$root/$at" "$@"; }
deny_refs() {
    if "$@" >"$root/refused.out" 2>"$root/refused.err"; then
        echo "Unexpected archive ref admission: $*" >&2; exit 1
    fi
    grep -Ei 'ref count|header.*byte limit' "$root/refused.err" >/dev/null
}
GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null git init -q --bare --ref-format=reftable -b main "$root/input.git"
git -C "$root/input.git" fetch --quiet --no-tags "$origin" "$pin"
git -C "$root/input.git" update-ref refs/heads/main "$pin"
python3 - "$n" "$pin" "$prev" <<'PY' | git -C "$root/input.git" update-ref --stdin
import sys
n, pin, previous = int(sys.argv[1]), sys.argv[2], sys.argv[3]
for i in range(n):
    ns = "tags" if i % 5 == 0 else "heads"
    name = f"archived-component-namespace/retained-recovery-point-for-portable-long-names/snapshot-{i % 73:02}/" + f"immutable-history-anchor-{i:07}"
    print(f"create refs/{ns}/{name} {pin if i % 3 else previous}")
PY
git -C "$root/input.git" for-each-ref --format='%(refname) %(objectname)' >"$root/git.expected"
test "$(wc -l <"$root/git.expected")" -eq "$count"
r . git import "$root/input.git" --reftable --ref-budget "$cap" --preserve-signed \
    --preserve-encoding --compact-blobs --group-metadata --into "$root/native" >/dev/null
deny_refs r native bundle write-refs --into "$root/not-written"
test ! -e "$root/not-written"
r native bundle write-refs --into "$root/raw.rvb" --ref-budget "$cap" >"$root/written.raw"
r native bundle write-refs --into "$root/compact.rvb" --compact --ref-budget "$cap" >"$root/written.compact"
cmp "$root/written.raw" "$root/written.compact"
header=$(python3 - "$root/raw.rvb" <<'PY'
import struct, sys
with open(sys.argv[1], "rb") as f:
    marker = b"RAVEL-REPOSITORY-REFS\x01"
    assert f.read(len(marker)) == marker
    print(struct.unpack("<I", f.read(4))[0])
PY
)
if (( n >= 32768 )); then test "$header" -gt $((4<<20)); fi
mv "$root"/input.git "$root"/input-offline.git
mv "$root"/native "$root"/native-offline
denied="$root/refused"
deny_refs r . bundle restore-refs "$root/raw.rvb" --into "$denied"
deny_refs r . bundle restore-refs "$root/compact.rvb" --ref-budget "$((count-1))" --into "$denied"
test ! -e "$denied"
r . bundle verify-refs "$root/compact.rvb" --ref-budget "$count" --scratch "$root" >"$root/verification"
r . bundle restore-refs "$root/raw.rvb" --ref-budget "$cap" --into "$root/restored-raw" >"$root/restored-raw.json"
cmp "$root/written.raw" "$root/restored-raw.json"
r . bundle restore-refs "$root/compact.rvb" --ref-budget "$cap" --packed --checkout \
    --into "$root/restored-compact" >"$root/restored-compact.json"
jq -S .archive "$root/restored-compact.json" >"$root/receipt.compact"
jq -S .archive "$root/restored-raw.json" |cmp - "$root/receipt.compact"
git -C "$origin" show "$pin:qoi.h" |cmp - "$root/restored-compact/qoi.h"
r restored-compact verify --deep >"$root/deep.json"
ulimit -n 512
r restored-compact git export --packed --reftable --ref-budget "$cap" --into "$root/return.git" >/dev/null
git -C "$root/return.git" for-each-ref --format='%(refname) %(objectname)' |cmp - "$root/git.expected"
git -C "$root/return.git" fsck --strict --full
git -C "$root/return.git" refs verify --strict
jq -cn --arg pin "$pin" --argjson refs "$count" --argjson header "$header" \
    --argjson raw "$(stat -c %s "$root/raw.rvb")" --argjson compact "$(stat -c %s "$root/compact.rvb")" \
    '{git_source_pin:$pin,exact_refs:$refs,raw_header_bytes:$header,raw_bytes:$raw,compact_bytes:$compact,
      same_receipts:true,under_ref_budget_no_publication:true,offline_raw_and_packed_restore:true,
      exact_materialized_source:true,independent_git_strict_checks:true}'
