# Tutorial: ship an exact two-repository change

In this walkthrough, a site template and a greeting library have
independent histories. You will qualify a library change against
the unchanged site, publish the exact Snapshot, serve its output
locally, and recover it without either original repository. You do
not need a Git remote, Docker, a cloud account, or network access
outside loopback.

Use an installed Ravel with local trusted-host execution, a POSIX shell,
Python 3, and curl. These commands target Linux or macOS and use
`/bin/sh` as a trusted task shell. Keep the same terminal open between
sections so the captured IDs remain available. The tutorial creates an
empty disposable directory and does not touch an existing project.

```mermaid
flowchart TD
    L["Greeting repository"] --> P["Pinned Project candidate"]
    W["Site repository"] --> P
    P --> R["Fresh qualifying Run"]
    R --> S["Published Snapshot"]
    R --> A["Verified page artifact"]
    S --> O["Local rollout"]
    A --> O
    O --> B["Offline release backup"]
```

## 1. Commit the components independently

The `field` helper reads exact, machine-generated IDs so a later step
cannot accidentally select a different Run or Snapshot.

```sh
set -eu
work="$(mktemp -d)"
cd "$work"
export RAVEL_AUTHOR_NAME="Tutorial User"
export RAVEL_AUTHOR_EMAIL="tutorial@example.test"
field() {
  python3 -c '
import json, sys
value = json.load(sys.stdin)
for name in sys.argv[1].split("."):
    value = value[int(name)] if isinstance(value, list) else value[name]
print(value)
' "$1"
}

mkdir lib web review
ravel --at lib init
printf 'Hello, world.\n' > lib/greeting.txt
ravel --at lib add greeting.txt
ravel --at lib commit -m 'Start greeting library'

ravel --at web init
printf 'Ravel tutorial\n' > web/title.txt
cat > web/pipeline.toml <<'TOML'
schema = 1
name = "tutorial"
[[tasks]]
name = "page"
argv = ["/bin/sh", "-ec", "printf '<h1>%s</h1><p>%s</p>\\n' \"$(cat web/title.txt)\" \"$(cat lib/greeting.txt)\" > index.html"]
outputs = ["index.html"]
TOML
ravel --at web add title.txt pipeline.toml
ravel --at web commit -m 'Set up static page pipeline'
```

Neither repository knows which version of the other to use. The
pipeline will read mounted paths from the eventual composition,
not from its author’s current directory.

## 2. Establish a protected Project

The initial proposal pins both independent Commits. Its Manifest
requires a fresh successful Run of the exact pipeline before
publication. Here the trusted-host Run may execute the shell command
you wrote above. Do not grant that authority to source you have not
reviewed.

```sh
ravel --at review project init tutorial
ravel --at review project component add library --repo "$PWD/lib" --mount lib
ravel --at review project component add website --repo "$PWD/web" --mount web --requires library
pipeline="$(ravel --json --at web pipeline validate pipeline.toml | field pipeline)"
manifest="$(ravel --json --at review project manifest | field manifest_id)"
{
  printf 'required_pipeline = "%s"\n' "$pipeline"
  ravel --at review project manifest
} > policy.toml
ravel --at review project apply policy.toml --expect "$manifest"

bootstrap="$(ravel --json --at review project snapshot prepare | field intent.operation)"
baseline_run="$(ravel --json --at review pipeline run pipeline.toml \
  --proposal "$bootstrap" --component website --trusted-host | field run.id)"
ravel --at review project snapshot attest "$bootstrap" --run "$baseline_run"
ravel --at review project snapshot resume "$bootstrap"
baseline="$(ravel --json --at review project snapshot show main | field snapshot.id)"
printf 'Published the first exact Project Snapshot.\n'
```

The first Run is bound to a prepared Snapshot. The attestation allows
the exact candidate to become visible. Building from a branch name
after it moves would not provide the same evidence.

## 3. Carry one Change through CI and publication

Create a Change in the library, keep the site at its existing pin, and
prepare a Change Set. The first publish is supposed to fail. The script
checks that the old Snapshot remained published before it runs CI.

