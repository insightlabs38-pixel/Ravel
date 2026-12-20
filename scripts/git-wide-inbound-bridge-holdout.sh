#!/usr/bin/env bash
# Exact replay of the 1,002,915-object QOI-derived packed Git fixture.
# The output directory must be disposable; it retains the loose receiver.
set -euo pipefail
if [[ $# != 5 ]]; then
    echo 'Usage: git-wide-inbound-bridge-holdout.sh NEW_RAVEL OLD_RAVEL PACKED_SHA1_FIXTURE EXPECTED_NATIVE_TIP EMPTY_SCRATCH' >&2
    exit 2
fi
candidate=$1
baseline=$2
source=$3
reference_native=$4
work=$5
required=$((5 * 1024 * 1024 * 1024))
avail="$(df -B1 --output=avail "$work" | tail -1 | tr -d ' ')"
test "$avail" -gt "$required"
mkdir "$work/repo" "$work/legacy-source"
git -C "$work/legacy-source" init -q -b main
printf 'independent legacy branch\n' > "$work/legacy-source/source"
git -C "$work/legacy-source" add source
git -C "$work/legacy-source" -c user.name=Fixture -c user.email=fixture@example.test commit -qm 'Legacy receipt'
legacy_git="$(git -C "$work/legacy-source" rev-parse HEAD)"
"$baseline" --at "$work/repo" init
"$baseline" --json --at "$work/repo" git bridge-fetch "$work/legacy-source" --branch main --expect-git "$legacy_git" --into old >"$work/legacy.json"
git_tip="$(git --git-dir="$source" rev-parse refs/heads/main)"
count=1002915
TIMEFORMAT="%R %U %S"; { time "$candidate" --json --at "$work/repo" git bridge-fetch "$source" --branch main --expect-git "$git_tip" --into wide --preserve-signed --object-budget "$count" > "$work/fetch.json"; } 2>"$work/fetch.time"
native_tip="$(python3 - "$work/fetch.json" "$reference_native" "$count" <<'PY'
import json,sys
j=json.load(open(sys.argv[1]))['bridge']
assert j['observed_objects']==int(sys.argv[3]) and j['native_tip']==sys.argv[2]
assert j['published'] and j['preserved_signed_commits']==219
print(j['native_tip'])
PY
)"
if "$candidate" --json --at "$work/repo" git bridge-fetch "$source" --branch main --expect-git "$git_tip" --into wide --preserve-signed --expect-local "$native_tip" --object-budget 1000000 >"$work/narrow.json" 2>"$work/narrow.error"; then
  printf '%s\n' 'An unchanged wide bridge unexpectedly fit the ordinary graph budget.' >&2
  exit 1
fi
grep -q 'object verification exceeds work budget' "$work/narrow.error"
"$candidate" --json --at "$work/repo" git bridge-fetch "$source" --branch main --expect-git "$git_tip" --into wide --preserve-signed --expect-local "$native_tip" --object-budget "$count" >"$work/reopen.json"
legacy_native="$(python3 -c 'import json,sys;print(json.load(open(sys.argv[1]))["bridge"]["native_tip"])' "$work/legacy.json")"
"$baseline" --json --at "$work/repo" git bridge-fetch "$work/legacy-source" --branch main --expect-git "$legacy_git" --into old --expect-local "$legacy_native" >"$work/old-reader.json"
test "$(git --git-dir="$source" rev-parse refs/heads/main)" = "$git_tip"
python3 - "$work" <<'PY'
import json,pathlib,sqlite3,sys
work=pathlib.Path(sys.argv[1])
fetched=json.loads((work/'fetch.json').read_text())['bridge']
opened=json.loads((work/'reopen.json').read_text())['bridge']
old=json.loads((work/'old-reader.json').read_text())['bridge']
db=sqlite3.connect(f"file:{work/'repo/.ravel/state.sqlite'}?mode=ro",uri=True)
rows=db.execute("SELECT name,objects,lower(hex(native_tip)) FROM git_bridge_inbound ORDER BY name").fetchall()
assert rows==[('old',3,old['native_tip']),('wide',1002915,fetched['native_tip'])]
assert opened['action']==old['action']=='unchanged'
assert fetched['native_tip']==opened['native_tip']
print(json.dumps({'objects':fetched['observed_objects'], 'signed_commits':fetched['preserved_signed_commits'],
                  'git_tip':fetched['git_tip'],'native_tip':fetched['native_tip'],'narrow_refused':True,
                  'old_reader_preserved_prior_receipt':True},sort_keys=True))
PY
