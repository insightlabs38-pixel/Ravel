#!/usr/bin/env bash
set -euo pipefail
ravel="$(realpath "${1:?Ravel CLI}")"
repo="$(realpath "${2:?local native repository}")"
rev=${3:-@}
pin=$("$ravel" --json --at "$repo" show "$rev" | python3 -c 'import json,sys;print(json.load(sys.stdin)["id"])')
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
"$ravel" --json --at "$repo" verify --deep --revision "$rev" --expect-commit "$pin" > "$tmp/ancestry"
"$ravel" --json --at "$repo" verify --deep --revision "$rev" --expect-commit "$pin" --tree-only > "$tmp/tree"
python3 - "$tmp" <<'PY'
from pathlib import Path
import json,sys
d=Path(sys.argv[1])
a,t=[json.loads((d/name).read_text())["revision_verification"] for name in ["ancestry","tree"]]
assert a["deep"] and t["deep"] and a["commit"]==t["commit"] and a["root"]==t["root"]
assert a["scope"]=="ancestry" and t["scope"]=="tree"
print(json.dumps({"ancestry":a,"tree":t},sort_keys=True))
PY
