#!/usr/bin/env bash
# Keep the borrowed local Git history and payload inert; write only fixture repositories.
set -euo pipefail
test "$#" -eq 5 || { echo 'Usage: git-bridge-inbound-large-holdout.sh RAVEL GIT_SOURCE PIN PAYLOAD SCRATCH' >&2; exit 2; }
bin=$(realpath "$1")
original=$(realpath "$2")
source_pin=$(git -C "$original" rev-parse --verify "$3^{commit}")
body=$(realpath "$4")
root=$(mktemp -d "$(realpath "$5")/ravel-bridge-inbound.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
size=$(stat -c %s "$body")
(( size > 67108864 ))
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
export GIT_AUTHOR_NAME=Fixture GIT_COMMITTER_NAME=Fixture
export GIT_AUTHOR_EMAIL=fixture@example.test GIT_COMMITTER_EMAIL=fixture@example.test
export GIT_AUTHOR_DATE='1760000100 +0000' GIT_COMMITTER_DATE='1760000100 +0000'
alg=$(git -C "$original" rev-parse --show-object-format)
git init -q --initial-branch=inbound --object-format="$alg" "$root/sender"
git -C "$root/sender" fetch --quiet --no-tags "$original" "$source_pin"
git -C "$root/sender" reset --hard -q "$source_pin"
cp "$body" "$root/sender/opaque-wide-input.bin"
git -C "$root/sender" add opaque-wide-input.bin
git -C "$root/sender" -c commit.gpgSign=false commit -qm 'Retain validated large binary bytes'
first=$(git -C "$root/sender" rev-parse HEAD)
mkdir "$root/receiver"
r() { "$bin" --json --at "$root/receiver" "$@"; }
r init >/dev/null
printf 'local bytes\n' >"$root/receiver/local-note"
bridge() {
    local tip=$1; shift
    r git bridge-fetch "$root/sender" --branch inbound --expect-git "$tip" \
        --into tracking --preserve-signed "$@"
}
if bridge "$first" --large-blob-budget "$((size - 1))" >"$root/denied-initial" 2>&1; then exit 1; fi
grep -qi budget "$root/denied-initial"
if bridge "$first" --large-blob-budget "$size" --decoded-byte-budget "$((size - 1))"     >"$root/denied-decoded" 2>&1; then exit 1; fi
grep -qi 'decoded input budget' "$root/denied-decoded"
bridge "$first" --large-blob-budget "$size" --plan >"$root/plan.json"
jq -e '.bridge.published == false' "$root/plan.json" >/dev/null
bridge "$first" --large-blob-budget "$size" --decoded-byte-budget "$((512 << 20))" >"$root/initial.json"
native=$(jq -er '.bridge.native_tip' "$root/initial.json")
jq -e --arg id "$native" '.bridge.native_tip == $id' "$root/plan.json" >/dev/null
git -C "$root/sender" rm -q opaque-wide-input.bin
git -C "$root/sender" -c commit.gpgSign=false commit -qm 'Keep the old binary in history only'
second=$(git -C "$root/sender" rev-parse HEAD)
if bridge "$second" --expect-local "$native" --reuse-boundary --large-blob-budget "$((size - 1))" \
    >"$root/denied-boundary" 2>&1; then exit 1; fi
grep -q 'verified Git bridge closure' "$root/denied-boundary"
test "$(r show branch:tracking | jq -er .id)" = "$native"
bridge "$second" --expect-local "$native" --reuse-boundary --large-blob-budget "$size" >"$root/advanced.json"
jq -e --arg old "$first" --arg new "$second" '
    .bridge.published and .bridge.reused_boundary.git_commit == $old and .bridge.git_tip == $new
' "$root/advanced.json" >/dev/null
mv "$root/sender" "$root/sender-offline"
r verify --deep >"$root/verify.json"
r materialize "$native" --path opaque-wide-input.bin --into "$root/old-input" >/dev/null
cmp "$body" "$root/old-input/opaque-wide-input.bin"
grep -qx 'local bytes' "$root/receiver/local-note"
jq -cn --arg algorithm "$alg" --arg source "$source_pin" --arg sha "$(sha256sum "$body" | cut -d' ' -f1)" \
    --argjson bytes "$size" --slurpfile first "$root/initial.json" --slurpfile last "$root/advanced.json" \
    '{algorithm:$algorithm,source_pin:$source,retained_body_sha256:$sha,retained_body_bytes:$bytes,
      initial:$first[0].bridge,advance:$last[0].bridge,under_budget_and_boundary_refused:true,independent_decoded_budget_refused:true,
      ordinary_worktree_untouched:true,sender_offline_exact_historical_bytes:true}'
