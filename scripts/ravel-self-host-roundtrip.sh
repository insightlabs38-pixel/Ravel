#!/usr/bin/env bash
# Two independent native repos, actual Ravel sources, pinned offline toolchain.
set -euo pipefail
bin="$(realpath "${1:?RAVEL_DRIVER}")"
git_repo="$(realpath "${2:?GIT_REPO}")"
revision="${3:?REVISION}"
toolchain="$(realpath "${4:?RUST_TOOLCHAIN}")"
cargo_home="$(realpath "${5:?CARGO_HOME}")"
target="$(realpath "${6:?DISPOSABLE_TARGET_CACHE}")"
scratch="$(realpath "${7:-/tmp}")"
test "$(git -C "$git_repo" rev-parse "$revision")" = "$revision"
test -x "$toolchain/bin/cargo" && test -x "$toolchain/bin/rustc"
qoi_pin=''
if [[ -n "${RAVEL_SELF_HOST_QOI_GIT:-}" ]]; then
    qoi=$(realpath "$RAVEL_SELF_HOST_QOI_GIT")
    qoi_pin=$(git -C "$qoi" rev-parse --verify "${RAVEL_SELF_HOST_QOI_PIN:?}^{commit}")
fi
work="$(mktemp -d "$scratch/ravel-self-host.XXXXXX")"
trap 'rm -rf -- "$work"' EXIT
mkdir "$work"/{engine,checker,project}
r() { local context="$1"; shift; "$bin" --at "$work/$context" --json "$@"; }
j() { python3 -c 'import json,sys; x=json.load(sys.stdin)
for part in sys.argv[1].split("."): x=x[int(part)] if isinstance(x,list) else x[part]
print(x)' "$1"; }
commit() {
  local name="$1"; local message="$2"; shift 2
  r "$name" add "$@" >/dev/null
  r "$name" commit -m "$message" --author-name Fixture --author-email fixture@example.test >/dev/null
}
git -C "$git_repo" archive "$revision" Cargo.toml Cargo.lock src tests | tar xf - -C "$work/engine"
cat >"$work/engine/rustc-remap.sh" <<'MAP'
#!/bin/sh
set -eu
compiler="$1"
shift
exec "$compiler" "$@" "--remap-path-prefix=$RAVEL_FROZEN_ENGINE=/ravel/self-host/source" "--remap-path-prefix=$CARGO_TARGET_DIR=/ravel/self-host/build" "--remap-path-prefix=$CARGO_HOME/registry=/ravel/self-host/registry"
MAP
chmod 0755 "$work/engine/rustc-remap.sh"
python3 - "$work/engine/pipeline.toml" "$toolchain" "$cargo_home" "$target" "$revision" <<'PY'
import json,sys,pathlib
p,tools,home,target,rev=sys.argv[1:]
def env(k,v): return f"{k}={json.dumps(str(v))}\n"
text="""schema=1
name='native-self-host'
isolated_jobs=2

[[tasks]]
name='build'
directory='engine'
argv=['/bin/sh','-ec','export RAVEL_FROZEN_ENGINE="$PWD" RUSTC_WRAPPER="$PWD/rustc-remap.sh"; "$PINNED_CARGO" clean -p ravel && "$PINNED_CARGO" build --locked --offline --no-default-features --bin ravel && "$PINNED_CARGO" test --locked --offline --no-default-features --test build_info --test change && cp "$CARGO_TARGET_DIR/debug/ravel" ravel-engine']
inputs=['Cargo.toml','Cargo.lock','rustc-remap.sh','src','tests']
outputs=['ravel-engine']
timeout_seconds=600
deterministic_host_cache=true
[tasks.environment]
"""
settings={"PINNED_CARGO":f"{tools}/bin/cargo","RUSTC":f"{tools}/bin/rustc","RUSTDOC":f"{tools}/bin/rustdoc",
          "CARGO_HOME":home,"CARGO_TARGET_DIR":target,"CARGO_NET_OFFLINE":"true","CARGO_BUILD_JOBS":"2",
          "CARGO_INCREMENTAL":"0","CARGO_PROFILE_DEV_DEBUG":"0","CARGO_PROFILE_TEST_DEBUG":"0",
          "RAVEL_PACKAGE_REVISION":rev,"SOURCE_DATE_EPOCH":"0"}
text+=''.join(env(k,v) for k,v in settings.items())
text+="""
[[tasks]]
name='verify'
needs=['build']
directory='checker'
argv=['/bin/sh','-ec','/bin/sh audit.sh']
inputs=['expect.txt','audit.sh','codec-control.c','qoi.h']
outputs=['confirmation.txt']
deterministic_host_cache=true
"""
pathlib.Path(p).write_text(text)
PY
if [[ -n "$qoi_pin" ]]; then
    git -C "$qoi" show "$qoi_pin:qoi.h" >"$work/checker/qoi.h"
    cat >"$work/checker/codec-control.c" <<'C'
#define QOI_IMPLEMENTATION
#include "qoi.h"
#include <stdio.h>
#include <string.h>
int main(void) {
    unsigned char pixels[16 * 16 * 3];
    for (size_t i = 0; i < sizeof pixels; ++i) pixels[i] = (unsigned char)(i / 6);
    qoi_desc original = {16, 16, 3, 0}, decoded = {0};
    int wire_bytes = 0;
    void *wire = qoi_encode(pixels, &original, &wire_bytes);
    if (!wire) return 1;
    void *body = qoi_decode(wire, wire_bytes, &decoded, 3);
    int correct = body && decoded.width == original.width && decoded.height == original.height
        && memcmp(body, pixels, sizeof pixels) == 0;
    free(body);
    free(wire);
    if (!correct) return 2;
    printf("Independent QOI codec: %zu exact RGB bytes after round trip.\n", sizeof pixels);
    return 0;
}
C
else
    : >"$work/checker/qoi.h"
    : >"$work/checker/codec-control.c"
fi
printf '%s\nInitial companion check\n' "$revision" >"$work/checker/expect.txt"
cat > "$work/checker/audit.sh" <<'SH'
set -eu
revision=$(head -n 1 expect.txt)
../engine/ravel-engine --json build-info >confirmation.txt
grep -F "\"revision\":\"$revision\"" confirmation.txt >/dev/null
cat expect.txt >>confirmation.txt
if test -s qoi.h; then
    cc -std=c11 -O2 codec-control.c -o qoi-control
    ./qoi-control >>confirmation.txt
fi
SH
for name in engine checker; do r "$name" init >/dev/null; done
mapfile -d '' files < <(cd "$work/engine" && find Cargo.toml Cargo.lock pipeline.toml rustc-remap.sh src tests -type f -print0)
commit engine 'Freeze exact Ravel source plus private build configuration' "${files[@]}"
commit checker 'Separate package and codec verification companion' expect.txt audit.sh codec-control.c qoi.h
r project project init self-host >/dev/null
r project project component add engine --repo "$work/engine" --mount engine >/dev/null
r project project component add checker --repo "$work/checker" --mount checker >/dev/null
first="$(r project project snapshot create | j snapshot.id)"
scope="ravel-self-host-$revision"
base="$(r project pipeline run pipeline.toml --snapshot "$first" --component engine --trusted-host --host-cache-scope "$scope")"
base_id="$(j run.id <<<"$base")"
test "$(j run.full_coverage <<<"$base")" = True
test "$(j run.state <<<"$base")" = succeeded
checker_head="$(r checker show @ | j id)"
change="$(r checker change create acceptance --description 'Update independent acceptance witness' | j change.current.id)"
printf '%s\nIndependent companion acceptance changed\n' "$revision" >"$work/checker/expect.txt"
selected="$(r checker change revise acceptance --expect "$change" --path expect.txt -m 'Freeze the revised acceptance witness' --author-name Fixture --author-email fixture@example.test | j revision.id)"
r project project change-set create acceptance --description 'Test a companion-only native Change' --base "$first" --select "checker=acceptance@$selected" >/dev/null
second="$(r project project change-set publish acceptance | j change_set.published)"
test "$(r checker show @ | j id)" = "$checker_head"
update="$(r project pipeline run pipeline.toml --snapshot "$second" --component engine --trusted-host --host-cache-scope "$scope")"
update_id="$(j run.id <<<"$update")"
test "$(j run.full_coverage <<<"$update")" = False
python3 -c 'import json,sys
r=json.load(sys.stdin)["run"]
assert r["history"]==sys.argv[1]
assert [(x["task"],x["producer"]) for x in r["task_replays"]]==[("build",sys.argv[2])]
assert [(x["task"],x["state"],x["exit_code"]) for x in r["attempts"] if x["task"]=="verify"]==[("verify","succeeded",0)]
' "$second" "$base_id" <<<"$update"
artifact() { r project pipeline artifacts "$1" --project | python3 -c 'import json,sys
print(next(x["artifact"]["id"] for x in json.load(sys.stdin)["artifacts"] if x["task"]=="build"))'; }
id="$(artifact "$base_id")"
test "$(artifact "$update_id")" = "$id"
fresh_control="$(r project pipeline run pipeline.toml --snapshot "$second" --component engine --trusted-host)"
control_id="$(j run.id <<<"$fresh_control")"
test "$(j run.full_coverage <<<"$fresh_control")" = True
control_artifact="$(artifact "$control_id")"
printf '{"first_fresh_artifact":"%s","second_fresh_artifact":"%s","exact_rebuild":%s,"control_run":"%s"}\n' "$id" "$control_artifact" "$([[ "$id" = "$control_artifact" ]] && printf true || printf false)" "$control_id"
test "$control_artifact" = "$id"
r project project artifact-lineage "$id" | python3 -c 'import json,sys
r=json.load(sys.stdin)["artifact_lineage"]
rows=[x for x in r["sources"] if x["history"]==sys.argv[1]]
assert len(rows)==1 and rows[0]["recorded_snapshot"]
assert any(x["name"]=="acceptance" and x["phase"]=="published" for x in rows[0]["change_sets"])
' "$second"
r project pipeline export-artifact "$id" --project --into "$work/exported" >/dev/null
if [[ -n "$qoi_pin" ]]; then
    receipt=$(r project pipeline artifacts "$update_id" --project | python3 -c 'import json,sys
print(next(x["artifact"]["id"] for x in json.load(sys.stdin)["artifacts"] if x["task"]=="verify"))')
    r project pipeline export-artifact "$receipt" --project --into "$work/codec-proof" >/dev/null
    grep -F 'Independent QOI codec: 768 exact RGB bytes after round trip.' "$work/codec-proof/confirmation.txt" >/dev/null
fi
r project project bundle "$second" --compact --into "$work/source.rvp" >/dev/null
for name in engine checker project; do mv "$work/$name" "$work/$name-offline"; done
"$bin" --at "$work" project restore "$work/source.rvp" --into "$work/restored" >/dev/null
test "$(r restored project snapshot show main | j snapshot.id)" = "$second"
r restored project doctor main --deep >/dev/null
if [[ -n "$qoi_pin" ]]; then
    r restored project workspace create restored-check --from "$second" >/dev/null
    r restored project workspace materialize restored-check --into "$work/materialized" >/dev/null
    git -C "$qoi" show "$qoi_pin:qoi.h" | cmp - "$work/materialized/checker/qoi.h"
fi
identity="$("$work/exported/ravel-engine" --json build-info)"
test "$(j revision <<<"$identity")" = "$revision"
printf '{"git_input":"%s","source_snapshot":"%s","fresh_run":"%s","incremental_run":"%s","artifact":"%s","artifact_bytes":%s,"source_archive_bytes":%s,"replayed_tasks":["build"],"fresh_tasks":["verify"],"sender_offline":true,"recorded_managed_change":true,"checker_branch_unchanged":true,"qoi_git_pin":"%s"}\n' \
   "$revision" "$second" "$base_id" "$update_id" "$id" "$(stat -c %s "$work/exported/ravel-engine")" "$(stat -c %s "$work/source.rvp")" "$qoi_pin"
