#!/usr/bin/env bash
# Fast-forward a native tracking ref from an actual attached Git worktree.
set -euo pipefail
if [[ $# != 4 ]]; then
    echo 'Usage: git-linked-bridge-holdout.sh RAVEL LOCAL_GIT REVISION SCRATCH' >&2
    exit 2
fi
export GIT_OPTIONAL_LOCKS=0
binary=$(realpath "$1")
source=$(realpath "$2")
original=$(git -C "$source" rev-parse "$3^{commit}")
d=$(mktemp -d "$(realpath "$4")/ravel-linked-bridge.XXXXXX")
trap 'rm -rf -- "$d"' EXIT
format=$(git -C "$source" rev-parse --show-object-format)
git clone -q --no-hardlinks --no-checkout "$source" "$d/common"
ref_args=()
init_args=()
if [[ "${RAVEL_LINKED_REFTABLE:-0}" == 1 ]]; then
    git -C "$d/common" refs migrate --ref-format=reftable --no-reflog
    ref_args=(--reftable)
    init_args=(--ref-format=reftable)
fi
git -C "$d/common" worktree add -q -b linked-review "$d/linked" "$original"
mkdir "$d/native"
"$binary" --at "$d/native" init >/dev/null
bridge=(git bridge-fetch "$d/linked" --linked-common "$d/common" --branch linked-review --into incoming --preserve-signed "${ref_args[@]}")
"$binary" --at "$d/native" --json "${bridge[@]}" --expect-git "$original" >"$d/base.json"
base=$(jq -er '.bridge.native_tip' "$d/base.json")
printf 'committed linked worktree output\n' >"$d/linked/bridge-qualification.txt"
git -C "$d/linked" add bridge-qualification.txt
git -C "$d/linked" -c user.name=Fixture -c user.email=fixture@example.test commit -qm 'Linked worktree holdout successor'
tip=$(git -C "$d/linked" rev-parse HEAD)
printf 'uncommitted linked worktree output\n' >"$d/linked/bridge-qualification.txt"
git -C "$d/linked" status --porcelain=v1 >"$d/source-before"
sha256sum "$d/linked/.git" "$d/common/.git/worktrees/linked/"{HEAD,index,commondir,gitdir} >"$d/control-before"
if [[ ${#ref_args[@]} -gt 0 ]]; then
    find "$d/common/.git/reftable" "$d/common/.git/worktrees/linked/reftable" -type f -print0 \
        | sort -z | xargs -0 sha256sum >>"$d/control-before"
fi
"$binary" --at "$d/native" --json "${bridge[@]}" --expect-git "$tip" --expect-local "$base" --reuse-boundary >"$d/updated.json"
jq -e --arg base "$original" '.bridge.published and .bridge.reused_boundary.git_commit == $base' "$d/updated.json" >/dev/null
sha256sum --check --status "$d/control-before"
git -C "$d/linked" status --porcelain=v1 | cmp "$d/source-before" -
test "$(git -C "$d/linked" rev-parse HEAD)" = "$tip"
"$binary" --at "$d/native" verify --deep >/dev/null
git init -q --bare --object-format="$format" "${init_args[@]}" "$d/returned.git"
native_tip=$(jq -er '.bridge.native_tip' "$d/updated.json")
"$binary" --at "$d/native" --json git bridge-push "$d/returned.git" --branch review --from incoming \
    --expect-native "$native_tip" --expect-absent --packed "${ref_args[@]}" >"$d/returned.json"
test "$(git -C "$d/returned.git" rev-parse refs/heads/review)" = "$tip"
git -C "$d/returned.git" fsck --strict --no-dangling >&2
if [[ ${#ref_args[@]} -gt 0 ]]; then
    git -C "$d/common" refs verify --strict
    git -C "$d/returned.git" refs verify --strict
fi
git -C "$d/returned.git" show review:bridge-qualification.txt | grep -q '^committed linked worktree output$'
jq -n --arg git_ref_storage "$(git -C "$d/returned.git" rev-parse --show-ref-format)" --slurpfile base "$d/base.json" --slurpfile advance "$d/updated.json" --slurpfile out "$d/returned.json" \
  '{initial:$base[0].bridge,advanced:$advance[0].bridge,returned:$out[0].bridge,
    git_ref_storage:$git_ref_storage,strict_fsck:true,linked_control_unchanged:true,dirty_source_not_exported:true}'
