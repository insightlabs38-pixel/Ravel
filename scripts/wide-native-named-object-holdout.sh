#!/usr/bin/env bash
# Existing exact native fixture with more than one million reachable Blobs.
set -euo pipefail
test "$#" -eq 4 || { echo 'Usage: wide-native-named-object-holdout.sh RAVEL NATIVE SCRATCH OBJECT_BUDGET' >&2; exit 2; }
bin=$(realpath "$1")
fixture=$(realpath "$2")
root=$(mktemp -d "$(realpath "$3")/ravel-native-object-width.XXXXXX")
budget=$4
trap 'rm -rf -- "$root"' EXIT
cp -a --reflink=auto "$fixture" "$root/source"
r() { local at=$1; shift; "$bin" --json --at "$root/$at" "$@"; }
tip=$(r source show @ | jq -er .id)
r source bundle write-refs --compact --object-budget "$budget" --into "$root/complete.ravel" >"$root/written"
mv "$root/source" "$root/independent-sender-offline"
if r . bundle restore-refs "$root/complete.ravel" --packed --into "$root/default-refused" >"$root/deny" 2>"$root/why"; then exit 1; fi
grep -q 'object count' "$root/why"
test ! -e "$root/default-refused"
r . bundle restore-refs "$root/complete.ravel" --packed --object-budget "$budget" --into "$root/restored" >"$root/receipt"
test "$(r restored show @ | jq -er .id)" = "$tip"
r restored verify --deep --object-budget "$budget" >"$root/verification"
jq -ecn --arg tip "$tip" --argjson archive_bytes "$(wc -c <"$root/complete.ravel")" \
  --slurpfile received "$root/receipt" --slurpfile verified "$root/verification" '
 $received[0] as $r | $verified[0].verification.objects as $o
 | select($r.archive.objects==([$o[]]|add) and $o.blobs>1000000 and
          $r.pack.entries+([$r.additional_packs[].entries]|add)==$o.blobs and
          $r.archive.active_branch=="main" and $r.archive.default_branch=="main")
 | {exact_active_commit:$tip,archive_bytes:$archive_bytes,recovered_objects:$o,
    pack_rows:([$r.pack.entries,$r.additional_packs[].entries]),
    default_refused_before_publication:true,original_native_sender_offline:true}'
