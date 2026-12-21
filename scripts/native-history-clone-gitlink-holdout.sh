#!/usr/bin/env bash
# Accept exact native history even when a real Gitlink has no working binding.
set -euo pipefail
bin=$(realpath "$1"); ripgrep=$(realpath "$2"); git_pin=$3; qoi_pin=$4
root=$(mktemp -d)
trap 'rm -rf -- "$root"' EXIT
git init --quiet --bare --object-format=sha1 "$root/donor.git"
git -C "$root/donor.git" fetch --quiet --no-tags "$ripgrep" "$git_pin"
export GIT_INDEX_FILE="$root/disposable.index"
git -C "$root/donor.git" read-tree "$git_pin"
git -C "$root/donor.git" update-index --add --cacheinfo "160000,$qoi_pin,qualification-codec"
tree=$(git -C "$root/donor.git" write-tree)
export GIT_AUTHOR_DATE=2026-12-21T15:00:00Z GIT_COMMITTER_DATE=2026-12-21T15:00:00Z
native_git_tip=$(printf 'Exact qualification Gitlink\n' | git -C "$root/donor.git" \
  -c user.name=Fixture -c user.email=fixture@example.test commit-tree "$tree" -p "$git_pin")
unset GIT_INDEX_FILE
"$bin" git import "$root/donor.git" --from-commit "$native_git_tip" --into "$root/sender" >/dev/null
wanted=$("$bin" --json --at "$root/sender" show @ | jq -er .id)
"$bin" remote init "$root/bank" >/dev/null
"$bin" --at "$root/sender" remote push "$root/bank" --from @ --branch main >/dev/null
remote=()
if [[ -n "${RAVEL_S3_TEST_ENDPOINT:-}" ]]; then
  remote=("$bin" remote s3 --endpoint "$RAVEL_S3_TEST_ENDPOINT"
          --bucket "${RAVEL_S3_TEST_BUCKET:?use an isolated bucket}"
          --prefix "history-only/$(basename "$root")")
  "${remote[@]}" init >/dev/null
  "$bin" --at "$root/sender" "${remote[@]:1}" push --from @ --branch main >/dev/null
fi
mv "$root/sender" "$root/sender-offline"
mv "$root/donor.git" "$root/donor-offline.git"
deny() {
  destination=$1
  shift
  if "$@" --into "$destination" >"$root/denied.out" 2>"$root/denied.err"; then
    printf 'Unexpectedly exposed an unbound Gitlink checkout\n' >&2
    exit 1
  fi
  test ! -e "$destination"
}
check() {
  into=$1
  test -d "$into/.ravel"
  test "$(find "$into" -mindepth 1 -maxdepth 1 | wc -l)" = 1
  "$bin" --at "$into" verify --deep >/dev/null
  test "$("$bin" --json --at "$into" show @ | jq -er .id)" = "$wanted"
  "$bin" --at "$into" git export --packed --algorithm sha1 --into "$into.git" >/dev/null
  test "$(git -C "$into.git" rev-parse HEAD)" = "$native_git_tip"
  test "$(git -C "$into.git" rev-parse HEAD:qualification-codec)" = "$qoi_pin"
  git -C "$into.git" fsck --full --strict
  rm -rf -- "$into" "$into.git"
}
deny "$root/projected" "$bin" remote clone "$root/bank" --expect-head "$wanted"
for profile in auto loose packed; do
  style=()
  if [[ $profile != auto ]]; then style+=("--$profile"); fi
  "$bin" remote clone "$root/bank" --no-checkout --expect-head "$wanted" "${style[@]}" --into "$root/$profile" >/dev/null
  check "$root/$profile"
done
checked_s3=false
if (( ${#remote[@]} )); then
  deny "$root/s3-project" "${remote[@]}" clone --expect-head "$wanted"
  "${remote[@]}" clone --no-checkout --expect-head "$wanted" --into "$root/s3" >/dev/null
  check "$root/s3"
  "${remote[@]}" clone --no-checkout --expect-head "$wanted" --resume-dir "$root/parts" --into "$root/resumed" >/dev/null
  check "$root/resumed"
  checked_s3=true
fi
jq -n --arg baseline "$git_pin" --arg git "$native_git_tip" --arg commit "$wanted" \
  --arg gitlink "$qoi_pin" --argjson provider "$checked_s3" \
  '{original_ripgrep_pin:$baseline,git_commit_with_qoi_gitlink:$git,native_commit:$commit,
    exact_qoi_gitlink:$gitlink,materialized_clone_correctly_refused:true,
    no_worktree_published_on_refusal:true,sender_offline:true,filesystem_loose_automatic_and_packed:true,
    resumed_and_unstaged_s3_history:$provider,git_fsck_strict:true}'
