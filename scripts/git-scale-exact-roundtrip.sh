#!/usr/bin/env bash
# Full exact-Git migration: all bodies stay local, target never reused.
set -euo pipefail
test "$#" -ge 4 || {
    echo 'Usage: git-scale-exact-roundtrip.sh RAVEL LOCAL_GIT EXACT_REVISION NEW_SCRATCH [IMPORT_FLAGS ...]' >&2
    exit 2
}
bin=$(realpath "$1")
git_source=$(realpath "$2")
rev=$3
target=$4
shift 4
mkdir -- "$target"
d=$(realpath "$target")
git -C "$git_source" rev-parse --verify "$rev^{commit}" >"$d/exact-tip"
cp -ar "$git_source" "$d/source.git"
tip=$(cat "$d/exact-tip")
git -C "$d/source.git" rev-list --parents "$tip" >"$d/source.parents"
algorithm=$(git -C "$d/source.git" rev-parse --show-object-format)
"$bin" --json build-info >"$d/binary.json"
sha256sum "$bin" >"$d/binary.sha256"
stage() {
    local phase=$1; shift
    local result=0
    printf 'Starting %s at %s\n' "$phase" "$(date -u +%FT%TZ)"
    { time timeout --kill-after=10 "${RAVEL_SCALE_BUDGET:-1800}" "$@"; }         >"$d/$phase.stdout" 2>"$d/$phase.stderr" || result=$?
    printf '%s\n' "$result" >"$d/$phase.exit"
    if (( result != 0 )); then cat "$d/$phase.stderr" >&2; return "$result"; fi
    printf 'Finished %s at %s\n' "$phase" "$(date -u +%FT%TZ)"
}
stage import "$bin" --json git import "$d/source.git" --from-commit "$tip" \
    --preserve-signed --preserve-gitlinks --preserve-encoding --preserve-device-names "$@" --into "$d/native"
test -d "$d/native"
mv "$d/source.git" "$d/source-offline.git"
stage verify "$bin" --json --at "$d/native" verify --deep
du -sB1 "$d/native/.ravel/pool" >"$d/physical-bytes"
stage export "$bin" --at "$d/native" git export --preserve-device-names --algorithm "$algorithm" --into "$d/returned.git"
test "$(git -C "$d/returned.git" rev-parse HEAD)" = "$tip"
git -C "$d/returned.git" rev-list --parents HEAD >"$d/returned.parents"
cmp "$d/source.parents" "$d/returned.parents"
stage fsck git -C "$d/returned.git" fsck --strict
sha256sum "$d/"{source.parents,returned.parents}
wc -l "$d/source.parents"
