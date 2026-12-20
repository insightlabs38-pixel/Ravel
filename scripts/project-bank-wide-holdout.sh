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
r project remote project-clone "$root/remote" --project "$project" --expect-snapshot "$base" --into "$root/peer" >/dev/null
for component in app lib; do
    python3 - "$root/$component/ravel-wide-fixture.bin" "$component" <<'PY'
import sys
from pathlib import Path
target = Path(sys.argv[1])
label = ("fixture-" + sys.argv[2]).encode()
with target.open("wb") as file:
    file.truncate((1 << 30) + (8 << 20))
    file.write(label)
    file.seek(-len(label), 2)
    file.write(label)
PY
    r "$component" add ravel-wide-fixture.bin >/dev/null
    r "$component" commit -m 'Independent wide fixture' --author-name Fixture --author-email fixture@example.test >/dev/null
    rm "$root/$component/ravel-wide-fixture.bin"
done
next=$(r project project snapshot create --expect "$base" --pin app=@ --pin lib=@ | j snapshot.id)
reject push r project remote project-push "$root/remote" --from "$next" --expect "$base" --byte-budget 1
before=$(r project remote project-describe "$root/remote" --project "$project" | j inventory.snapshot)
test "$before" = "$base"
cap=$((3 << 30))
{ time r project remote project-push "$root/remote" --from "$next" --expect "$base" --byte-budget "$cap"; } >"$root/push.json"
for dir in app lib project; do mv "$root/$dir" "$root/$dir-offline"; done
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
