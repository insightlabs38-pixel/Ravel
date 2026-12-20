#!/usr/bin/env bash
# Verify the same-process CI/rollout loop with two healthy generations and a failed update.
set -euo pipefail
ravel="$(python3 -c 'import pathlib, sys; print(pathlib.Path(sys.argv[1]).resolve(strict=True))' "${1:?usage: project-static-session-dogfood.sh RAVEL}")"
d="$(mktemp -d)"
pid=''
cleanup() {
    if [[ -n "$pid" ]]; then kill "$pid" 2>/dev/null || :; wait "$pid" 2>/dev/null || :; fi
    rm -rf -- "$d"
}
trap cleanup EXIT
mkdir "$d"/{app,project}
r() { local location="$1"; shift; "$ravel" --json --at "$d/$location" "$@"; }
j() { python3 -c 'import json,sys; x=json.load(sys.stdin)
for part in sys.argv[1].split("."): x=x[int(part)] if isinstance(x,list) else x[part]
print(x)' "$1"; }
commit() {
    r app add "$@" >/dev/null
    r app commit -m 'session fixture' --author-name Fixture --author-email fixture@example.test >/dev/null
}
port="$(python3 -c 'import socket;s=socket.socket();s.bind(("127.0.0.1",0));print(s.getsockname()[1])')"
cat >"$d/app/pipeline.toml" <<'TOML'
schema=1
name='session-fixture'
[[tasks]]
name='build'
argv=['/bin/sh','-c','test "$(cat app/page)" != failed && cp app/page index.html']
outputs=['index.html']
TOML
cat >"$d/release.toml" <<'TOML'
schema=1
migration='none'
[[services]]
name='site'
task='build'
TOML
printf 'first\n' >"$d/app/page"
r app init >/dev/null
commit page pipeline.toml
r project project init session-fixture >/dev/null
r project project component add app --repo "$d/app" --mount app >/dev/null
pipeline="$(r app pipeline validate pipeline.toml | j pipeline)"
first="$(r project project snapshot create | j snapshot.id)"
r project project rollout init local --port "$port" >/dev/null
r project project rollout follow local "$d/release.toml" --ref main --pipeline "$pipeline" >/dev/null
r project project rollout supervise local pipeline.toml --component app --trusted-host --requests 3 >"$d/session.log" 2>&1 &
pid=$!
await_run() {
    local id="$1" state="$2"
    for _ in {1..160}; do
        if python3 - "$d/session.log" "$id" "$state" <<'PY'
import json,sys
for line in open(sys.argv[1]):
    try:
        event=json.loads(line)["session"]["event"]
        receipt=event["receipt"]
        if receipt["history"]==sys.argv[2] and receipt["state"]==sys.argv[3]:
            print(receipt["id"])
            raise SystemExit(0)
    except (ValueError, KeyError, TypeError):
        pass
raise SystemExit(1)
PY
        then return; fi
        kill -0 "$pid" 2>/dev/null || break
        sleep .05
    done
    cat "$d/session.log" >&2
    return 1
}
await_promotion() {
    local id="$1"
    for _ in {1..160}; do
        if [[ "$(r project project rollout follow-status local | j follow.last_run)" = "$id" ]] &&
           [[ "$(r project project rollout status local | j rollout.serving)" != None ]]; then
            local state
            state="$(r project project rollout status local)"
            if [[ "$(j rollout.desired <<<"$state")" = "$(j rollout.serving <<<"$state")" ]]; then
                return
            fi
        fi
        kill -0 "$pid" 2>/dev/null || break
        sleep .05
    done
    cat "$d/session.log" >&2
    return 1
}
get() { curl -fsS --noproxy '*' --max-time 5 "http://127.0.0.1:$port/site/index.html"; }

first_run="$(await_run "$first" succeeded)"
await_promotion "$first_run"
test "$(get)" = first
if r project project rollout supervise local pipeline.toml --component app --trusted-host --requests 1 >"$d/duplicate" 2>&1; then exit 1; fi
printf 'second\n' >"$d/app/page"
commit page
second="$(r project project snapshot create --expect "$first" --pin app=@ | j snapshot.id)"
second_run="$(await_run "$second" succeeded)"
await_promotion "$second_run"
test "$(get)" = second
healthy="$(r project project rollout status local | j rollout.serving)"

printf 'failed\n' >"$d/app/page"
commit page
third="$(r project project snapshot create --expect "$second" --pin app=@ | j snapshot.id)"
bad_run="$(await_run "$third" failed)"
test "$bad_run" != "$second_run"
test "$(get)" = second
wait "$pid"
pid=''
test "$(r project project rollout status local | j rollout.serving)" = "$healthy"
trace="$(r project project rollout trace local --deep)"
test "$(j trace.rollout.serving <<<"$trace")" = "$healthy"
test "$(j trace.observed_follow_tip <<<"$trace")" = "$third"
test "$(j trace.generations.0.snapshot <<<"$trace")" = "$second"
test "$(j trace.generations.0.run <<<"$trace")" = "$second_run"
test "$(j trace.generations.0.services.0.payload <<<"$trace")" = verified
r project project rollout supervise local pipeline.toml --component app --trusted-host --requests 1 >"$d/session.log" 2>&1 &
pid=$!
test "$(await_run "$third" failed)" = "$bad_run"
test "$(get)" = second
wait "$pid"
pid=''
r project pipeline list --project | python3 -c 'import json,sys; r=json.load(sys.stdin)["runs"]; assert len(r)==3,r'
printf 'One foreground session served two exact successful updates; a failed Run and restart retained the last healthy bytes without rerunning CI.\n'
