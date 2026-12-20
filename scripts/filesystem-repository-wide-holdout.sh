#!/usr/bin/env bash
# Local-only exact push, fetch, pull and ordinary clone above the usual 2 GiB.
set -euo pipefail
bin=$(realpath "${1:?Ravel executable}")
origin=$(realpath "${2:?local complete QOI Git repository}")
pin=${3:?exact QOI Git commit}
scratch=$(realpath "${4:?existing scratch directory}")
size=${RAVEL_WIDE_FILE_BYTES:-1082130432}
budget=$((3*1024*1024*1024))
root=$(mktemp -d "$scratch/ravel-wide-fs.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
native="$root/native"
bank="$root/bank"
tracking="$root/tracking"
working="$root/working"
clone="$root/clone"
r() { "$bin" --json --at "$1" "${@:2}"; }
json() { python3 -c 'import json,sys; x=json.load(sys.stdin); print(x[sys.argv[1]])' "$1"; }
r "$root" git import "$origin" --from-commit "$pin" --preserve-signed --checkout --into "$native" >"$root/import"
old=$(r "$native" show @ |json id)
r "$native" remote init "$bank" >"$root/init"
r "$native" remote push "$bank" >"$root/base"
r "$root" remote clone "$bank" --expect-head "$old" --into "$working" >"$root/working.json"
r "$root" remote clone "$bank" --expect-head "$old" --into "$tracking" >"$root/tracking.json"
truncate -s "$size" "$native/large-a"
truncate -s "$size" "$native/large-b"
printf a | dd of="$native/large-a" bs=1 seek=4093 conv=notrunc status=none
printf b | dd of="$native/large-b" bs=1 seek=65539 conv=notrunc status=none
r "$native" add large-a large-b >"$root/add"
r "$native" commit -m 'Two independent large decoded files'     --author-name Fixture --author-email fixture@example.test >"$root/commit"
tip=$(r "$native" show @ |json id)
sha256sum "$native"/large-{a,b} | cut -d' ' -f1 >"$root/bodies"
fail() {
    if "$@" >"$root/refused.out" 2>"$root/refused.err"; then
        echo "Unexpected successful under-budget command" >&2; return 1
    fi
    grep -q 'budget' "$root/refused.err"
}
if (( size*2 > 2*1024*1024*1024 )); then
    fail r "$native" remote push "$bank" --expect "$old"
fi
fail r "$native" remote push "$bank" --expect "$old" --byte-budget "$size"
test "$(r "$native" remote head "$bank" |json head)" = "$old"
r "$native" remote push "$bank" --expect "$old" --byte-budget "$budget" >"$root/push"
test "$(r "$native" remote head "$bank" |json head)" = "$tip"
mv "$native" "$root/source-offline"
fail r "$tracking" remote fetch "$bank" --into incoming --base "$old" --expect-head "$tip" --byte-budget "$size"
if r "$tracking" show branch:incoming >/dev/null 2>&1; then exit 1; fi
r "$tracking" remote fetch "$bank" --into incoming --base "$old" --expect-head "$tip" --byte-budget "$budget" >"$root/fetch"
test "$(r "$tracking" show branch:incoming |json id)" = "$tip"
test "$(r "$tracking" show @ |json id)" = "$old"
test ! -e "$tracking/large-a"
r "$tracking" verify --deep >"$root/tracking-deep"
rm -rf -- "$tracking"
fail r "$working" remote pull "$bank" --expect-head "$tip" --byte-budget "$size"
test "$(r "$working" show @ |json id)" = "$old"
test ! -e "$working/large-a"
r "$working" remote pull "$bank" --expect-head "$tip" --byte-budget "$budget" >"$root/pull"
test "$(r "$working" show @ |json id)" = "$tip"
sha256sum "$working"/large-{a,b} | cut -d' ' -f1 | cmp - "$root/bodies"
r "$working" verify --deep >"$root/work-deep"
rm -rf -- "$working"
fail r "$root" remote clone "$bank" --expect-head "$tip" --into "$clone" --byte-budget "$size"
test ! -e "$clone"
r "$root" remote clone "$bank" --expect-head "$tip" --into "$clone" --byte-budget "$budget" >"$root/cloned"
test "$(r "$clone" show @ |json id)" = "$tip"
sha256sum "$clone"/large-{a,b} | cut -d' ' -f1 | cmp - "$root/bodies"
r "$clone" verify --deep >"$root/deep"
python3 - "$root" "$pin" "$old" "$tip" "$size" <<'PY'
from pathlib import Path
import json
import sys
r = Path(sys.argv[1])
def read(file, field):
    return json.loads((r / file).read_text())[field]
push = read("push", "transfer")
fetch = read("fetch", "transfer")
clone = read("cloned", "transfer")
assert push["commit"] == fetch["commit"] == clone["commit"] == sys.argv[4]
assert push["payload_bytes"] == fetch["payload_bytes"] >= 2 * int(sys.argv[5])
assert clone["payload_bytes"] > push["payload_bytes"]
assert all(read(phase, "verification")["deep"] for phase in ["deep", "work-deep", "tracking-deep"])
print(json.dumps({"git_pin": sys.argv[2], "old_tip": sys.argv[3], "new_tip": sys.argv[4],
                  "each_control_file_bytes": int(sys.argv[5]),
                  "full_clone_bytes": clone["payload_bytes"], "required_delta_bytes": push["payload_bytes"],
                  "plain_clone_and_pulled_bytes_equal": True, "original_source_offline": True,
                  "no_publication_under_budget": True, "fetch_tracking_only": True}, sort_keys=True))
PY
