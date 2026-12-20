#!/usr/bin/env bash
# A real ripgrep history with a directory symlink at the pinned tip.
set -euo pipefail
ravel=$(realpath "${1:?ravel binary}")
ripgrep=$(realpath "${2:?local ripgrep Git repository}")
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
root=$(mktemp -d "$PWD/.ravel-ripgrep-links.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
pin=$(git -C "$ripgrep" rev-parse HEAD)
git -C "$ripgrep" show "$pin:HomebrewFormula" > "$root/expected-link"
git -C "$ripgrep" rev-list --count "$pin" > "$root/commits"
"$ravel" --json git import "$ripgrep" --from-commit "$pin" --preserve-signed --preserve-encoding --compact-blobs     --checkout --checkout-safe-links --into "$root/native" > "$root/import.json"
test "$(readlink "$root/native/HomebrewFormula")" = "$(cat "$root/expected-link")"
test -d "$root/native/HomebrewFormula"
"$ravel" --json --at "$root/native" status > "$root/clean.json"
jq -e '.paths == []' "$root/clean.json" >/dev/null
"$ravel" --json --at "$root/native" git export --packed --into "$root/exported" >"$root/export.json"
test "$(git -C "$root/exported" rev-parse refs/heads/main)" = "$pin"
git -C "$root/exported" fsck --strict >"$root/fsck.log"
test "$(git -C "$root/exported" show refs/heads/main:HomebrewFormula)" = "$(cat "$root/expected-link")"
jq -n --arg pin "$pin" --arg text "$(cat "$root/expected-link")" --argjson ancestors "$(cat "$root/commits")"     '{ripgrep_git_tip:$pin,retained_git_commits:$ancestors,link:"HomebrewFormula",link_text:$text,initial_status_clean:true,packed_git_exact_tip_and_link:true,git_fsck_strict_pass:true}'
