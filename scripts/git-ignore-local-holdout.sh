#!/usr/bin/env bash
# Apply exact committed ignore rules to disposable generated-file paths.
set -euo pipefail
test "$#" -eq 6 || { echo 'Usage: git-ignore-local-holdout.sh RAVEL QEMU_GIT QEMU_PIN RAVEL_GIT RAVEL_PIN SCRATCH' >&2; exit 2; }
bin=$(realpath "$1")
qemu=$(realpath "$2")
engine=$(realpath "$4")
root=$(mktemp -d "$(realpath "$6")/ravel-gitignore.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
run() {
    local label=$1 donor=$2 pin=$3
    shift 3
    local place="$root/$label"
    mkdir "$place"
    "$bin" --at "$place" init >/dev/null
    git -C "$place" init --quiet
    git -C "$donor" show "$pin:.gitignore" > "$place/.gitignore"
    printf ':gitignore\n' >"$place/.ravelignore"
    : >"$root/$label-expected"
    local example real_status
    for example in "$@"; do
        mkdir -p "$(dirname "$place/$example")"
        printf 'generated content\n' >"$place/$example"
        if git -C "$place" -c core.ignoreCase=false check-ignore --no-index --quiet -- "$example"; then
            continue
        else
            real_status=$?
            test "$real_status" -eq 1
            printf '%s\n' "$example" >>"$root/$label-expected"
        fi
    done
    LC_ALL=C sort -o "$root/$label-expected" "$root/$label-expected"
    "$bin" --json --at "$place" status >"$root/$label-status.json"
    jq -r '.paths[] | select(.working=="untracked").path' "$root/$label-status.json" |
       grep -Fx -f <(printf '%s\n' "$@") | LC_ALL=C sort | cmp - "$root/$label-expected"
    jq -cn --arg corpus "$label" --arg pin "$pin" --argjson paths "$#" \
       --argjson ordinary "$(wc -l <"$root/$label-expected")" \
       --argjson rules "$(wc -l <"$place/.gitignore")" \
       '{corpus:$corpus,git_pin:$pin,examined_generated_paths:$paths,git_rules_file_lines:$rules,
         ignored:($paths-$ordinary),untracked:$ordinary,independent_git_decisions_matched:true}'
}
run qemu "$qemu" "$3" config-host.mak sub/config-host.mak qemu-img sub/qemu-img \
    tests/test.4 tests/test.11 main-timestamp tests/native.log \
    scripts/qemu-guest-agent/fsfreeze-hook.d/allowed \
    scripts/test/fsfreeze-hook.d/not-allowed trace/generated-events.h trace/normal-events.h
run ravel "$engine" "$5" target/debug/build sub/target/debug/build source.log src/change.rs \
    '.ravel-progress.temporary' generated/pinned.bin 'docs/what to try.txt'