```sh
ravel --at lib change create warmer --description 'Change the greeting'
printf 'Hello, friend.\n' > lib/greeting.txt
ravel --at lib change revise warmer --path greeting.txt -m 'Use a warmer greeting'

ravel --at review project change-set create warm-page --description 'Publish the new greeting' \
  --base main --select library=warmer
proposal="$(ravel --json --at review project change-set prepare warm-page | field change_set.operation)"
if ravel --at review project change-set publish warm-page > refusal.txt 2>&1; then
  printf 'Unexpected unqualified publication.\n' >&2
  exit 1
fi
test "$(ravel --json --at review project snapshot show main | field snapshot.id)" = "$baseline"
printf 'Protected publication refused the unqualified Change Set.\n'

run="$(ravel --json --at review pipeline run pipeline.toml \
  --proposal "$proposal" --component website --trusted-host | field run.id)"
ravel --at review pipeline status "$run" --project
artifact="$(ravel --json --at review pipeline artifacts "$run" --project | field artifacts.0.artifact.id)"
ravel --at review pipeline export-artifact "$artifact" --project --into inspected
cat inspected/index.html
ravel --at review project snapshot attest "$proposal" --run "$run"
ravel --at review project change-set publish warm-page
published="$(ravel --json --at review project snapshot show main | field snapshot.id)"
test "$baseline" != "$published"
```

The Run ID and timing vary, but the task and page read:

```text
page: succeeded
<h1>Ravel tutorial</h1><p>Hello, friend.</p>
```

The artifact is a verified output of a Run, not a path to the current
checkout. The Project’s `main` and the library’s local `main` remain
different refs.

## 4. Serve the output and store an independent release

The release specification maps a successful task to a local static
service. This example chooses a loopback port and stops the server
after one request. For a normal foreground process, omit the request
bound and stop it when you are finished.

```sh
cat > release.toml <<'TOML'
schema = 1
migration = "none"
[[services]]
name = "site"
task = "page"
TOML
port="$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')"
ravel --at review project rollout init local --port "$port"
generation="$(ravel --json --at review project rollout promote local "$PWD/release.toml" \
  --snapshot "$published" --run "$run" | field generation.id)"
ravel --at review project rollout status local

server_pid=
stop_server() {
  if [ -n "$server_pid" ]; then
    kill "$server_pid" 2>/dev/null || :
    wait "$server_pid" 2>/dev/null || :
  fi
}
trap stop_server EXIT
ravel --at review project rollout serve local --requests 1 > serve.log 2>&1 &
server_pid=$!
curl --noproxy '*' --fail --silent --retry 4 --retry-connrefused \
  --retry-delay 1 --max-time 8 "http://127.0.0.1:$port/site/index.html" > served.html
wait "$server_pid"
server_pid=
cmp inspected/index.html served.html
ravel --at review project rollout trace local --deep > trace.txt

release="$(ravel --json --at review project rollout export-generation local \
  --generation "$generation" --body-bank --into "$PWD/historical-release" | field release_archive.id)"
ravel --at review project bundle-refs --compact --into "$PWD/project-backup"
```

The release archive stores the pinned source and verified output of
the generation. The Project backup stores the published composition
and its native source history. Neither archives a running process,
database, or unrelated workspace edits.

## 5. Verify and recover with the owners unavailable

Move only the disposable directories created by this tutorial. The
recovery commands use exact archive IDs and work with the original
Project, Runtime, and repository paths missing.

```sh
mkdir original-offline
mv lib web review original-offline/
ravel project verify-release-archive historical-release --expect "$release"
ravel project export-release-outputs historical-release --expect "$release" \
  --artifact "$artifact" --select index.html --into historical-output
cmp served.html historical-output/index.html
ravel project restore-refs project-backup --packed --into restored-review
test "$(ravel --json --at restored-review project snapshot show main | field snapshot.id)" = "$published"
ravel --at restored-review project doctor main --deep
printf 'Offline recovery verified the published Snapshot and exact served HTML.\n'
```

A successful restore proves the expected native closure and output
bytes are recoverable. It does not rerun the original build or create
new approval authority. See [backup and recovery](recovery.md),
[provenance](../reference/provenance.md), and the
[architecture boundaries](../reference/architecture.md) for those
distinctions.
