#!/usr/bin/env bash
# Pin and rehearse a real detached worktree after relocating the entire linked layout.
set -euo pipefail
test "$#" -eq 4 || { echo 'Usage: git-linked-check-holdout.sh RAVEL COMPLETE_GIT HEAD_PIN SCRATCH' >&2; exit 2; }
ravel=$(realpath "$1")
source=$(realpath "$2")
chosen=$(git -C "$source" rev-parse --verify "$3^{commit}")
pin=$(git -C "$source" rev-parse --verify "$chosen~3^{commit}")
root=$(mktemp -d "$(realpath "$4")/ravel-linked-check.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
mkdir "$root/original" "$root/verify"
git clone -q --no-local --bare "$source" "$root/original/common"
git -C "$root/original/common" worktree add -q --relative-paths --detach     "$root/original/linked" "$pin"
mv "$root/original" "$root/moved"
test "$(git -C "$root/moved/linked" rev-parse HEAD)" = "$pin"
test ! -e "$root/original"
touched="$root/moved/linked/rehearsal-untracked"
printf 'keep this dirty file unchanged
' >"$touched"
r() { "$ravel" --json --at "$root" "$@"; }
if r git check "$root/moved/linked" --from-commit "$pin" --scratch "$root/verify" >"$root/refused" 2>"$root/why"; then exit 1; fi
if r git check "$root/moved/linked" --linked-common "$root/moved/common"     --from-commit "$chosen" --scratch "$root/verify" >"$root/refused" 2>"$root/why"; then exit 1; fi
grep -q 'not detached at the exact requested Commit' "$root/why"
r git check "$root/moved/linked" --linked-common "$root/moved/common"     --from-commit "$pin" --scratch "$root/verify" --packed --preserve-signed     --preserve-gitlinks --preserve-encoding >"$root/linked"
r git check "$root/moved/common" --from-commit "$pin" --packed     --scratch "$root/verify" --preserve-signed --preserve-gitlinks --preserve-encoding >"$root/direct"
test -z "$(ls -A "$root/verify")"
test "$(git -C "$root/moved/linked" rev-parse HEAD)" = "$pin"
test "$(cat "$touched")" = 'keep this dirty file unchanged'
jq -ecn --arg pin "$pin" --arg other "$chosen" --slurpfile linked "$root/linked"     --slurpfile direct "$root/direct" '
  select($linked[0] == $direct[0] and $linked[0].check.exact_input_commit == $pin and
      $linked[0].check.exact_ref_roundtrip and $linked[0].check.selection.branches == 1 and
      $linked[0].check.selection.tags == 0)
  | {exact_detached_commit:$pin,nonmatching_commit_refused:$other,
     relocated_relative_worktree:true,same_as_direct_object_check:true,
     original_source_unchanged:true,scratch_clean:true,proof:$linked[0].check}'
