#!/usr/bin/env bash
# Local-only real-history fixture. Both repository writes are in a new temp directory.
set -euo pipefail
if [ "$#" -ne 5 ]; then
    echo "usage: $0 OLD_RAVEL NEW_RAVEL SOURCE_REPO SOURCE_REF SCRATCH" >&2
    exit 2
fi
old=$(realpath "$1")
new=$(realpath "$2")
source=$(realpath "$3")
ref=$4
root=$(mktemp -d "$5/ravel-topology-dogfood.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
git clone --quiet --no-local --no-tags --single-branch --branch "$ref" "$source" "$root/git"
fixture="$root/git"
g() { git -C "$fixture" "$@"; }
g config user.name 'Checkout fixture'
g config user.email fixture@example.test
test ! -e "$fixture/z-ravel-topology-fixture"
printf 'old regular file\n' >"$fixture/z-ravel-topology-fixture"
mkdir -- "$fixture/z-ravel-collapse-fixture"
printf 'old directory entry\n' >"$fixture/z-ravel-collapse-fixture/tracked"
g add -- z-ravel-topology-fixture z-ravel-collapse-fixture
g commit --quiet -m 'Add regular checkout control'
git_incumbent=$(g rev-parse HEAD)
g switch --quiet -c topology
rm -- "$fixture/z-ravel-topology-fixture"
mkdir -p "$fixture/z-ravel-topology-fixture/deep"
printf 'new independent text\n' >"$fixture/z-ravel-topology-fixture/text"
printf '#!/bin/sh\n' >"$fixture/z-ravel-topology-fixture/deep/run"
chmod +x "$fixture/z-ravel-topology-fixture/deep/run"
printf 'ordinary sibling\n' >"$fixture/z-ravel-topology-fixture-"
# Make sibling directories outnumber the allowed open handles. The
# operation must not keep one descriptor per pending subtree.
for i in {001..192}; do
    dir="$fixture/z-ravel-topology-fixture/wide-$i"
    mkdir -- "$dir"
    printf 'entry %s\n' "$i" >"$dir/item"
done
rm -- "$fixture/z-ravel-collapse-fixture/tracked"
rmdir -- "$fixture/z-ravel-collapse-fixture"
printf 'new collapsed file\n' >"$fixture/z-ravel-collapse-fixture"
g add -A -- z-ravel-topology-fixture z-ravel-topology-fixture- z-ravel-collapse-fixture
g commit --quiet -m 'Expand regular file into nested tree'
g switch --quiet "$ref"
test "$(g rev-parse HEAD)" = "$git_incumbent"
ix=$(g rev-list --count HEAD)
test "$ix" -ge 100
native="$root/native"
"$old" --at "$root" git import "$fixture" --into "$native" >/dev/null
"$old" --at "$native" materialize --into "$root/materialized" >/dev/null
cp -a -- "$root/materialized/." "$native/"
relative=z-ravel-topology-fixture
test "$(cat "$native/$relative")" = 'old regular file'
if "$old" --at "$native" switch topology >"$root/old.out" 2>"$root/old.err"; then
    echo 'incumbent unexpectedly accepted the topology transition' >&2; exit 1
fi
grep -q 'file/directory transitions require explicit handling' "$root/old.err"
test "$(cat "$native/$relative")" = 'old regular file'
printf 'unrelated untracked work\n' >"$native/local-only.txt"
(ulimit -n 96; "$new" --at "$native" switch topology) >"$root/new.out"
test "$(cat "$native/$relative/text")" = 'new independent text'
test "$(cat "$native/$relative-")" = 'ordinary sibling'
test -x "$native/$relative/deep/run"
test "$(cat "$native/$relative/deep/run")" = '#!/bin/sh'
test "$(cat "$native/local-only.txt")" = 'unrelated untracked work'
test "$(cat "$native/$relative/wide-192/item")" = 'entry 192'
test "$(cat "$native/z-ravel-collapse-fixture")" = 'new collapsed file'
"$new" --at "$native" verify --deep >/dev/null
mkdir -- "$native/$relative/local-only"
if "$new" --at "$native" switch "$ref" >"$root/reverse.out" 2>"$root/reverse.err"; then
    echo 'reverse topology would swallow an untracked directory' >&2; exit 1
fi
test -d "$native/$relative/local-only"
test "$(cat "$native/$relative/text")" = 'new independent text'
rmdir -- "$native/$relative/local-only"
(ulimit -n 96; "$new" --at "$native" switch "$ref") >/dev/null
test "$(cat "$native/$relative")" = 'old regular file'
test "$(cat "$native/local-only.txt")" = 'unrelated untracked work'
test ! -e "$native/$relative-"
test "$(cat "$native/z-ravel-collapse-fixture/tracked")" = 'old directory entry'
"$new" --at "$native" verify --deep >/dev/null
printf 'Real Git history (%s commits before expansion): exact round trip and stable refusal\n' "$ix"
