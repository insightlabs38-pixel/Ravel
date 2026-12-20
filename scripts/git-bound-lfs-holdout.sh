#!/usr/bin/env bash
# One 72 MiB standard LFS payload in an explicitly selected real Git donor.
set -euo pipefail
test "$#" -eq 4 || { echo "Usage: $0 RAVEL RIPGREP RIPGREP_PIN SCRATCH" >&2; exit 2; }
bin=$(realpath "$1"); real=$(realpath "$2"); pin=$(git -C "$real" rev-parse --verify "$3^{commit}")
root=$(mktemp -d "$(realpath "$4")/ravel-bound-lfs.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
git clone --quiet --no-hardlinks --no-checkout "$real" "$root/donor"
git -C "$root/donor" -c core.symlinks=false checkout -q --detach "$pin"
payload="$root/payload"
bytes=$((72 << 20))
truncate -s "$bytes" "$payload"
printf 'ravel fixture near here' | dd of="$payload" bs=1 seek=10737419 conv=notrunc status=none
printf 'ravel fixture at end' | dd of="$payload" bs=1 seek="$((bytes-32))" conv=notrunc status=none
oid=$(sha256sum "$payload" |cut -d' ' -f1)
store="$root/objects"
mkdir -p "$store/${oid:0:2}/${oid:2:2}" "$root/donor/review-lfs" "$root/super"
mv "$payload" "$store/${oid:0:2}/${oid:2:2}/$oid"
printf 'version https://git-lfs.github.com/spec/v1\noid sha256:%s\nsize %s\n' "$oid" "$bytes" >"$root/donor/review-lfs/hydrate"
cp "$root/donor/review-lfs/hydrate" "$root/donor/review-lfs/pointer"
git -C "$root/donor" add review-lfs
git -C "$root/donor" -c commit.gpgSign=false -c user.name=Fixture -c user.email=fixture@example.test commit -qm 'Add paired asset pointers for isolated holdout'
donor=$(git -C "$root/donor" rev-parse HEAD)
git -C "$root/super" init -q --object-format=sha1 --initial-branch=main
git -C "$root/super" update-index --add --cacheinfo "160000,$donor,tool"
git -C "$root/super" -c commit.gpgSign=false -c user.name=Fixture -c user.email=fixture@example.test commit -qm 'Pin the donor exactly'
"$bin" git import "$root/super" --preserve-gitlinks --into "$root/native" >/dev/null
mv "$root/super" "$root/offline-source"
args=(git materialize @ --bind "tool=$root/donor" --path tool/review-lfs --lfs "tool/review-lfs/hydrate=$store")
if "$bin" --at "$root/native" "${args[@]}" --lfs-byte-budget "$((bytes-1))" --into "$root/refused" >/dev/null 2>&1; then exit 1; fi
test ! -e "$root/refused"
"$bin" --json --at "$root/native" "${args[@]}" --lfs-byte-budget "$bytes" --into "$root/export" >"$root/result"
cmp "$root/export/tool/review-lfs/hydrate" "$store/${oid:0:2}/${oid:2:2}/$oid"
git -C "$root/donor" show "$donor:review-lfs/pointer" |cmp - "$root/export/tool/review-lfs/pointer"
test ! -e "$root/export/tool/crates"
jq -ec --arg real "$pin" --arg donor "$donor" --argjson bytes "$bytes" \
  'select(.materialized.lfs_payload_bytes==$bytes) | {real_ripgrep_base:$real,donor_commit:$donor,payload_bytes:$bytes,
   decoded_git_donor_bytes:.materialized.decoded_donor_bytes,exact_hydrated_bytes:true,identical_unselected_pointer_kept:true,
   source_superproject_offline:true,one_byte_under_left_no_output:true}' "$root/result"
