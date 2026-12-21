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
argv=['/bin/sh','-c','test "$(cat app/page)" != failed && { test "$(cat app/page)" != slow || sleep 2; } && cp app/page index.html']
outputs=['index.html']
TOML
if [[ "${RAVEL_RELEASE_COMPARISON_PROOF:-0}" == 1 ]]; then
    cat >>"$d/app/pipeline.toml" <<'TOML'
[[tasks]]
name='fixed'
argv=['/bin/sh','-c','cp lib/policy policy.txt']
outputs=['policy.txt']
TOML
fi
cat >"$d/release.toml" <<'TOML'
schema=1
migration='none'
[[services]]
name='site'
task='build'
TOML
if [[ "${RAVEL_TEST_ROLLOUT_ARTIFACT_BACKUP:-0}" == 1 ]]; then
    cat >>"$d/release.toml" <<'TOML'
[[services]]
name='site-copy'
task='build'
TOML
fi
printf 'first\n' >"$d/app/page"
r app init >/dev/null
commit page pipeline.toml
r project project init session-fixture >/dev/null
r project project component add app --repo "$d/app" --mount app >/dev/null
if [[ "${RAVEL_RELEASE_COMPARISON_PROOF:-0}" == 1 ]]; then
    mkdir "$d/lib"
    r lib init >/dev/null
    printf 'stable policy\n' >"$d/lib/policy"
    printf 'first notes\n' >"$d/lib/notes"
    r lib add policy notes >/dev/null
    r lib commit -m 'initial companion' --author-name Fixture --author-email fixture@example.test >/dev/null
    r project project component add lib --repo "$d/lib" --mount lib >/dev/null
fi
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
second_pins=(--pin app=@)
if [[ "${RAVEL_RELEASE_COMPARISON_PROOF:-0}" == 1 ]]; then
    printf 'second notes\n' >"$d/lib/notes"
    r lib add notes >/dev/null
    r lib commit -m 'edit non-artifact companion input' --author-name Fixture --author-email fixture@example.test >/dev/null
    second_pins+=(--pin lib=@)
fi
second="$(r project project snapshot create --expect "$first" "${second_pins[@]}" | j snapshot.id)"
second_run="$(await_run "$second" succeeded)"
await_promotion "$second_run"
test "$(get)" = second
healthy="$(r project project rollout status local | j rollout.serving)"
second_native="$(r app show @ | j id)"
delivery="$(r project project delivery app --commit "$second_native")"
test "$(j delivery.exact_snapshot_evidence.0.runs.0.id <<<"$delivery")" = "$second_run"
test "$(j delivery.observed_rollouts.0.recorded_serving <<<"$delivery")" = "$healthy"
test "$(j delivery.observed_rollouts.0.presence <<<"$delivery")" = observed
test "$(j delivery.observed_rollouts.0.matching_recorded_serving <<<"$delivery")" = True
test "$(j delivery.http_health_checked <<<"$delivery")" = False

if [[ "${RAVEL_RELEASE_COMPARISON_PROOF:-0}" == 1 ]]; then
    cat "$d/release.toml" >"$d/comparison.toml"
    cat >>"$d/comparison.toml" <<'TOML'
[[services]]
name='policy'
task='fixed'
requires=['site']
[[services]]
name='help'
task='fixed'
TOML
    r project project release-compare "$d/comparison.toml" "$d/comparison.toml" \
        --before-snapshot "$first" --before-run "$first_run" --after-snapshot "$second" --after-run "$second_run" \
        >"$d/comparison.json"
    python3 - "$d/comparison.json" <<'PY_COMPARE'
import json,sys
x=json.load(open(sys.argv[1]))
assert x["deployed"] is False and x["payload_read"] is False
comp=x["release_compare"]
assert comp["source_changed"] is True and comp["pipeline_changed"] is False
assert comp["manifest_changed"] is False
by_mount={row["before"]["mount"]:row for row in comp["components"]}
assert set(by_mount) == {"app", "lib"}
assert all(row["changed"] == ["commit", "tree"] for row in by_mount.values())
assert len({row["before"]["repository"] for row in by_mount.values()}) == 2
rows={row["name"]:row for row in comp["services"]}
assert rows["site"]["changed"] == ["artifact"]
assert rows["policy"]["status"] == "unchanged" and rows["policy"]["affected_by"] == ["site"]
assert rows["policy"]["affected_before"] == rows["policy"]["affected_after"] == ["site"]
assert rows["help"]["status"] == "unchanged" and not rows["help"]["affected_by"]
print(json.dumps(x, sort_keys=True))
PY_COMPARE
    test "$(r project project rollout status local | j rollout.serving)" = "$healthy"
fi

