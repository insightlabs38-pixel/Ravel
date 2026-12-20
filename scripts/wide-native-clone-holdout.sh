#!/usr/bin/env bash
set -euo pipefail
test "$#" -eq 5 || { echo 'Usage: ravel-wide-native-clone.sh RAVEL VERIFIED_REMOTE NATIVE_TIP NEW_SCRATCH BYTE_BUDGET' >&2; exit 2; }
bin=$(realpath "$1")
remote=$(realpath "$2")
tip=$3
d=$4
cap=$5
mkdir -- "$d"
d=$(realpath "$d")
cmd=("$bin" --json remote clone "$remote" --expect-head "$tip" --packed --no-checkout)
if "${cmd[@]}" --byte-budget 2147483648 --into "$d/refused" >"$d/refused.stdout" 2>"$d/refused.stderr"; then
    echo 'The intentionally undersized budget unexpectedly passed.' >&2
    exit 1
fi
grep -q 'decoded byte budget' "$d/refused.stderr"
test ! -e "$d/refused"
{ time "${cmd[@]}" --byte-budget "$cap" --into "$d/clone"; } >"$d/clone.json" 2>"$d/clone.time"
"$bin" --json --at "$d/clone" verify --deep >"$d/verify.json"
"$bin" --json --at "$remote/data" verify --deep >"$d/source-verify.json"
du -sB1 "$d/clone/.ravel/pool" >"$d/physical"
python3 - "$d" "$tip" "$cap" <<'PY'
import json, sys
from pathlib import Path
d, tip, cap = Path(sys.argv[1]), sys.argv[2], int(sys.argv[3])
def load(p):
    return json.loads((d / p).read_text())
result = load("clone.json")
source, target = load("source-verify.json")["verification"], load("verify.json")["verification"]
assert result["transfer"]["commit"] == tip and source == target and target["deep"]
assert result["transfer"]["payload_bytes"] <= cap
assert list(path.name for path in (d / "clone").iterdir()) == [".ravel"]
assert result["metadata_groups"] >= 2
print(json.dumps({"native_tip": tip, "decoded_bytes": result["transfer"]["payload_bytes"],
                  "logical_objects": result["transfer"]["objects"], "metadata_groups": result["metadata_groups"],
                  "reader_floor": result["minimum_repository_schema"], "all_object_kinds_exact": target["objects"],
                  "pool_allocated_bytes": int((d / "physical").read_text().split()[0]),
                  "history_only": True, "undersized_target_unpublished": True}, sort_keys=True))
PY
