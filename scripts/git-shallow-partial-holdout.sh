#!/usr/bin/env bash
# Rebuild an exact, real Git history from disjoint local fixture stores.
set -euo pipefail
[[ $# == 3 ]] || { echo 'Usage: git-shallow-partial-holdout.sh RAVEL GIT_REPOSITORY EXACT_REVISION' >&2; exit 2; }
ravel=$(realpath -- "$1")
input=$(realpath -- "$2")
revision=$(git -C "$input" rev-parse --verify "$3^{commit}")
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
algorithm=$(git -C "$input" rev-parse --show-object-format)
git init --bare --object-format="$algorithm" --initial-branch=fixture "$scratch/origin" >/dev/null
git -C "$scratch/origin" fetch --no-tags --quiet "$input" "$revision:refs/heads/fixture"
git -C "$scratch/origin" config uploadpack.allowFilter true
git -C "$scratch/origin" rev-list HEAD >"$scratch/before"
git -C "$scratch" clone --quiet --no-local --no-checkout --depth=4 --filter=blob:none "$scratch/origin" source
git -C "$scratch" clone --quiet --no-local --no-checkout --depth=4 "$scratch/origin" shallow-donor
visible=$(git -C "$scratch/source" rev-list --count HEAD)
[[ "$visible" -lt $(wc -l <"$scratch/before") ]]
git -C "$scratch/source" config --get remote.origin.promisor | grep -qx true
mv "$scratch/origin" "$scratch/older-donor"
while IFS= read -r boundary; do
    git -C "$scratch/older-donor" show -s --format=%P "$boundary"
done <"$scratch/source/.git/shallow" | tr ' ' '\n' | sed '/^$/d' | sort -u >"$scratch/ancestor-roots"
test -s "$scratch/ancestor-roots"
{
    printf 'delete refs/heads/fixture %s\n' "$revision"
    while IFS= read -r ancestor; do
        printf 'create refs/heads/ancestor-%s %s\n' "$ancestor" "$ancestor"
    done <"$scratch/ancestor-roots"
} | git -C "$scratch/older-donor" update-ref --stdin
git -C "$scratch/older-donor" symbolic-ref HEAD "refs/heads/ancestor-$(head -n1 "$scratch/ancestor-roots")"
git -C "$scratch/older-donor" reflog expire --expire=now --all
git -C "$scratch/older-donor" gc --prune=now
if git -C "$scratch/older-donor" cat-file -e "$revision"; then
    echo "Earlier donor still contains the selected tip" >&2
    exit 1
fi
roots=()
older=$(head -n1 "$scratch/ancestor-roots")
if [[ "${RAVEL_REF_SET:-0}" == 1 ]]; then
    python3 - "$algorithm" "$revision" "$older" >"$scratch/pins.json" <<'PYREFS'
import json,sys
algorithm, tip, older = sys.argv[1:]
print(json.dumps({"schema": 1, "algorithm": algorithm, "head": "fixture",
                  "branches": [{"name": "fixture", "oid": tip},
                               {"name": "review/baseline", "oid": older}]}))
PYREFS
    git -C "$scratch/source" update-ref -d refs/heads/fixture
    test -z "$(git -C "$scratch/source" for-each-ref refs/heads)"
    roots=(--ref-set "$scratch/pins.json")
fi
for donor in shallow-donor older-donor; do
    if "$ravel" git import "$scratch/source" --local-partial --preserve-signed "${roots[@]}" \
        --missing-from "$scratch/$donor" --into "$scratch/refused" >"$scratch/refused.log" 2>&1
    then
        echo "Import unexpectedly passed with only $donor" >&2
        exit 1
    fi
    test ! -e "$scratch/refused"
    grep -q "no promisor remote was queried" "$scratch/refused.log"
done
sha256sum "$scratch/source/.git/shallow" "$scratch/source/.git/config" >"$scratch/source.sha"
"$ravel" --json git import "$scratch/source" --local-partial --preserve-signed "${roots[@]}" \
    --missing-from "$scratch/shallow-donor" --missing-from "$scratch/older-donor" \
    --into "$scratch/native" >"$scratch/import.json"
"$ravel" --at "$scratch/native" verify --deep >/dev/null
"$ravel" --at "$scratch/native" git export --algorithm "$algorithm" --into "$scratch/returned.git" >/dev/null
git -C "$scratch/returned.git" rev-list HEAD >"$scratch/after"
cmp "$scratch/before" "$scratch/after"
test "$(git -C "$scratch/returned.git" rev-parse HEAD)" = "$revision"
if [[ "${RAVEL_REF_SET:-0}" == 1 ]]; then
    test "$(git -C "$scratch/returned.git" rev-parse refs/heads/review/baseline)" = "$older"
fi
git -C "$scratch/returned.git" fsck --strict >/dev/null
sha256sum --check --status "$scratch/source.sha"
python3 - "$scratch/import.json" "$revision" "$algorithm" "$(wc -l <"$scratch/before")" "$visible" "$(wc -l <"$scratch/source/.git/shallow")" "${RAVEL_REF_SET:-0}" <<'PY'
import json, sys
with open(sys.argv[1], encoding="utf-8") as f:
    report = json.load(f)["import"]
assert report["locally_recovered_objects"] > 0
print(json.dumps({"algorithm": sys.argv[3], "exact_tip": sys.argv[2], "commits": int(sys.argv[4]),
                  "source_depth": 4, "source_blobless": True, "offline_origin": True,
                  "source_visible_commits": int(sys.argv[5]), "shallow_boundary_commits": int(sys.argv[6]),
                  "individual_donors_refused": True, "git_fsck_strict": True,
                  "exact_ordered_history": True, "source_boundary_and_config_unchanged": True,
                  "explicit_ref_set": sys.argv[7] == "1", "restored_branches": report["branches"],
                  "locally_recovered_objects": report["locally_recovered_objects"],
                  "mapped_objects": report["mapped_objects"]}, sort_keys=True))
PY
