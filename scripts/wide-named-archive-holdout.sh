#!/usr/bin/env bash
# Exercise the unchanged named-ref wire format beyond the independent 2 GiB default.
set -euo pipefail
test "$#" -eq 4 || {
    echo 'Usage: wide-named-archive-holdout.sh RAVEL LOCAL_GIT GIT_PIN SCRATCH' >&2
    exit 2
}
bin=$(realpath "$1")
git_source=$(realpath "$2")
git_pin=$(git -C "$git_source" rev-parse --verify "$3^{commit}")
root=$(mktemp -d "$(realpath "$4")/ravel-wide-named-archive.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
cap=$((4 << 30))
bytes=${RAVEL_NAMED_ARCHIVE_HOLDOUT_BYTES:-2147483648}
[[ "$bytes" =~ ^[1-9][0-9]{6,9}$ ]]
r() { local at=$1; shift; "$bin" --json --at "$root/$at" "$@"; }
deny_budget() {
    if "$@" >"$root/refused.out" 2>"$root/refused.err"; then
        echo 'Unexpected named-ref archive under-budget success' >&2
        exit 1
    fi
    grep -q 'byte limit\|byte budget\|2 GiB budget' "$root/refused.err"
}
r . git import "$git_source" --from-commit "$git_pin" --preserve-signed --preserve-encoding \
    --preserve-gitlinks --group-metadata --compact-blobs --into "$root/source" >/dev/null
branch=$(r source branch | jq -er '.current')
original=$(r source show @ | jq -er .id)
r source branch retained --from "commit:$original" >/dev/null
r source tag retained-tag --target "commit:$original" >/dev/null
file="$root/source/archive-wide.bin"
truncate -s "$bytes" "$file"
printf 'archive header sample' | dd of="$file" bs=1 seek=8913 conv=notrunc status=none
printf 'archive tail sample' | dd of="$file" bs=1 seek="$((bytes - 32))" conv=notrunc status=none
expected=$(sha256sum "$file" | cut -d' ' -f1)
r source add archive-wide.bin >/dev/null
r source commit -m 'Wide archive fixture' --author-name Fixture --author-email fixture@example.test >/dev/null
native=$(r source show @ | jq -er .id)
rm -- "$file"
deny_budget r source bundle write-refs --into "$root/refused-write" --compact --byte-budget 1
if (( bytes >= 2 << 30 )); then
    deny_budget r source bundle write-refs --into "$root/refused-write" --compact
fi
test ! -e "$root/refused-write"
r source bundle write-refs --into "$root/archive" --compact --byte-budget "$cap" >"$root/written.json"
mv "$root/source" "$root/source-offline"
# Verification, regular restore, and direct packed checkout admit independently.
deny_budget r . bundle verify-refs "$root/archive" --scratch "$root" --byte-budget 1
deny_budget r . bundle restore-refs "$root/archive" --packed --into "$root/refused-read" --byte-budget 1
if (( bytes >= 2 << 30 )); then
    deny_budget r . bundle restore-refs "$root/archive" --packed --into "$root/refused-read"
fi
test ! -e "$root/refused-read"
r . bundle verify-refs "$root/archive" --scratch "$root" --byte-budget "$cap" >"$root/verified.json"
r . bundle restore-refs "$root/archive" --packed --checkout --into "$root/restored" --byte-budget "$cap" >"$root/restored.json"
test "$(r restored show "branch:$branch" | jq -er .id)" = "$native"
test "$(r restored show branch:retained | jq -er .id)" = "$original"
test "$(r restored show tag:retained-tag | jq -er .id)" = "$original"
test "$(sha256sum "$root/restored/archive-wide.bin" | cut -d' ' -f1)" = "$expected"
cmp <(jq -cS .archive "$root/written.json") <(jq -cS .archive "$root/verified.json")
cmp <(jq -cS .archive "$root/written.json") <(jq -cS .archive "$root/restored.json")
r restored verify --deep >/dev/null
jq -cn --arg git_pin "$git_pin" --arg tip "$native" --arg hash "$expected" \
    --argjson logical "$bytes" --argjson wire "$(stat -c %s "$root/archive")" \
    --slurpfile written "$root/written.json" \
    '{source_git_pin:$git_pin,tip:$tip,large_file_bytes:$logical,checked_file_sha256:$hash,encoded_bytes:$wire,
      archive:$written[0].archive,exact_archive_receipts:true,scratch_verify:true,packed_checkout:true,
      source_path_offline:true,independent_budget_refusal:true}'
