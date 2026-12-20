#!/usr/bin/env bash
# Existing local Git fixture stays untouched; receivers and source ref are disposable.
set -euo pipefail
test "$#" -eq 4 || { echo 'Usage: git-bridge-boundary-holdout.sh RAVEL GIT_REPOSITORY BEFORE AFTER' >&2; exit 2; }
bin=$(realpath "$1")
git_repo=$(realpath "$2")
before=$(git -C "$git_repo" rev-parse --verify "$3^{commit}")
after=$(git -C "$git_repo" rev-parse --verify "$4^{commit}")
test "$before" != "$after"; git -C "$git_repo" merge-base --is-ancestor "$before" "$after"
algorithm=$(git -C "$git_repo" rev-parse --show-object-format)
d=$(mktemp -d)
trap 'rm -rf -- "$d"' EXIT
git init --quiet --bare --object-format="$algorithm" --initial-branch=fixture "$d/source.git"
git -C "$d/source.git" fetch --quiet --no-tags "$git_repo" "$after:refs/heads/fixture"
bridge() {
    local into="$1"; local git_tip="$2"; shift 2
    "$bin" --json --at "$into" git bridge-fetch "$d/source.git" --branch fixture --into tracked --expect-git "$git_tip" "$@"
}
for pair in 1 2 3 4; do
    order=(full reuse)
    if (( pair % 2 == 0 )); then order=(reuse full); fi
    for mode in "${order[@]}"; do
        local="$d/$pair-$mode"; mkdir "$local"
        git -C "$d/source.git" update-ref refs/heads/fixture "$before"
        "$bin" --at "$local" init >/dev/null
        prior=$(bridge "$local" "$before" | python3 -c 'import json,sys;print(json.load(sys.stdin)["bridge"]["native_tip"])')
        git -C "$d/source.git" update-ref refs/heads/fixture "$after"
        args=()
        if [[ "$mode" == reuse ]]; then args+=(--reuse-boundary); fi
        TIMEFORMAT='%R'
        {
            time "$bin" --json --at "$local" git bridge-fetch "$d/source.git" \
                --branch fixture --into tracked --expect-git "$after" --expect-local "$prior" "${args[@]}" \
                >"$local/receipt" 2>"$local/error"
        } 2>"$local/time" || { cat "$local/error" >&2; exit 1; }
        "$bin" --at "$local" verify --deep >/dev/null
        python3 - "$local/receipt" "$local/time" "$pair" "$mode" "$before" "$after" >"$local/summary" <<'PY'
import json, sys
receipt, elapsed, pair, mode, before, after = sys.argv[1:]
with open(receipt, encoding="utf-8") as source:
    observed = json.load(source)["bridge"]
with open(elapsed, encoding="utf-8") as source:
    seconds = float(source.read())
assert observed["published"] and observed["git_tip"] == after
assert ("reused_boundary" in observed) == (mode == "reuse")
if mode == "reuse":
    assert observed["reused_boundary"]["git_commit"] == before
    assert observed["reused_boundary"]["translated_objects"] + 1 == observed["observed_objects"]
print(json.dumps({"pair": int(pair), "mode": mode, "elapsed_seconds": seconds,
                  "git_before":before, "git_after":after, **observed}, sort_keys=True))
PY
        if (( pair == 1 )); then
            "$bin" --at "$local" git export --from branch:tracked --algorithm "$algorithm" --into "$local/returned.git" >/dev/null
            test "$(git -C "$local/returned.git" rev-parse HEAD)" = "$after"
            git -C "$local/returned.git" fsck --strict >/dev/null
        fi
    done
    python3 - "$d/$pair-full/summary" "$d/$pair-reuse/summary" <<'PY'
import json, sys
with open(sys.argv[1], encoding="utf-8") as one, open(sys.argv[2], encoding="utf-8") as two:
    full,reuse = json.load(one),json.load(two)
assert full["native_tip"] == reuse["native_tip"]
assert full["previous"] == reuse["previous"]
assert reuse["observed_objects"] < full["observed_objects"]
for row in [full,reuse]:
    print(json.dumps(row,sort_keys=True))
PY
done
