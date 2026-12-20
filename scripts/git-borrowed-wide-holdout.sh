#!/usr/bin/env bash
# Read a wide historical Blob from a real local shared clone after source owners go offline.
set -euo pipefail
test "$#" -eq 4 || { echo "Usage: $0 RAVEL QOI_GIT PIN SCRATCH" >&2; exit 2; }
bin=$(realpath "$1"); repo=$(realpath "$2"); pin=$(git -C "$repo" rev-parse --verify "$3^{commit}")
root=$(mktemp -d "$(realpath "$4")/ravel-borrowed-wide.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
git clone -q --no-hardlinks "$repo" "$root/donor"
git clone -q --shared "$root/donor" "$root/borrowed"
git -C "$root/borrowed" checkout -q --detach "$pin"
bytes=$((72 << 20))
file="$root/borrowed/native-wide-fixture.bin"
truncate -s "$bytes" "$file"
printf 'independent shape and late bytes' | dd of="$file" bs=1 seek="$((bytes-128))" conv=notrunc status=none
printf 'small prefix' | dd of="$file" bs=1 seek=12 conv=notrunc status=none
digest=$(sha256sum "$file" | cut -d' ' -f1)
git -C "$root/borrowed" add native-wide-fixture.bin
commit() { git -C "$root/borrowed" -c commit.gpgSign=false -c user.name=Fixture -c user.email=fixture@example.test commit -qm "$1"; }
commit 'Retain one large clone-local Blob'
wide=$(git -C "$root/borrowed" rev-parse HEAD)
git -C "$root/borrowed" rm -q native-wide-fixture.bin
commit 'Remove the wide Blob from the tip'
tip=$(git -C "$root/borrowed" rev-parse HEAD)
printf '%s/no-automatic-store\n' "$root" >"$root/borrowed/.git/objects/info/alternates"
args=(git import-borrowed "$root/borrowed" --from-commit "$tip" --donor "$root/donor" --checkout --primary-copy-budget 1048576)
if "$bin" --json "${args[@]}" --large-blob-budget "$((bytes-1))" --into "$root/refused" >"$root/refusal" 2>&1; then exit 1; fi
test ! -e "$root/refused"
"$bin" --json "${args[@]}" --large-blob-budget "$bytes" --into "$root/native" >"$root/result.json"
mv "$root/borrowed" "$root/borrowed-offline"
mv "$root/donor" "$root/donor-offline"
test ! -e "$root/native/native-wide-fixture.bin"
history=$("$bin" --json --at "$root/native" git map "$wide"|jq -er .native)
"$bin" --at "$root/native" materialize "commit:$history" --path native-wide-fixture.bin --into "$root/recovered" >/dev/null
test "$(stat -c %s "$root/recovered/native-wide-fixture.bin")" -eq "$bytes"
test "$(sha256sum "$root/recovered/native-wide-fixture.bin"|cut -d' ' -f1)" = "$digest"
"$bin" --at "$root/native" git export --packed --large-blob-budget "$bytes" --into "$root/reverse" >/dev/null
git -C "$root/reverse" fsck --strict --no-dangling >/dev/null
test "$(git -C "$root/reverse" rev-parse refs/heads/main)" = "$tip"
jq -ec --arg git "$pin" --arg history "$wide" --arg tip "$tip" --arg digest "$digest" --argjson bytes "$bytes" '.borrowed_git_import as $r | {base:$git,history_git_commit:$history,exact_git_tip:$tip,primary_copy_bytes:$r.primary_bytes,
  donor_recovered_objects:$r.translated.locally_recovered_objects,logical_wide_bytes:$bytes,sha256:$digest,
  exact_historical_blob:true,sources_offline:true,opted_in_exact_large_budget:true,one_byte_below_left_no_output:true,
  independent_reverse_strict_fsck:true}' "$root/result.json"
