#!/usr/bin/env bash
# Reproducible local checkpoint; all writes are inside a fresh temp directory.
set -euo pipefail
binary="$(python3 -c 'import pathlib,sys;print(pathlib.Path(sys.argv[1]).resolve(strict=True))' "${1:-target/debug/ravel}")"
home="$(mktemp -d)"
pid=""
cleanup() {
    if [[ -n "$pid" ]]; then kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true; fi
    rm -rf -- "$home"
}
trap cleanup EXIT
mkdir "$home/app" "$home/assets" "$home/project"
json_path() {
    python3 -c 'import json,sys;value=json.load(sys.stdin)
for name in sys.argv[1].split("."): value=value[name]
print(value)' "$1"
}
app="$home/app"
assets="$home/assets"
project="$home/project"
pool="$home/pool"

"$binary" pool init "$pool" >/dev/null
"$binary" --at "$app" init --pool "$pool" >/dev/null
"$binary" --at "$assets" init --pool "$pool" >/dev/null
printf '%s\n' 'shared immutable content' > "$app/common"
cp "$app/common" "$assets/common"
printf '%s\n' '<h1>Ravel verified site</h1>' > "$app/page"
printf '%s\n' '<p>exact assets revision</p>' > "$assets/footer"
cat > "$app/pipeline.toml" <<'TOML'
schema=1
name='dogfood'
[[tasks]]
name='page'
argv=['/bin/sh','-c','cat app/page assets/footer > index.html']
outputs=['index.html']
TOML
"$binary" --at "$app" add common page pipeline.toml >/dev/null
"$binary" --at "$assets" add common footer >/dev/null
"$binary" --at "$app" commit -m 'Publish source' --author-name 'Example User' --author-email 'example@example.test' >/dev/null
"$binary" --at "$assets" commit -m 'Publish assets' --author-name 'Example User' --author-email 'example@example.test' >/dev/null
test "$("$binary" --json --at "$app" query 'ancestors(@)' | json_path query.total)" = 1

"$binary" --at "$project" project init dogfood >/dev/null
"$binary" --at "$project" project component add app --repo "$app" --mount app >/dev/null
"$binary" --at "$project" project component add assets --repo "$assets" --mount assets >/dev/null
snapshot="$("$binary" --json --at "$project" project snapshot create | json_path snapshot.id)"
printf '%s\n' '<h1>uncommitted working edit</h1>' > "$app/page"
run="$("$binary" --json --at "$project" pipeline run pipeline.toml --snapshot "$snapshot" --component app --trusted-host | json_path run.id)"

port="$(python3 -c 'import socket;s=socket.socket();s.bind(("127.0.0.1",0));print(s.getsockname()[1])')"
"$binary" --at "$project" deploy --project init sample --port "$port" >/dev/null
generation="$("$binary" --json --at "$project" deploy --project promote sample --run "$run" --task page | json_path generation.id)"
"$binary" --at "$project" deploy --project serve sample --requests 1 >"$home/supervisor.log" 2>&1 &
pid=$!
observed=""
for _ in {1..60}; do
    observed="$("$binary" --json --at "$project" deploy --project status sample | json_path deployment.serving)"
    [[ "$observed" == "$generation" ]] && break
    sleep .05
done
if [[ "$observed" != "$generation" ]]; then
    cat "$home/supervisor.log"
    exit 1
fi
curl -fsS --noproxy '*' --max-time 5 "http://127.0.0.1:$port/" >"$home/served"
wait "$pid"
pid=""
printf '%s\n' '<h1>Ravel verified site</h1>' '<p>exact assets revision</p>' >"$home/expected"
cmp "$home/expected" "$home/served"

"$binary" --at "$project" project bundle "$snapshot" --into "$home/project.ravel" >/dev/null
mv "$app" "$home/source-away"
mv "$assets" "$home/assets-away"
"$binary" project restore "$home/project.ravel" --into "$home/restore" --reference recovered >/dev/null
"$binary" --at "$home/restore" project workspace create restored --from recovered >/dev/null
"$binary" --at "$home/restore" project workspace materialize restored --into "$home/files" >/dev/null
cat "$home/files/app/page" "$home/files/assets/footer" >"$home/recovered"
cmp "$home/expected" "$home/recovered"
printf 'Verified Project %s: pinned Run %s, loopback generation %s, clean independent restore.\n' "$snapshot" "$run" "$generation"
