#!/usr/bin/env bash
# Rehearse fresh filesystem and optional isolated S3 checkout on real ripgrep.
set -euo pipefail
bin=$(realpath "$1")
source=$(realpath "$2")
pin=$3
root=$(mktemp -d)
trap 'rm -rf -- "$root"' EXIT
"$bin" git import "$source" --from-commit "$pin" --compact-blobs --group-metadata \
  --into "$root/native" >/dev/null
tip=$("$bin" --json --at "$root/native" show @ | jq -er .id)
"$bin" remote init "$root/bank" >/dev/null
"$bin" --at "$root/native" remote push "$root/bank" --from @ --branch main >/dev/null
remote=()
if [[ -n "${RAVEL_S3_TEST_ENDPOINT:-}" ]]; then
  remote=("$bin" remote s3 --endpoint "$RAVEL_S3_TEST_ENDPOINT"
          --bucket "${RAVEL_S3_TEST_BUCKET:?pass an isolated fixture bucket}"
          --prefix "checked-ripgrep/$(basename "$root")")
  "${remote[@]}" init >/dev/null
  "$bin" --at "$root/native" "${remote[@]:1}" push --from @ --branch main >/dev/null
fi
mv "$root/native" "$root/native-offline"
check() {
  path=$1
  test -L "$path/HomebrewFormula"
  test "$(readlink "$path/HomebrewFormula")" = pkg/brew
  git -C "$source" show "$pin:pkg/brew/ripgrep-bin.rb" | cmp - "$path/HomebrewFormula/ripgrep-bin.rb"
  test "$("$bin" --json --at "$path" show @ | jq -er .id)" = "$tip"
  "$bin" --at "$path" verify --deep >/dev/null
}
"$bin" remote clone "$root/bank" --branch main --expect-head "$tip" --loose --into "$root/plain" >/dev/null
"$bin" remote clone "$root/bank" --branch main --expect-head "$tip" --packed --into "$root/packed" >/dev/null
check "$root/plain"
check "$root/packed"
s3=false
if (( ${#remote[@]} )); then
  "${remote[@]}" clone --branch main --expect-head "$tip" --into "$root/s3" >/dev/null
  "${remote[@]}" clone --branch main --expect-head "$tip" --resume-dir "$root/s3-parts" --into "$root/s3-resumed" >/dev/null
  check "$root/s3"
  check "$root/s3-resumed"
  s3=true
fi
jq -n --arg git "$pin" --arg tip "$tip" --argjson provider "$s3" \
  '{git_pin:$git,exact_commit:$tip,physical_directory_link:true,matched_independent_git_bytes:true,
    source_owner_offline:true,loose_and_packed_filesystem_clone:true,direct_and_resumed_s3_clone:$provider}'
