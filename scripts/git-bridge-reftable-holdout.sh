#!/usr/bin/env bash
# Local-only pinned reftable bridge across a real remote-ref advance.
set -euo pipefail
test "$#" -eq 4 || { echo 'Usage: git-bridge-reftable-holdout.sh RAVEL GIT_SOURCE PIN SCRATCH' >&2; exit 2; }
bin=$(realpath "$1")
original=$(realpath "$2")
tip=$(git -C "$original" rev-parse --verify "$3^{commit}")
base=$(git -C "$original" rev-parse "$tip^")
algorithm=$(git -C "$original" rev-parse --show-object-format)
root=$(mktemp -d "$(realpath "$4")/ravel-reftable-bridge.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
git init -q --bare --ref-format=reftable --object-format="$algorithm" --initial-branch=trunk "$root/sender.git"
git -C "$root/sender.git" fetch -q --no-tags "$original" "$tip:refs/heads/child"
git -C "$root/sender.git" update-ref refs/heads/trunk "$base"
mkdir "$root/native"
r() { "$bin" --json --at "$root/native" "$@"; }
r init >/dev/null
printf 'uncommitted native work remains independent\n' >"$root/native/local.txt"
bridge() {
    local expected=$1; shift
    r git bridge-fetch "$root/sender.git" --branch trunk --expect-git "$expected" \
        --into tracked --preserve-signed "$@"
}
inventory() { (cd "$root/sender.git"; find reftable -type f -print0 | sort -z | xargs -0 sha256sum); }
inventory >"$root/ref-before"
if bridge "$base" --plan >"$root/without-opt-in" 2>&1; then exit 1; fi
bridge "$base" --reftable --plan >"$root/preview.json"
bridge "$base" --reftable >"$root/initial.json"
native=$(jq -er .bridge.native_tip "$root/initial.json")
jq -e --arg id "$native" '.bridge.native_tip == $id and (.bridge.published | not)' "$root/preview.json" >/dev/null
inventory | cmp - "$root/ref-before"
git -C "$root/sender.git" update-ref refs/heads/trunk "$tip" "$base"
inventory >"$root/ref-advanced"
if bridge "$base" --reftable --expect-local "$native" >"$root/stale" 2>&1; then exit 1; fi
bridge "$tip" --reftable --expect-local "$native" --reuse-boundary >"$root/advanced.json"
jq -e --arg base "$base" --arg tip "$tip"     '.bridge.published and .bridge.git_tip == $tip and .bridge.reused_boundary.git_commit == $base' "$root/advanced.json" >/dev/null
inventory | cmp - "$root/ref-advanced"
grep -qx 'uncommitted native work remains independent' "$root/native/local.txt"
mv "$root/sender.git" "$root/sender-offline.git"
r verify --deep >/dev/null
git init -q --bare --ref-format=reftable --object-format="$algorithm" --initial-branch=target "$root/dest.git"
git -C "$root/dest.git" fetch -q --no-tags "$original" "$base:refs/heads/target"
git -C "$root/dest.git" update-ref refs/heads/untouched "$base"
native_tip=$(jq -er .bridge.native_tip "$root/advanced.json")
push() {
    r git bridge-push "$root/dest.git" --branch target --from branch:tracked --expect-native "$native_tip" \
        --expect-git "$base" "$@"
}
if push --plan >"$root/no-write-opt-in" 2>&1; then exit 1; fi
push --reftable --plan >"$root/outbound-plan.json"
test "$(git -C "$root/dest.git" rev-parse HEAD)" = "$base"
push --reftable >"$root/outbound.json"
test "$(git -C "$root/dest.git" rev-parse HEAD)" = "$tip"
test "$(git -C "$root/dest.git" rev-parse refs/heads/untouched)" = "$base"
git -C "$root/dest.git" fsck --strict >"$root/dest-fsck" 2>&1
git -C "$root/dest.git" refs verify --strict >/dev/null
if push --reftable >"$root/outbound-stale" 2>&1; then exit 1; fi
r git export --from branch:tracked --algorithm "$algorithm" --packed --reftable --into "$root/result.git" >/dev/null
test "$(git -C "$root/result.git" rev-parse HEAD)" = "$tip"
git -C "$root/result.git" fsck --strict >"$root/fsck" 2>&1
git -C "$root/result.git" refs verify --strict >/dev/null
jq -cn --arg algo "$algorithm" --arg tip "$tip" --arg base "$base"     --slurpfile start "$root/initial.json" --slurpfile end "$root/advanced.json" --slurpfile outbound "$root/outbound.json"     '{algorithm:$algo,expected_git_tip:$tip,previous_exact_git_tip:$base,
      initial:$start[0].bridge, advance:$end[0].bridge,ref_files_unchanged:true,
      stale_and_missing_opt_in_refused:true,offline_exact_reftable_and_fsck:true,outbound:$outbound[0].bridge,other_ref_unchanged:true}'
