#!/usr/bin/env bash
# Actual Git --shared object borrowing, with unique local commits and no followed hint.
set -euo pipefail
test "$#" -eq 4 || { echo "Usage: $0 RAVEL QOI_GIT GIT_PIN SCRATCH" >&2; exit 2; }
bin=$(realpath "$1"); repo=$(realpath "$2"); ancestor=$(git -C "$repo" rev-parse --verify "$3^{commit}")
root=$(mktemp -d "$(realpath "$4")/ravel-borrowed.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
git clone --quiet --no-hardlinks "$repo" "$root/donor"
git clone --quiet --shared "$root/donor" "$root/borrowed"
git -C "$root/borrowed" checkout -q --detach "$ancestor"
commit() {
    git -C "$root/borrowed" add "$1"
    git -C "$root/borrowed" -c commit.gpgSign=false -c user.name=Fixture -c user.email=fixture@example.test commit -qm "$2"
}
printf 'This file belongs to the borrowed clone.\n' >"$root/borrowed/unique-local"
commit unique-local "Borrowed clone's independently saved edit"
expected=$(git -C "$root/borrowed" rev-parse HEAD)
mkdir "$root/gold"
git -C "$root/borrowed" archive "$expected" | tar -xf - -C "$root/gold"
printf 'Not part of the reviewed Commit.\n' >"$root/borrowed/future"
commit future "Newer work must not implicitly select itself"
printf '%s/nonexistent-automatic-donor\n' "$root" >"$root/borrowed/.git/objects/info/alternates"
cp "$root/borrowed/.git/objects/info/alternates" "$root/marker"
import() { "$bin" --json git import-borrowed "$root/borrowed" --from-commit "$expected" --donor "$root/donor" --checkout "$@"; }
if import --primary-copy-budget 1 --into "$root/refused" >"$root/refused.log" 2>&1; then exit 1; fi
test ! -e "$root/refused"
import --primary-copy-budget 1048576 --into "$root/native" >"$root/result.json"
exact_bytes=$(jq -er '.borrowed_git_import.primary_bytes' "$root/result.json")
import --primary-copy-budget "$exact_bytes" --into "$root/exact" >"$root/exact.json"
cmp "$root/result.json" "$root/exact.json"
if import --primary-copy-budget "$((exact_bytes-1))" --into "$root/refused-exact" >"$root/refused-exact.log" 2>&1; then exit 1; fi
test ! -e "$root/refused-exact"

mkdir "$root/rehearsal"
"$bin" --json git check "$root/borrowed" --from-commit "$expected" --borrowed-donor "$root/donor" \
  --scratch "$root/rehearsal" --packed --preserve-signed --preserve-encoding --primary-copy-budget "$exact_bytes" >"$root/check.json"
jq -e --arg exact "$expected" --argjson bytes "$exact_bytes" \
  '.check.exact_input_commit==$exact and .check.exact_ref_roundtrip and .check.borrowed_primary_copy_bytes==$bytes' "$root/check.json" >/dev/null
test -z "$(ls -A "$root/rehearsal")"
cmp "$root/borrowed/.git/objects/info/alternates" "$root/marker"
mv "$root/donor" "$root/original-donor-offline"
mv "$root/borrowed" "$root/original-borrowed-offline"
"$bin" --at "$root/native" materialize @ --into "$root/view" >/dev/null
diff -qr --no-dereference "$root/gold" "$root/view"
test ! -e "$root/view/future"
"$bin" --at "$root/native" git export --packed --into "$root/roundtrip" >/dev/null
git -C "$root/roundtrip" fsck --strict --no-dangling >/dev/null
test "$(git -C "$root/roundtrip" rev-parse refs/heads/main)" = "$expected"
jq -ec --arg git "$ancestor" --arg local "$expected" '
    .borrowed_git_import as $p |
    select($p.translated.locally_recovered_objects>0 and $p.primary_bytes<1048576) |
    {real_qoi_git_base:$git,exact_borrowed_commit:$local,primary_copy_bytes:$p.primary_bytes,
     primary_copy_files:$p.primary_files,donor_recovered_objects:$p.translated.locally_recovered_objects,
     exact_output_and_git_refs:true,sources_offline:true,alternate_hint_ignored_and_unchanged:true,
     newer_head_not_selected:true,exact_budget_accepted_and_one_byte_less_refused:true,packed_rehearsal_kept_no_destination:true}' "$root/result.json"