printf 'failed\n' >"$d/app/page"
commit page
third="$(r project project snapshot create --expect "$second" --pin app=@ | j snapshot.id)"
bad_run="$(await_run "$third" failed)"
test "$bad_run" != "$second_run"
if [[ "${RAVEL_RELEASE_COMPARISON_PROOF:-0}" == 1 ]]; then
    if r project project release-compare "$d/comparison.toml" "$d/comparison.toml" \
        --before-snapshot "$second" --before-run "$second_run" --after-snapshot "$third" --after-run "$bad_run" \
        >"$d/refused-comparison" 2>&1; then exit 1; fi
    grep -q 'successful full Run' "$d/refused-comparison"
fi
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
good_proof="$(r project project snapshot evidence "$second")"
test "$(j snapshot_evidence.runs.0.id <<<"$good_proof")" = "$second_run"
test "$(j snapshot_evidence.generations.0.id <<<"$good_proof")" = "$healthy"
test "$(j snapshot_evidence.generations.0.recorded_serving <<<"$good_proof")" = True
bad_proof="$(r project project snapshot evidence "$third")"
test "$(j snapshot_evidence.runs.0.id <<<"$bad_proof")" = "$bad_run"
test "$(j snapshot_evidence.runs.0.state <<<"$bad_proof")" = failed
test "$(j snapshot_evidence.generations <<<"$bad_proof")" = '[]'
after_stop="$(r project project delivery app --commit "$second_native")"
test "$(j delivery.published_refs.0.snapshot <<<"$after_stop")" = "$third"
test "$(j delivery.exact_snapshot_evidence.0.runs.0.id <<<"$after_stop")" = "$bad_run"
test "$(j delivery.exact_snapshot_evidence.0.runs.0.state <<<"$after_stop")" = failed
test "$(j delivery.rollouts.matches.0.id <<<"$after_stop")" = "$healthy"
test "$(j delivery.observed_rollouts.0.presence <<<"$after_stop")" = not_observed
old_proof="$(r project project snapshot evidence "$first" --retained)"
test "$(j snapshot_evidence.generations.0.run <<<"$old_proof")" = "$first_run"
test "$(j snapshot_evidence.generations.0.recorded_serving <<<"$old_proof")" = False
r project project rollout supervise local pipeline.toml --component app --trusted-host --requests 1 >"$d/session.log" 2>&1 &
pid=$!
test "$(await_run "$third" failed)" = "$bad_run"
test "$(get)" = second
wait "$pid"
pid=''
r project pipeline list --project | python3 -c 'import json,sys; r=json.load(sys.stdin)["runs"]; assert len(r)==3,r'
printf 'One foreground session served two exact successful updates; a failed Run and restart retained the last healthy bytes without rerunning CI.\n'

printf 'slow\n' >"$d/app/page"
commit page
fourth="$(r project project snapshot create --expect "$third" --pin app=@ | j snapshot.id)"
python3 - "$ravel" "$d/project" "$port" "$fourth" <<'PY'
import http.client, json, socket, subprocess, sys, time
binary, project, port, snapshot = sys.argv[1:]
port = int(port)
prefix = [binary, "--json", "--at", project]
session = prefix + [
    "project", "rollout", "supervise", "local", "pipeline.toml",
    "--component", "app", "--trusted-host", "--drain-on-stdin",
]
def runs():
    return json.loads(subprocess.check_output(prefix + ["pipeline", "list", "--project"]))["runs"]
def exact():
    return next((r for r in runs() if r["history"] == snapshot), None)
def wait_ready(child):
    # Connect retries cannot consume the bounded HTTP request. Make exactly
    # one request after connection succeeds, without a proxy, and fail with
    # the actual response or transport error instead of hiding it in retries.
    deadline = time.monotonic() + 4
    while time.monotonic() < deadline:
        if child.poll() is not None:
            raise AssertionError(f"session exited before accepting a connection: {child.returncode}")
        conn = http.client.HTTPConnection("127.0.0.1", port, timeout=0.5)
        try:
            conn.connect()
        except ConnectionRefusedError:
            conn.close()
            time.sleep(0.03)
            continue
        try:
            conn.sock.settimeout(4)
            conn.request("GET", "/site/index.html", headers={"Connection": "close"})
            response = conn.getresponse()
            body = response.read()
            assert response.status == 200, (response.status, body, child.poll())
            return body
        finally:
            conn.close()
    raise AssertionError(f"session never listened on its configured port: {child.poll()}")
def free_port():
    with socket.socket() as listener:
        listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        listener.bind(("127.0.0.1", port))

proc = subprocess.Popen(session, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL)
try:
    deadline = time.monotonic() + 4
    while (run := exact()) is None or run["state"] != "running":
        assert proc.poll() is None and time.monotonic() < deadline, run
        time.sleep(0.03)
    proc.stdin.close()
    assert proc.wait(timeout=6) == 0
    assert exact()["state"] == "succeeded", exact()
    free_port()
