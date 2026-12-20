#!/usr/bin/env bash
# Exact shared-clone migration from separately incomplete local stores.
set -euo pipefail
ravel=$(realpath "${1:?ravel}")
fixture=$(realpath "${2:?local QOI Git source}")
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
root=$(mktemp -d "$PWD/.ravel-multiple-donor.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
upstream=$(git -C "$fixture" rev-parse HEAD)
algo=$(git -C "$fixture" rev-parse --show-object-format)
git clone -q --shared "$fixture" "$root/shared"
git -C "$root/shared" switch -qc local "$upstream"
printf 'Local work retained independently from the QOI history.\n' > "$root/shared/ravel-local-proof"
git -C "$root/shared" add ravel-local-proof
git -C "$root/shared" -c user.name=Fixture -c user.email=fixture@example.test -c commit.gpgsign=false commit -qm "local successor"
tip=$(git -C "$root/shared" rev-parse HEAD)
blob=$(git -C "$fixture" rev-parse "$upstream:qoi.h")
printf '%s\n' "$root/nonexistent-original" > "$root/shared/.git/objects/info/alternates"
for store in history body; do
  git init -q --bare --object-format="$algo" "$root/$store"
done
git -C "$fixture" rev-list --objects "$upstream" | awk -v excluded="$blob" '$1 != excluded {print $1}' |
  git -C "$fixture" pack-objects --no-reuse-delta "$root/history/objects/pack/pack" > "$root/history-pack"
git -C "$fixture" cat-file blob "$blob" |
  git -C "$root/body" hash-object -w --stdin > "$root/body-oid"
test "$(cat "$root/body-oid")" = "$blob"
for store in history body; do
  if "$ravel" --json git import-borrowed "$root/shared" --from-commit "$tip" --donor "$root/$store" --into "$root/refused" >"$root/$store.error" 2>&1; then
    echo "unexpected success with $store alone" >&2; exit 1
  fi
  test ! -e "$root/refused"
done
"$ravel" --json git import-borrowed "$root/shared" --from-commit "$tip" --donor "$root/history" --donor "$root/body" --checkout --into "$root/native" > "$root/import.json"
mkdir "$root/scratch"
"$ravel" --json git check "$root/shared" --from-commit "$tip" --borrowed-donor "$root/body" --borrowed-donor "$root/history" --packed --preserve-signed --preserve-encoding --preserve-gitlinks --scratch "$root/scratch" >"$root/rehearsal.json"
test -z "$(ls -A "$root/scratch")"
jq -e --arg tip "$tip" '.check.exact_ref_roundtrip and .check.exact_input_commit==$tip' "$root/rehearsal.json" >/dev/null
test "$(cat "$root/shared/.git/objects/info/alternates")" = "$root/nonexistent-original"
for store in shared history body; do mv "$root/$store" "$root/$store.offline"; done
test "$(git -C "$fixture" show "$upstream:qoi.h" | sha256sum)" = "$(sha256sum <"$root/native/qoi.h")"
"$ravel" --json --at "$root/native" git export --packed --algorithm "$algo" --into "$root/restored" >"$root/back.json"
test "$(git -C "$root/restored" rev-parse refs/heads/main)" = "$tip"
git -C "$root/restored" fsck --strict >/dev/null
jq -ec --arg upstream "$upstream" --arg blob "$blob" '
  .borrowed_git_import as $m |
  {real_qoi_upstream:$upstream,history_blob_in_second_donor:$blob,exact_commit:$m.exact_git_commit,
   primary_copy_bytes:$m.primary_bytes,recovered_objects:$m.translated.locally_recovered_objects,
   each_donor_alone_refused:true,rehearsal_reverse_order_matches:true,git_strict_fsck:true,all_import_stores_offline:true}' "$root/import.json"
