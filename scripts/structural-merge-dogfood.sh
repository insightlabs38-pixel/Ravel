#!/usr/bin/env bash
# Public real ancestry, with controlled unrelated and topology edits in disposable clones.
set -euo pipefail
if [[ $# != 4 ]]; then
    echo "usage: $0 OLD_RAVEL NEW_RAVEL RIPGREP_BARE SCRATCH" >&2
    exit 2
fi
old=$(realpath "$1")
new=$(realpath "$2")
donor=$(realpath "$3")
root=$(mktemp -d "$4/ravel-shape-merge.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
git clone --quiet --no-local --no-tags --single-branch --branch compat-holdout "$donor" "$root/git"
g() { git -C "$root/git" -c user.name=Fixture -c user.email=fixture@example.invalid -c commit.gpgSign=false "$@"; }
test "$(g rev-parse HEAD)" = 4ee6dbe422f05025a26388a8a863ba4b99e43bb7
g rm --quiet HomebrewFormula  # Historical link remains; probe worktree contains regular files.
mkdir -- "$root/git/z-merge-collapse"
printf 'old file\n' >"$root/git/z-merge-expand"
printf 'old directory entry\n' >"$root/git/z-merge-collapse/file"
g add -A -- z-merge-expand z-merge-collapse
g commit --quiet -m 'Create exact topology controls'
g switch --quiet -c topology
rm -- "$root/git/z-merge-expand" "$root/git/z-merge-collapse/file"
rmdir -- "$root/git/z-merge-collapse"
printf 'new collapsed file\n' >"$root/git/z-merge-collapse"
mkdir -- "$root/git/z-merge-expand"
for i in {001..192}; do
    dir="$root/git/z-merge-expand/part-$i"
    mkdir -- "$dir"
    printf 'exact %s\n' "$i" >"$dir/item"
done
printf '#!/bin/sh\n' >"$root/git/z-merge-expand/exec"
chmod +x "$root/git/z-merge-expand/exec"
g add -A -- z-merge-expand z-merge-collapse
g commit --quiet -m 'Expand and collapse both ordinary tracked shapes'
git_source=$(g rev-parse HEAD)
g switch --quiet compat-holdout
printf 'independent edit\n' >"$root/git/z-merge-independent"
g add -- z-merge-independent
g commit --quiet -m 'Independent active-side change'
git_active=$(g rev-parse HEAD)
native="$root/native"
"$old" --at "$root" git import "$root/git" --into "$native" >/dev/null
"$old" --at "$native" materialize --into "$root/materialized" >/dev/null
cp -a -- "$root/materialized/." "$native/"
author=(--message 'Merge exact independent changes' --author-name Fixture --author-email fixture@example.invalid)
if "$old" --at "$native" merge topology "${author[@]}" >"$root/old.log" 2>&1; then
    echo 'old merge unexpectedly applied the topology' >&2; exit 1
fi
grep -q 'file/directory transitions require explicit handling' "$root/old.log"
test "$(cat "$native/z-merge-expand")" = 'old file'
mkdir -- "$native/z-merge-collapse/local-only"
if "$new" --at "$native" merge topology "${author[@]}" >"$root/foreign.log" 2>&1; then
    echo 'merge would consume an untracked directory' >&2; exit 1
fi
test -d "$native/z-merge-collapse/local-only"
test "$(cat "$native/z-merge-expand")" = 'old file'
rmdir -- "$native/z-merge-collapse/local-only"
printf 'unrelated untracked bytes\n' >"$native/retained.txt"
(ulimit -n 96; "$new" --at "$native" merge topology "${author[@]}") >/dev/null
test "$(cat "$native/z-merge-collapse")" = 'new collapsed file'
test "$(cat "$native/z-merge-expand/part-192/item")" = 'exact 192'
test "$(cat "$native/z-merge-independent")" = 'independent edit'
test "$(cat "$native/retained.txt")" = 'unrelated untracked bytes'
test -x "$native/z-merge-expand/exec"
"$new" --at "$native" verify --deep >/dev/null
"$new" --at "$native" git export --into "$root/export" >/dev/null
git --git-dir="$root/export" fsck --strict >/dev/null
test "$(git --git-dir="$root/export" rev-parse refs/heads/topology)" = "$git_source"
test "$(git --git-dir="$root/export" log -1 --format=%P refs/heads/compat-holdout)" = "$git_active $git_source"
g merge --quiet --no-edit topology
test "$(git --git-dir="$root/export" rev-parse 'refs/heads/compat-holdout^{tree}')" = "$(g rev-parse 'HEAD^{tree}')"
printf 'Exact independent Git/result tree, %s commits, 192 sibling directories, 96 FDs, dirty refusal retained\n' "$(g rev-list --count HEAD)"
