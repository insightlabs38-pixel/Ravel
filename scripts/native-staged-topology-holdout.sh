#!/usr/bin/env bash
set -euo pipefail
new="$(realpath "${1:?new Ravel binary}")"
old="$(realpath "${2:?pre-topology Ravel binary}")"
root="$(mktemp -d)"
trap 'rm -rf -- "$root"' EXIT
source="$(realpath "${3:?complete local QOI Git donor}")"
pin="${4:-97bacc86a9c4abf5a2d452102dc26546c4c670b9}"
test "$(sha256sum "$new" | cut -d' ' -f1)" != "$(sha256sum "$old" | cut -d' ' -f1)"
"$new" git import "$source" --from-commit "$pin" --preserve-signed --checkout --into "$root/native" >/dev/null
r() { "$new" --at "$root/native" "$@"; }
commit() { local bin="$1"; shift; "$bin" --at "$root/native" commit -m "$1" --author-name Fixture --author-email fixture@example.test; }
mkdir -p "$root/native/collapse/deep"
printf '%s' 'old file' > "$root/native/expand"
printf '%s' 'old nested file' > "$root/native/collapse/deep/leaf"
r add expand collapse/deep/leaf >/dev/null
commit "$new" "Prepare two shape changes" >/dev/null
id() { "$new" --json --at "$root/native" show @ | python3 -c 'import json,sys;print(json.load(sys.stdin)["id"])'; }
base=$(id)
r rm --cached expand collapse/deep/leaf >/dev/null
rm -f "$root/native/expand" "$root/native/collapse/deep/leaf"
rmdir "$root/native/collapse/deep" "$root/native/collapse"
mkdir "$root/native/expand"
printf '%s' 'new leaf' > "$root/native/expand/leaf"
printf '%s' 'new file' > "$root/native/collapse"
r add expand/leaf collapse >/dev/null
if commit "$old" "Try one topology commit" > "$root/old.log" 2>&1; then
    printf '%s\n' 'Old binary unexpectedly accepted the topology.' >&2
    exit 1
fi
test "$(id)" = "$base"
commit "$new" "Publish both exact topology changes" >/dev/null
test "$(id)" != "$base"
r verify --deep >/dev/null
r git export --algorithm sha1 --into "$root/reverse"
git -C "$root/reverse" fsck --strict
test "$(git -C "$root/reverse" show HEAD:expand/leaf)" = 'new leaf'
test "$(git -C "$root/reverse" show HEAD:collapse)" = 'new file'
git -C "$source" show "$pin:qoi.h" > "$root/original.h"
git -C "$root/reverse" show HEAD:qoi.h > "$root/reversed.h"
cmp "$root/original.h" "$root/reversed.h"
printf 'QOI history: old commit refused without moving ref; new one-commit expansion and collapse verified.\n'
