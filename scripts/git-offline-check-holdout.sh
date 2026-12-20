#!/usr/bin/env bash
# Run the disposable packed gate on pinned real shallow/partial and reftable histories.
set -euo pipefail
test "$#" -eq 3 || { echo 'Usage: git-offline-check-holdout.sh RAVEL COMPLETE_GIT SOURCE_SCRATCH' >&2; exit 2; }
ravel=$(realpath "$1")
source=$(realpath "$2")
root=$(mktemp -d "$(realpath "$3")/ravel-offline-check.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
mkdir "$root/check"
git clone -q --no-local --bare "$source" "$root/origin"
git -C "$root/origin" config uploadpack.allowFilter true
pin=$(git -C "$root/origin" rev-parse HEAD)
git -C "$root/origin" branch holdout "$pin"
git -C "$root/origin" \
    -c user.name=Fixture -c user.email=fixture@example.test \
    tag -a ravel-holdout-review "$pin" -m 'Reviewed exact offline-recovery roots'
git clone -q --no-local --no-checkout --depth 12 --filter=blob:none \
    --branch holdout "$root/origin" "$root/partial"
mv "$root/origin" "$root/donor"
test -s "$root/partial/.git/shallow"
r() { "$ravel" --json --at "$root" "$@"; }
r git capture-ref-set "$root/partial" --head holdout --tag ravel-holdout-review >"$root/refs"
test "$(jq -er '.branches[0].oid' "$root/refs")" = "$pin"
parent=$(GIT_NO_LAZY_FETCH=1 git -C "$root/partial" rev-parse "$pin^")
git -C "$root/partial" update-ref refs/heads/holdout "$parent" "$pin"
if r git check "$root/partial" --ref-set "$root/refs" --packed \
    --scratch "$root/check" >"$root/refused" 2>"$root/why"; then exit 1; fi
grep -q 'no promisor remote' "$root/why"
test -z "$(ls -A "$root/check")"
r git check "$root/partial" --ref-set "$root/refs" --packed --preserve-signed \
    --preserve-gitlinks --scratch "$root/check" --missing-from "$root/donor" >"$root/checked"
test "$(git -C "$root/partial" rev-parse HEAD)" = "$parent"
test -s "$root/partial/.git/shallow"
test ! -e "$root/origin"
test -z "$(ls -A "$root/check")"
git -C "$root/donor" refs migrate --ref-format=reftable --no-reflog
git -C "$root/donor" show-ref >"$root/before"
r git check "$root/donor" --reftable --packed --preserve-signed --preserve-gitlinks \
    --ref-budget 10000 --scratch "$root/check" >"$root/table"
git -C "$root/donor" show-ref >"$root/after"
cmp "$root/before" "$root/after"
test -z "$(ls -A "$root/check")"
jq -ecn --slurpfile pins "$root/refs" --slurpfile partial "$root/checked" \
    --slurpfile table "$root/table" --arg moved_to "$parent" '
    select($partial[0].check.exact_ref_roundtrip and
           ($partial[0].check.selection.locally_recovered_objects > 0) and
           $table[0].check.exact_ref_roundtrip)
    | {captured_refs:$pins[0],partial:$partial[0].check,reftable:$table[0].check,
       live_branch_moved_to:$moved_to,
       original_configured_origin_offline:true,
       missing_donor_refused:true,scratch_empty_after_all_attempts:true}'
