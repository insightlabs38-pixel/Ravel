#!/usr/bin/env bash
# Compare identical sealed archives and exact recovered trees across two implementations.
set -euo pipefail
old=$(realpath "${1:?BASELINE_RAVEL}")
new=$(realpath "${2:?CURRENT_RAVEL}")
repo=$(realpath "${3:?RAVEL_SOURCE_GIT}")
pin=$(git -C "$repo" rev-parse "${4:?EXACT_SOURCE_COMMIT}")
side=$(realpath "${5:?COMPANION_GIT_SOURCE}")
payload=$(realpath "${6:?VERIFIED_RAVEL_BINARY_PACKAGE}")
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
mkdir "$tmp"/{engine,companion,project,verification-scratch}
sha256sum "$old" "$new"
test "$(sha256sum "$old" | cut -d' ' -f1)" != "$(sha256sum "$new" | cut -d' ' -f1)"
git -C "$repo" archive "$pin" Cargo.toml Cargo.lock src | tar -xf - -C "$tmp/engine"
git -C "$side" archive HEAD | tar -xf - -C "$tmp/companion"
cp -- "$payload" "$tmp/engine/verified-engine.tar.gz"
r() { local context="$1"; shift; "$old" --json --at "$tmp/$context" "$@"; }
j() { python3 -c 'import json,sys; x=json.load(sys.stdin)
for p in sys.argv[1].split("."): x=x[int(p)] if isinstance(x,list) else x[p]
print(x)' "$1"; }
cat >"$tmp/engine/pipeline.toml" <<'TOML'
schema=1
name='release-verification'
[[tasks]]
name='build'
argv=['/bin/sh','-ec','test -s engine/verified-engine.tar.gz && test -s companion/README.md && sha256sum engine/verified-engine.tar.gz > index.html']
outputs=['index.html']
TOML
for name in engine companion; do
  r "$name" init >/dev/null
  mapfile -d '' files < <(cd "$tmp/$name" && find . -type f ! -path './.ravel/*' -printf '%P\0')
  r "$name" add "${files[@]}" >/dev/null
  r "$name" commit -m 'Independent source holdout' --author-name Fixture --author-email fixture@example.test >/dev/null
done
r project project init verified-holdout >/dev/null
r project project component add engine --repo "$tmp/engine" --mount engine >/dev/null
r project project component add companion --repo "$tmp/companion" --mount companion >/dev/null
snapshot="$(r project project snapshot create | j snapshot.id)"
run="$(r project pipeline run pipeline.toml --snapshot "$snapshot" --component engine --trusted-host | j run.id)"
cat >"$tmp/route.toml" <<'TOML'
schema=1
migration='none'
[[services]]
name='site'
task='build'
TOML
r project project rollout init local --port 27548 >/dev/null
r project project rollout promote local "$tmp/route.toml" --snapshot "$snapshot" --run "$run" >/dev/null
generation="$(r project project rollout status local | j rollout.desired)"
archive="$(r project project rollout export-generation local --generation "$generation" --body-bank --into "$tmp/archive" | j release_archive.id)"
printf 'source=%s companion=%s archive=%s encoded_bytes=%s\n' "$pin" "$(git -C "$side" rev-parse HEAD)" "$archive" "$(stat -c %s "$tmp/archive/source.rvp")"
for item in engine companion project; do mv "$tmp/$item" "$tmp/$item-offline"; done
arms=(old new new old old new)
if [[ "${RAVEL_HOLDOUT_SETUP_ONLY:-0}" == 1 ]]; then arms=(old); fi
for variant in "${arms[@]}"; do
    bin="${!variant}"
    mkdir "$tmp/current"
    python3 - "$bin" "$tmp" "$archive" "$variant" <<'PYCODE'
import json, os, resource, subprocess, sys, time
from pathlib import Path
binary, root, archive, arm = sys.argv[1:]
root = Path(root)
scratch = root / "verification-scratch"
config = dict(os.environ, TMPDIR=str(scratch))
start = time.monotonic_ns()
largest = 0
with (root / "current/receipt").open("wb") as output:
    child = subprocess.Popen([
        binary, "--json", "project", "verify-release-archive",
        str(root / "archive"), "--expect", archive,
        "--restore-project", str(root / "current/restored"),
    ], env=config, stdout=output)
    while child.poll() is None:
        try:
            largest = max(largest, sum(p.stat().st_size for p in scratch.glob(".ravel-verify-release-*/source.rvp")))
        except FileNotFoundError:
            pass
        time.sleep(0.002)
    assert child.returncode == 0
result = resource.getrusage(resource.RUSAGE_CHILDREN)
print(json.dumps(dict(arm=arm, elapsed_ms=(time.monotonic_ns()-start)//1_000_000,
                      max_rss_kib=result.ru_maxrss, copied_capsule_peak_bytes=largest)))
PYCODE
    if [[ ! -f "$tmp/expected" ]]; then cp "$tmp/current/receipt" "$tmp/expected"; fi
    cmp "$tmp/expected" "$tmp/current/receipt"
    "$bin" --json --at "$tmp/current/restored" project doctor "$snapshot" --deep >/dev/null
    "$bin" --json --at "$tmp/current/restored" project workspace create proof --from "$snapshot" >/dev/null
    "$bin" --json --at "$tmp/current/restored" project workspace materialize proof --into "$tmp/current/view" >/dev/null
    diff -qr --exclude .ravel "$tmp/engine-offline" "$tmp/current/view/engine"
    diff -qr --exclude .ravel "$tmp/companion-offline" "$tmp/current/view/companion"
    rm -rf -- "$tmp/current"
done