finally:
    if proc.poll() is None:
        proc.kill()
        proc.wait()

# Retaining the parent pipe must not trap a request-limited session.
proc = subprocess.Popen(session + ["--requests", "1"], stdin=subprocess.PIPE, stdout=subprocess.DEVNULL)
try:
    assert wait_ready(proc) in (b"second\n", b"slow\n")
    assert proc.wait(timeout=4) == 0
    assert not proc.stdin.closed
    free_port()
finally:
    if proc.poll() is None:
        proc.kill()
        proc.wait()
    proc.stdin.close()

# Idle drain exits without a timer or an additional HTTP request.
proc = subprocess.Popen(session, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL)
try:
    assert wait_ready(proc) in (b"second\n", b"slow\n")
    started = time.monotonic()
    proc.stdin.write(b"x")
    proc.stdin.flush()
    assert proc.wait(timeout=3) == 0
    free_port()
    assert len(runs()) == 4, runs()
    print(f"Launcher drain: admitted Run finished, request limit with open pipe passed; idle byte-to-exit {time.monotonic()-started:.3f}s.")
finally:
    if proc.poll() is None:
        proc.kill()
        proc.wait()
    proc.stdin.close()
PY

old_generation="$(j snapshot_evidence.generations.0.id <<<"$old_proof")"
if [[ "${RAVEL_TEST_ROLLOUT_ARTIFACT_BACKUP:-0}" == 1 ]]; then
    before_backup="$(r project project rollout status local)"
    if r project project rollout backup-artifacts local --generation "$old_generation" \
        --artifact-budget 0 --into "$d/never-published" >"$d/refused-backup"; then
        echo 'Expected a byte-budget admission refusal before backup.' >&2
        exit 1
    fi
    test ! -e "$d/never-published"
    r project project rollout backup-artifacts local --generation "$old_generation" \
        --into "$d/offline-service-outputs" >"$d/artifact-backup-receipt"
    test "$(r project project rollout status local)" = "$before_backup"
    test ! -e "$d/offline-service-outputs/source.rvp"
    site_pin="$(j pins.site <"$d/offline-service-outputs/pins.json")"
    test "$site_pin" = "$(j pins.site-copy <"$d/offline-service-outputs/pins.json")"
    backup_id="$(j rollout_artifact_backup.backup <"$d/artifact-backup-receipt")"
fi
archive="$(r project project rollout export-generation local --generation "$old_generation" --body-bank --into "$d/offline-output" | j release_archive.id)"
mv "$d/offline-output/source.rvp" "$d/source-unavailable"
mv "$d/project" "$d/project-offline"
mv "$d/app" "$d/app-offline"
if [[ "${RAVEL_TEST_ROLLOUT_ARTIFACT_BACKUP:-0}" == 1 ]]; then
    r . pipeline verify-artifact-pin-backup "$d/offline-service-outputs" \
        --expect-backup "$backup_id" >"$d/artifact-backup-verify"
    test "$(j artifact_pin_backup.rollout.generation <"$d/artifact-backup-verify")" = "$old_generation"
    r . pipeline recover-artifact-pin "$d/offline-service-outputs" --pin site \
        --expect-artifact "$site_pin" --expect-backup "$backup_id" --into "$d/recovered-old-site" >"$d/artifact-backup-restore"
    printf 'first\n' | cmp "$d/recovered-old-site/index.html" -
    r . pipeline recover-artifact-pin "$d/offline-service-outputs" --pin site-copy \
        --expect-artifact "$site_pin" --expect-backup "$backup_id" --into "$d/recovered-old-site-copy" >/dev/null
    cmp "$d/recovered-old-site/index.html" "$d/recovered-old-site-copy/index.html"
    if r . pipeline recover-artifact-pin "$d/offline-service-outputs" --pin site \
        --expect-artifact "$(printf '0%.0s' {1..64})" --into "$d/wrong-output"; then
        echo 'Expected exact artifact mismatch refusal.' >&2
        exit 1
    fi
    test ! -e "$d/wrong-output"
    python3 - "$d" <<'ARTIFACT_BACKUP'
import json
import sys
from pathlib import Path
root = Path(sys.argv[1])
created = json.loads((root / "artifact-backup-receipt").read_text())["rollout_artifact_backup"]
checked = json.loads((root / "artifact-backup-verify").read_text())["artifact_pin_backup"]
assert created == checked
assert checked["names"] == 2 and checked["manifests"] == 1 and checked["distinct_payloads"] == 1
print(json.dumps({"historical_generation_artifact_backup": checked,
                  "rollout_unchanged": True, "no_source_bundle": True,
                  "offline_service_bytes_exact": True},sort_keys=True))
ARTIFACT_BACKUP
    python3 - "$ravel" "$d" "$backup_id" <<'PIN_PREVIEW'
