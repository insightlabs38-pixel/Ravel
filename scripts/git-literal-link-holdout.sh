#!/usr/bin/env bash
# Compare an actual Git history with Git's independent non-symlink checkout.
set -euo pipefail
test "$#" -eq 4 || { echo "Usage: $0 RAVEL GIT_SOURCE GIT_PIN SCRATCH" >&2; exit 2; }
bin=$(realpath "$1"); gitrepo=$(realpath "$2"); pin=$(git -C "$gitrepo" rev-parse --verify "$3^{commit}")
root=$(mktemp -d "$(realpath "$4")/ravel-literal-link.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
mkdir "$root/gold"
GIT_INDEX_FILE="$root/index" git -C "$gitrepo" --work-tree="$root/gold" read-tree "$pin"
GIT_INDEX_FILE="$root/index" git -C "$gitrepo" --work-tree="$root/gold" -c core.symlinks=false -c core.autocrlf=false checkout-index --all
"$bin" git import "$gitrepo" --from-commit "$pin" --preserve-signed --preserve-encoding --compact-blobs --into "$root/source" >/dev/null
"$bin" --json --at "$root/source" materialize @ --literal-links --into "$root/literal" >"$root/literal.json"
diff -qr --no-dereference "$root/gold" "$root/literal"
test -z "$(find "$root/literal" -type l -print -quit)"
"$bin" --at "$root/source" git export --into "$root/reverse.git" >/dev/null
git -C "$root/reverse.git" fsck --strict --no-dangling >/dev/null
test "$(git -C "$root/reverse.git" rev-parse refs/heads/main)" = "$pin"
outer=$(git -C "$gitrepo" ls-tree -r "$pin" | grep -c '^120000 ')
test "$outer" -gt 0
jq -ec --arg git "$pin" --argjson links "$outer" \
  'select(.literal_link_export.literal_links==$links) | {git_revision:$git,files:.literal_link_export.files,literal_links:$links,
  exact_regular_bytes_match_git:true,physical_links_created:false,exact_typed_history_roundtrip_fsck:true}' "$root/literal.json"
