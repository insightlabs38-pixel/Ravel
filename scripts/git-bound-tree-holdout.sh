#!/usr/bin/env bash
set -euo pipefail
ravel="$(realpath "${1:?exact Ravel executable}")"
donor="$(realpath "${2:?local complete QOI Git donor}")"
pin="${3:-97bacc86a9c4abf5a2d452102dc26546c4c670b9}"
root="$(mktemp -d)"
trap 'rm -rf -- "$root"' EXIT
git init --quiet --object-format=sha1 --initial-branch=main "$root/origin"
g() { git -C "$root/origin" -c user.name=Fixture -c user.email=fixture@example.test -c commit.gpgSign=false "$@"; }
printf '%s\n' 'native application source' > "$root/origin/app-note"
printf '[submodule "qoi"]\n\tpath = deps/qoi\n\turl = ../../untouched-configuration\n' > "$root/origin/.gitmodules"
g add app-note .gitmodules
g update-index --add --cacheinfo "160000,$pin,deps/qoi"
g commit --quiet -m 'Pin an explicitly supplied independent dependency'
r() { "$ravel" --json --at "$root/native" "$@"; }
"$ravel" git import "$root/origin" --preserve-gitlinks --into "$root/native" >/dev/null
mv "$root/origin" "$root/origin-offline"
r git materialize --bind "deps/qoi=$donor" --into "$root/plain" > "$root/projection.json"
git -C "$donor" show "$pin:qoi.h" > "$root/qoi.h"
cmp "$root/qoi.h" "$root/plain/deps/qoi/qoi.h"
cmp "$root/origin-offline/app-note" "$root/plain/app-note"
cmp "$root/origin-offline/.gitmodules" "$root/plain/.gitmodules"
test ! -e "$root/plain/deps/qoi/.git"
test ! -e "$root/native/deps/qoi"
python3 - "$root/projection.json" "$pin" <<'PY'
import json,sys
x=json.load(open(sys.argv[1]))['materialized']
assert x['bindings'][0]['git_commit']==sys.argv[2]
assert x['bindings'][0]['path']=='deps/qoi'
assert x['files']==10
assert x['decoded_donor_bytes']>0
print(json.dumps(x,sort_keys=True))
PY