import http.client, json, select, subprocess, sys, urllib.parse
from pathlib import Path

binary, directory, expected = sys.argv[1:]
root = Path(directory)
assert not (root / "project").exists() and not (root / "app").exists()
backup = root / "offline-service-outputs"
assert not (backup / "source.rvp").exists()
start = [binary, "--json", "project", "preview-rollout-backup", str(backup)]
for args in (
    ["--expect", "0" * 64, "--service", "site"],
    ["--expect", expected, "--service", "missing"],
    ["--expect", expected, "--service", "site", "--service", "site-copy", "--artifact-budget", "11"],
):
    rejected = subprocess.run(start + args, cwd=root, capture_output=True, timeout=4)
    assert rejected.returncode != 0 and not rejected.stdout, rejected
child = subprocess.Popen(start + [
    "--expect", expected, "--service", "site", "--service", "site-copy",
    "--artifact-budget", "12", "--requests", "2",
], cwd=root, text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
try:
    ready, _, _ = select.select([child.stdout], [], [], 5)
    assert ready, "verified artifact preview did not announce a listener"
    line = child.stdout.readline()
    assert line, child.communicate(timeout=2)[1]
    answer = json.loads(line)
    proof = answer["rollout_backup_preview"]
    assert proof["backup"] == expected and not proof["source_verified"], proof
    assert proof["services"] == ["site", "site-copy"], proof
    assert (proof["logical_bytes"], proof["distinct_spool_bytes"]) == (12, 6), proof
    url = urllib.parse.urlsplit(answer["url"])
    assert url.hostname == "127.0.0.1"
    for path, headers, status, body in (
        ("/site/", {}, 200, b"first\n"),
        ("/site-copy/index.html", {"Range": "bytes=0-1"}, 206, b"fi"),
    ):
        client = http.client.HTTPConnection(url.hostname, url.port, timeout=2)
        try:
            client.request("GET", path, headers={"Connection": "close", **headers})
            response = client.getresponse()
            assert (response.status, response.read()) == (status, body)
        finally:
            client.close()
    assert child.wait(timeout=3) == 0
    print(json.dumps({"rollout_backup_preview": proof, "range_bytes_verified": True,
                      "original_project_and_runtime_offline": True}, sort_keys=True))
finally:
    if child.poll() is None:
        child.kill()
        child.wait()
PIN_PREVIEW
    mkdir "$d/independent"
    r independent project init recovered-content >/dev/null
    r independent pipeline import-artifact-pin "$d/offline-service-outputs" \
        --project --pin site --as retained-first --expect-backup "$backup_id" \
        --expect-artifact "$site_pin" --artifact-budget 6 >"$d/new-runtime-pin"
    test "$(j imported_artifact_pin.artifact <"$d/new-runtime-pin")" = "$site_pin"
    r independent pipeline list --project | python3 -c 'import json,sys; assert not json.load(sys.stdin)["runs"]'
    mv "$d/offline-service-outputs" "$d/artifact-backup-offline"
    r independent pipeline export-artifact "$site_pin" --project \
        --into "$d/independent-content" >/dev/null
    cmp "$d/recovered-old-site/index.html" "$d/independent-content/index.html"
    printf 'Imported exact historical output into an independent Project Runtime without importing a Run.\n'
fi

python3 - "$ravel" "$d" "$archive" <<'PY'
import http.client, json, select, subprocess, sys, urllib.parse
from pathlib import Path

binary, directory, archive_id = sys.argv[1:]
path = Path(directory)
assert not (path / "project").exists() and not (path / "app").exists()
assert not (path / "offline-output" / "source.rvp").exists()
child = subprocess.Popen([
    binary, "--json", "project", "preview-release-archive", "offline-output",
    "--expect", archive_id, "--service", "site", "--requests", "1",
], cwd=directory, text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
try:
    ready, _, _ = select.select([child.stdout], [], [], 5)
    assert ready, "historical preview did not announce a listener"
    line = child.stdout.readline()
    assert line, child.communicate(timeout=2)[1]
    result = json.loads(line)
    proof = result["archive_preview"]
    assert proof["archive"] == archive_id and proof["services"] == ["site"], proof
    assert not proof["source_verified"], proof
    url = urllib.parse.urlsplit(result["url"])
    assert url.hostname == "127.0.0.1"
    client = http.client.HTTPConnection(url.hostname, url.port, timeout=2)
    try:
        client.request("GET", "/site/index.html", headers={"Connection": "close"})
        response = client.getresponse()
        assert (response.status, response.read()) == (200, b"first\n")
    finally:
        client.close()
    assert child.wait(timeout=3) == 0
    print("Offline historical preview served the first generation without source, Project, or Runtime.")
finally:
    if child.poll() is None:
        child.kill()
        child.wait()
PY
