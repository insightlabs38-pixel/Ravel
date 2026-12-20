#!/usr/bin/env bash
# One published native Project, two unrelated Git LFS owners, one offline payload store.
set -euo pipefail
test "$#" -eq 3 || { echo 'Usage: git-lfs-project-holdout.sh RAVEL REAL_BINARY SCRATCH' >&2; exit 2; }
ravel=$(realpath "$1")
asset=$(realpath "$2")
root=$(mktemp -d "$(realpath "$3")/ravel-project-lfs.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
export GIT_AUTHOR_NAME=Fixture GIT_AUTHOR_EMAIL=fixture@example.test
export GIT_COMMITTER_NAME="$GIT_AUTHOR_NAME" GIT_COMMITTER_EMAIL="$GIT_AUTHOR_EMAIL"
mkdir "$root/project"
p() { "$ravel" --json --at "$root/project" project "$@"; }
p init offline-lfs >/dev/null
for row in engine companion omitted; do
  git init -q --initial-branch=main "$root/git-$row"
  git -C "$root/git-$row" config lfs.storage "$root/shared-lfs"
  git -C "$root/git-$row" lfs install --local --skip-smudge >/dev/null
  git -C "$root/git-$row" lfs track '*.bin' >/dev/null
  mkdir "$root/git-$row/data"
  if [[ "$row" == engine ]]; then cp -- "$asset" "$root/git-$row/data/release.bin"
  else printf '%s independent corpus\n' "$row" >"$root/git-$row/data/release.bin"; fi
  printf 'unselected regular content\n' >"$root/git-$row/data/ordinary"
  git -C "$root/git-$row" add .gitattributes data
  git -C "$root/git-$row" commit -qm "Frozen local $row history"
  git -C "$root/git-$row" rev-parse HEAD >"$root/$row.pin"
  git -C "$root/git-$row" show HEAD:data/release.bin >"$root/$row.pointer"
  git lfs pointer --check --strict --file="$root/$row.pointer"
  "$ravel" git import "$root/git-$row" --checkout --into "$root/$row" >/dev/null
  p component add "$row" --repo "$root/$row" --mount "parts/$row" >/dev/null
done
snapshot=$(p snapshot create | jq -er .snapshot.id)
p workspace create frozen --from main >/dev/null
logical=$(( $(wc -c < "$asset") + $(wc -c < "$root/git-companion/data/release.bin") ))
mv "$root/omitted" "$root/native-omitted-offline"
for row in engine companion omitted; do mv "$root/git-$row" "$root/git-$row-offline"; done
exporter() {
  p workspace materialize-lfs frozen --store "$root/shared-lfs/objects" \
    --select parts/companion/data/release.bin --select parts/engine/data/release.bin \
    --byte-budget "$1" --into "$2"
}
if exporter "$((logical - 1))" "$root/refused" >/dev/null 2>&1; then exit 1; fi
test ! -e "$root/refused"
hash=$(sed -n 's/^oid sha256://p' "$root/companion.pointer")
payload="$root/shared-lfs/objects/${hash:0:2}/${hash:2:2}/$hash"
mv "$payload" "$payload.good"
dd if=/dev/zero of="$payload" bs=1 count="$(wc -c <"$payload.good")" status=none
if exporter "$logical" "$root/retry" >/dev/null 2>&1; then exit 1; fi
test ! -e "$root/retry"
mv -f "$payload.good" "$payload"
exporter "$logical" "$root/retry" >"$root/receipt"
for row in engine companion; do
  cmp "$root/git-$row-offline/data/release.bin" "$root/retry/parts/$row/data/release.bin"
  cmp "$root/$row.pointer" "$root/$row/data/release.bin"
  test ! -e "$root/retry/parts/$row/data/ordinary"
done
test ! -e "$root/retry/parts/omitted"
mv "$root/shared-lfs" "$root/donor-offline"
for row in engine companion; do
  "$ravel" --at "$root/$row" git export --into "$root/export-$row" >/dev/null
  test "$(git -C "$root/export-$row" rev-parse HEAD)" = "$(cat "$root/$row.pin")"
  git -C "$root/export-$row" fsck --full --strict >/dev/null
done
jq -ec --arg snapshot "$snapshot" --argjson bytes "$logical" '
 .project_lfs_export | select(.export.snapshot==$snapshot and .payload_bytes==$bytes)
 | {snapshot:.export.snapshot, payload_bytes, selected_owners:(.export.components|length),
    unselected_owner_offline:true, original_git_owners_offline:true,
    under_budget_rejected:true, exact_retry_after_corrupt_donor:true, exact_reverse_git:true}' "$root/receipt"
