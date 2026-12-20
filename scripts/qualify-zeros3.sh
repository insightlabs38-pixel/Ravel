#!/usr/bin/env bash
set -euo pipefail
if [[ $# -lt 2 || $# -gt 3 || "$(uname -s)" != Linux ]]; then
    printf 'Usage on Linux: bash scripts/qualify-zeros3.sh TRUSTED_ZEROS3 RAVEL [LARGE_OPAQUE_SAMPLE]\n' >&2
    exit 2
fi
program=$(realpath "$1")
binary=$(realpath "$2")
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
test -x "$program"
test -x "$binary"
sha256sum "$program" "$binary"
scratch=$(realpath "${RAVEL_ZEROS3_FIXTURE_SCRATCH:-${TMPDIR:-/tmp}}")
test -d "$scratch"
asset=""
if [[ $# == 3 ]]; then
    asset=$(realpath "$3")
    test -f "$asset" && test -r "$asset"
    test "$(wc -c <"$asset")" -ge 9437184
fi
interrupt="${RAVEL_ZEROS3_FIXTURE_INTERRUPT:-0}"
if [[ "$interrupt" != 0 && "$interrupt" != 1 ]] || [[ "$interrupt" == 1 && -z "$asset" ]]; then
    printf 'Interrupted resume requires RAVEL_ZEROS3_FIXTURE_INTERRUPT=1 and the large opaque sample.\n' >&2
    exit 2
fi
d=$(mktemp -d "$scratch/ravel-zeros3-provider-fixture.XXXXXX")
pid=""
stop() {
    if [[ -n "$pid" ]]; then
        kill "$pid" 2>/dev/null || :
        wait "$pid" 2>/dev/null || :
        pid=""
    fi
}
cleanup() { stop; rm -rf -- "$d"; }
trap cleanup EXIT
port=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')
export AWS_ACCESS_KEY_ID='RAVELLOCALFIXTURE2026'
export AWS_SECRET_ACCESS_KEY='ravel-local-interoperability-fixture-credential'
export AWS_REGION=us-east-1
export RAVEL_ZS_FIXTURE_ENDPOINT="http://127.0.0.1:$port"
start() {
    "$program" serve -store "$d/store" -addr "127.0.0.1:$port" >"$d/server.log" 2>&1 &
    pid=$!
python3 - "$pid" "$port" <<'PY'
import os, socket, sys, time
from pathlib import Path
pid,port=sys.argv[1],int(sys.argv[2])
for _ in range(100):
    if not (Path("/proc")/pid/"fd").exists():
        raise SystemExit("provider exited before opening its loopback listener")
    try:
        with socket.create_connection(("127.0.0.1",port),timeout=.15):
            break
    except OSError:
        time.sleep(.1)
else:
    raise SystemExit("provider never reached its loopback listener")
def link(path):
    try: return os.readlink(path)
    except FileNotFoundError: return ""
owned={i[8:-1] for p in (Path("/proc")/pid/"fd").iterdir()
       if (i:=link(p)).startswith("socket:[")}
listeners=[]
for name in ("tcp","tcp6"):
    for line in (Path("/proc")/pid/"net"/name).read_text().splitlines()[1:]:
        cols=line.split()
        if cols[3]=="0A" and cols[9] in owned:
            addr,p=cols[1].split(":")
            assert addr.upper() in ("0100007F","00000000000000000000000001000000"), cols[1]
            listeners.append(int(p,16))
assert listeners == [port], listeners
print("verified ZeroS3 fixture listener",port)
PY
}
mkdir "$d/client"
start
timeout 15 "$program" probe -endpoint "$RAVEL_ZS_FIXTURE_ENDPOINT" -json >"$d/probe.json"
python3 - "$d/probe.json" <<'PYPROBE'
import json,sys
r=json.load(open(sys.argv[1]))
assert r["kind"]==r["implementation"]=="zeros3" and r["core_s3_profile"]==1
print("documented ZeroS3 probe confirmed core profile",r["core_s3_profile"])
PYPROBE
curl -fsS --max-time 10 --noproxy '*' --aws-sigv4 'aws:amz:us-east-1:s3' \
    -u "$AWS_ACCESS_KEY_ID:$AWS_SECRET_ACCESS_KEY" -X PUT "$RAVEL_ZS_FIXTURE_ENDPOINT/ravel-fixture" >/dev/null
if [[ -z "$asset" ]]; then
    python3 "$root/zeros3-native-smoke.py" "$binary" "$d/client" "$program"
else
    driver="$root/zeros3-segmented-proof.py"
    python3 "$driver" publish "$binary" "$program" "$d/client" "$asset"
    if [[ "$interrupt" == 1 ]]; then
        python3 "$driver" cut "$binary" "$program" "$d/client" "$asset"
    fi
    previous=$pid
    stop
    start
    test "$pid" != "$previous"
    python3 "$driver" verify "$binary" "$program" "$d/client" "$asset"
fi
