#!/usr/bin/env bash
# Reviewed refs from a real shared QOI clone, with moving Git names.
set -euo pipefail
ravel=$(realpath "${1:?ravel binary}")
qoi=$(realpath "${2:?local QOI Git repository}")
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
root=$(mktemp -d "$PWD/.ravel-refset-qoi.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
base=$(git -C "$qoi" rev-parse HEAD)
format=$(git -C "$qoi" rev-parse --show-object-format)
git clone -q --shared "$qoi" "$root/source"
source="$root/source"
git -C "$source" switch -qc reviewed "$base"
printf 'Pin this independent local QOI revision.\n' > "$source/ravel-reviewed"
git -C "$source" add ravel-reviewed
git -C "$source" -c user.name=Fixture -c user.email=fixture@example.test -c commit.gpgsign=false commit -qm "reviewed QOI update"
reviewed=$(git -C "$source" rev-parse HEAD)
git -C "$source" -c user.name=Fixture -c user.email=fixture@example.test     -c tag.gpgSign=false tag -am "Pinned QOI ancestry" keep "$base"
keep=$(git -C "$source" rev-parse refs/tags/keep)
jq -n --arg format "$format" --arg reviewed "$reviewed" --arg base "$base" --arg keep "$keep" '{
  schema:1,algorithm:$format,head:"reviewed",branches:[{name:"reviewed",oid:$reviewed},{name:"base",oid:$base}],
  tags:[{name:"keep",oid:$keep}]}' > "$root/refs.json"
git -C "$source" update-ref refs/heads/reviewed "$base"
git -C "$source" update-ref refs/tags/keep "$reviewed"
printf 'implicit-source-not-approved\n' > "$source/.git/objects/info/alternates"
"$ravel" --json git import-borrowed "$source" --ref-set "$root/refs.json" --donor "$qoi"   --ref-budget 3 --checkout --into "$root/recovered" > "$root/import.json"
test -f "$root/recovered/ravel-reviewed"
mkdir "$root/scratch"
"$ravel" --json git check "$source" --ref-set "$root/refs.json" --borrowed-donor "$qoi"   --preserve-signed --preserve-encoding --packed --scratch "$root/scratch" > "$root/check.json"
jq -e '.check.exact_ref_roundtrip and .check.selection.branches==2 and .check.selection.tags==1' "$root/check.json" >/dev/null
test -z "$(ls -A "$root/scratch")"
test "$(cat "$source/.git/objects/info/alternates")" = "implicit-source-not-approved"
mv "$source" "$root/source.offline"
"$ravel" --json --at "$root/recovered" git export --packed --algorithm "$format" --into "$root/exported" > "$root/export.json"
test "$(git -C "$root/exported" symbolic-ref HEAD)" = refs/heads/reviewed
test "$(git -C "$root/exported" rev-parse refs/heads/reviewed)" = "$reviewed"
test "$(git -C "$root/exported" rev-parse refs/heads/base)" = "$base"
test "$(git -C "$root/exported" rev-parse refs/tags/keep)" = "$keep"
test "$(git -C "$root/exported" for-each-ref --format='%(refname)' | wc -l)" -eq 3
git -C "$root/exported" fsck --strict >/dev/null
jq -ec --arg base "$base" --arg reviewed "$reviewed" --arg tag "$keep"   '{qoi_exact_base:$base,retained_reviewed_branch:$reviewed,exact_tag_object:$tag,
    primary_copy_bytes:.borrowed_git_import.primary_bytes,recovered_objects:.borrowed_git_import.translated.locally_recovered_objects,
    branch_count:2,tag_count:1,source_refs_moved:true,isolated_exact_rehearsal:true,packed_export_exact_refs_and_strict_fsck:true}' "$root/import.json"
