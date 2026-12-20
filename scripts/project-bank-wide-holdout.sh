#!/usr/bin/env bash
# Two actual source histories, independently versioned, with distinct large inert additions.
set -euo pipefail
test "$#" -eq 6 || { echo 'Usage: project-bank-wide-holdout.sh RAVEL GIT_A PIN_A GIT_B PIN_B SCRATCH' >&2; exit 2; }
bin=$(realpath "$1")
a=$(realpath "$2")
ap=$(git -C "$a" rev-parse --verify "$3^{commit}")
b=$(realpath "$4")
bp=$(git -C "$b" rev-parse --verify "$5^{commit}")
root=$(mktemp -d "$(realpath "$6")/ravel-wide-project.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
selected_bytes=${RAVEL_SELECTED_PACKED_BYTES:-}
if [[ -n "$selected_bytes" && ! "$selected_bytes" =~ ^[1-9][0-9]{0,9}$ ]]; then
    echo 'RAVEL_SELECTED_PACKED_BYTES must be a positive decimal fixture size.' >&2; exit 2
fi
r() { local location="$1"; shift; "$bin" --json --at "$root/$location" "$@"; }
j() { python3 -c 'import json,sys; x=json.load(sys.stdin)
for name in sys.argv[1].split("."): x=x[int(name)] if isinstance(x,list) else x[name]
print(x)' "$1"; }
reject() {
    local phase=$1; shift
    if "$@" >"$root/$phase.stdout" 2>"$root/$phase.stderr"; then
        echo "Unexpected $phase admission" >&2
        exit 1
    fi
    grep -q 'decoded byte budget' "$root/$phase.stderr"
}
mkdir "$root/project"
for component in app lib; do
    if [[ "$component" == app ]]; then repo=$a; pin=$ap; else repo=$b; pin=$bp; fi
    "$bin" git import "$repo" --from-commit "$pin" --preserve-signed --preserve-encoding         --preserve-gitlinks --compact-blobs --group-metadata --into "$root/$component" >"$root/$component.import"
done
r project project init wide-holdout >/dev/null
for component in app lib; do
    r project project component add "$component" --repo "$root/$component" --mount "$component" >/dev/null
done
project=$(r project project show | j project.id)
base=$(r project project snapshot create | j snapshot.id)
r project remote init "$root/remote" >/dev/null
r project remote project-push "$root/remote" --from "$base" >/dev/null
if [[ -z "$selected_bytes" ]]; then
    r project remote project-clone "$root/remote" --project "$project" --expect-snapshot "$base" --into "$root/peer" >/dev/null
fi
for component in app lib; do
    if [[ -n "$selected_bytes" && "$component" != app ]]; then continue; fi
    python3 - "$root/$component/ravel-wide-fixture.bin" "$component" "$selected_bytes" <<'PY'
import sys
from pathlib import Path
target = Path(sys.argv[1])
label = ("fixture-" + sys.argv[2]).encode()
with target.open("wb") as file:
    file.truncate(int(sys.argv[3]) if sys.argv[3] else (1 << 30) + (8 << 20))
    file.write(label)
    file.seek(-len(label), 2)
    file.write(label)
PY
    if [[ -n "$selected_bytes" ]]; then
        sha256sum "$root/$component/ravel-wide-fixture.bin" | cut -d' ' -f1 > "$root/selected.sha256"
    fi
    r "$component" add ravel-wide-fixture.bin >/dev/null
    r "$component" commit -m 'Independent wide fixture' --author-name Fixture --author-email fixture@example.test >/dev/null
    rm "$root/$component/ravel-wide-fixture.bin"
done
next=$(r project project snapshot create --expect "$base" --pin app=@ --pin lib=@ | j snapshot.id)
reject push r project remote project-push "$root/remote" --from "$next" --expect "$base" --byte-budget 1
before=$(r project remote project-describe "$root/remote" --project "$project" | j inventory.snapshot)
test "$before" = "$base"
cap=$(( (3 << 30) + ${selected_bytes:-0} ))
{ time r project remote project-push "$root/remote" --from "$next" --expect "$base" --byte-budget "$cap"; } >"$root/push.json"
for dir in app lib project; do mv "$root/$dir" "$root/$dir-offline"; done
if [[ -n "$selected_bytes" ]]; then
    command=("$bin" --json remote project-clone-component "$root/remote" --project "$project"
        --component app --expect-snapshot "$next" --packed)
    reject selected "${command[@]}" --into "$root/refused" --byte-budget 1
    test ! -e "$root/refused"
    if (( selected_bytes > 2 << 30 )); then
        if "${command[@]}" --into "$root/refused-default" >"$root/default.out" 2>"$root/default.err"; then
            echo 'Default unexpectedly admitted the oversized selected component' >&2; exit 1
        fi
        grep -q 'budget' "$root/default.err"
        test ! -e "$root/refused-default"
    fi
    "${command[@]}" --into "$root/selected" --byte-budget "$cap" >"$root/selected.json"
    r selected verify --deep >"$root/selected-verified.json"
    r selected materialize --path ravel-wide-fixture.bin --into "$root/selected-files" >/dev/null
    sha256sum "$root/selected-files/ravel-wide-fixture.bin" | cut -d' ' -f1 | cmp - "$root/selected.sha256"
    du -sB1 "$root/selected/.ravel/pool" | cut -f1 >"$root/selected-physical"
    python3 - "$root" "$ap" "$bp" "$next" "$selected_bytes" <<'PY'
from pathlib import Path
import json, sys
r = Path(sys.argv[1])
x = json.loads((r / "selected.json").read_text())["projection"]
assert x["snapshot"] == sys.argv[4] and x["name"] == "app"
assert x["packed_storage"]["bundle"]["commit"] == x["commit"]
assert x["packed_storage"]["bundle"]["payload_bytes"] == x["object_bytes"] >= int(sys.argv[5])
assert json.loads((r / "selected-verified.json").read_text())["verification"]["deep"]
print(json.dumps({"source_git_pins": sys.argv[2:4], "exact_projection": x,
                  "selected_fixture_bytes": int(sys.argv[5]),
                  "allocated_pool_bytes": int((r / "selected-physical").read_text()),
                  "scoped_materialization_matches": True, "under_budget_left_no_target": True,
                  "sources_offline": True}, sort_keys=True))
PY
    exit 0
fi
reject clone "$bin" --json remote project-clone "$root/remote" --project "$project"     --expect-snapshot "$next" --into "$root/refused" --byte-budget 1
test ! -e "$root/refused"
{ time "$bin" --json remote project-clone "$root/remote" --project "$project"     --expect-snapshot "$next" --into "$root/cloned" --byte-budget "$cap"; } >"$root/clone.json"
reject fetch r peer remote project-fetch "$root/remote" --into verified --expect-snapshot "$next" --byte-budget 1
test "$(r peer project snapshot tracking | j tracking)" = '[]'
{ time r peer remote project-fetch "$root/remote" --into verified --expect-snapshot "$next" --byte-budget "$cap"; } >"$root/fetch.json"
test "$(r peer project snapshot show tracking:verified | j snapshot.id)" = "$next"
test "$(r peer project snapshot show main | j snapshot.id)" = "$base"
r peer project doctor tracking:verified --deep >/dev/null
r cloned project doctor "$next" --deep >/dev/null
python3 - "$root" "$ap" "$bp" "$base" "$next" <<'PY'
from pathlib import Path
import json, sys
r = Path(sys.argv[1])
def read(file, key):
    return json.loads((r / f"{file}.json").read_text())[key]
push = read("push","project_transfer")
clone = read("clone","project_transfer")
fetch = read("fetch","project_fetch")
for report in (push, clone, fetch):
    assert report["snapshot"] == sys.argv[5] and report["repositories"] == 2
assert push["object_bytes"] == clone["object_bytes"] > 2 << 30
assert fetch["copied_bytes"] > 2 << 30
print(json.dumps({
    "component_git_pins": sys.argv[2:4], "base_snapshot": sys.argv[4],
    "exact_snapshot": sys.argv[5], "logical_decoded_bytes": clone["object_bytes"],
    "fetch_decoded_bytes": fetch["copied_bytes"], "component_count": fetch["repositories"],
    "fetch_stays_on_tracking_ref": True, "original_source_offline": True,
    "under_budget_push_clone_fetch_not_published": True, "both_deep_checks": True,
},sort_keys=True))
PY
