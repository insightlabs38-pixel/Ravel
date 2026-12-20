#!/usr/bin/env bash
set -euo pipefail
new="$(realpath "${1:?new Ravel CLI}")"
old="$(realpath "${2:?legacy Ravel CLI}")"
root=$(mktemp -d)
trap 'rm -rf -- "$root"' EXIT
mkdir "$root/source"
cmd() { "$new" --json --at "$root/source" "$@"; }
cmd init >/dev/null
printf '%s' 'exact named backup' > "$root/source/data"
cmd add data >/dev/null
cmd commit -m 'Only pinned fixture history' --author-name Fixture --author-email fixture@example.test >/dev/null
cmd branch chosen >/dev/null
cmd bundle write-refs --compact --into "$root/current-full" >/dev/null
"$old" --at "$root/source" bundle write-refs --compact --into "$root/old-full" >/dev/null
cmp "$root/current-full" "$root/old-full"
"$old" bundle restore-refs "$root/current-full" --into "$root/legacy-restore" >/dev/null
cmd bundle write-refs --compact --branch chosen --into "$root/partial" >/dev/null
if "$old" --json bundle restore-refs "$root/partial" --into "$root/unqualified" >"$root/old-output" 2>&1; then
    echo 'old reader accepted a partial archive without knowing its scope' >&2
    exit 1
fi
test ! -e "$root/unqualified"
mv "$root/source" "$root/source-offline"
"$new" --json bundle restore-refs "$root/partial" --checkout --into "$root/current-restored" > "$root/report"
test "$(cat "$root/current-restored/data")" = 'exact named backup'
python3 - "$root/report" <<'PY'
import json,sys
r=json.load(open(sys.argv[1]))
a=r['archive']
assert a['selected_refs_only'] and a['active_branch']=='chosen' and a['default_branch']=='chosen'
assert len(a['refs'])==1 and a['refs'][0]['name']=='chosen'
assert r['checkout']['commit']==a['refs'][0]['id']
print('Ordinary archive byte-equal and legacy-readable; partial legacy reader refused, and current exact checkout restored offline.')
PY
