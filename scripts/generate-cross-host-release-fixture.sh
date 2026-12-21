#!/usr/bin/env bash
# Construct a tiny verified Linux release whose pinned native Windows commands
# produce the same exact bytes without external tools or a source checkout.
set -euo pipefail
test "$#" -eq 2 || { echo 'Usage: generate-cross-host-release-fixture.sh RAVEL NEW_FIXTURE_DIRECTORY' >&2; exit 2; }
bin=$(realpath "$1")
destination=$(realpath -m "$2")
test ! -e "$destination"
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
for part in app data project; do mkdir "$scratch/$part"; done
r() { local context="$1"; shift; "$bin" --json --at "$scratch/$context" "$@"; }
r app init >/dev/null
r data init >/dev/null
cat >"$scratch/app/pipeline.toml" <<'TOML'
schema=1
name='cross-host-release'
isolated_jobs=2
[[tasks]]
name='prepare'
argv=['/bin/sh','-ec','cp deps/data/page.txt prepared.txt']
argv_by_platform.windows=['powershell','-NoLogo','-NoProfile','-NonInteractive','-Command',"[System.IO.File]::Copy((Join-Path (Get-Location) 'deps/data/page.txt'), (Join-Path (Get-Location) 'prepared.txt'))"]
outputs=['prepared.txt']
[[tasks]]
name='page'
needs=['prepare']
argv=['/bin/sh','-ec','cp prepared.txt index.html']
argv_by_platform.windows=['powershell','-NoLogo','-NoProfile','-NonInteractive','-Command',"[System.IO.File]::Copy((Join-Path (Get-Location) 'prepared.txt'), (Join-Path (Get-Location) 'index.html'))"]
outputs=['index.html']
[[tasks]]
name='other'
argv=['/bin/sh','-ec','cp deps/data/other.txt index.html']
argv_by_platform.windows=['powershell','-NoLogo','-NoProfile','-NonInteractive','-Command',"[System.IO.File]::Copy((Join-Path (Get-Location) 'deps/data/other.txt'), (Join-Path (Get-Location) 'index.html'))"]
outputs=['index.html']
TOML
printf 'same bytes from independent archives\r\n' >"$scratch/data/page.txt"
printf 'independent service\r\n' >"$scratch/data/other.txt"
r app add pipeline.toml >/dev/null
r data add page.txt other.txt >/dev/null
for part in app data; do
    r "$part" commit -m 'Portable offline release fixture' --author-name Fixture --author-email fixture@example.test >/dev/null
done
r project project init cross-host >/dev/null
r project project component add app --repo "$scratch/app" --mount app >/dev/null
r project project component add data --repo "$scratch/data" --mount deps/data >/dev/null
snapshot=$(r project project snapshot create | jq -er '.snapshot.id')
run=$(r project pipeline run pipeline.toml --snapshot "$snapshot" --component app --trusted-host |
    jq -er 'select(.run.state=="succeeded" and .run.full_coverage and .run.native_programs.os=="linux") | .run.id')
cat >"$scratch/routes.toml" <<'TOML'
schema=1
migration='none'
[[services]]
name='page'
task='page'
[[services]]
name='other'
task='other'
TOML
r project project rollout init example --port 27711 >/dev/null
r project project rollout promote example "$scratch/routes.toml" --snapshot "$snapshot" --run "$run" >/dev/null
release=$(r project project rollout status example | jq -er '.rollout.desired')
mkdir "$destination"
r project project rollout export-generation example --generation "$release" --into "$destination/archive"     --body-bank | jq '.release_archive | {id, snapshot, run}' >"$destination/receipt.json"
"$bin" --json project verify-release-archive "$destination/archive"     --expect "$(jq -er '.id' "$destination/receipt.json")" >/dev/null
