#!/usr/bin/env bash
# Publish an exact native proposal into a real working Git repository.
set -euo pipefail
if [[ $# != 3 ]]; then
    echo 'Usage: git-working-review-holdout.sh RAVEL LOCAL_GIT SCRATCH' >&2
    exit 2
fi
export GIT_OPTIONAL_LOCKS=0
ravel=$(realpath "$1")
source=$(realpath "$2")
d=$(mktemp -d "$(realpath "$3")/ravel-working-git-review.XXXXXX")
trap 'rm -rf -- "$d"' EXIT
git clone -q --no-hardlinks "$source" "$d/git"
branch=$(git -C "$d/git" symbolic-ref --short HEAD)
git -C "$d/git" worktree add -q -b other-review "$d/linked"
base=$(git -C "$d/git" rev-parse HEAD)
"$ravel" git import "$d/git" --branch "$branch" --preserve-signed --into "$d/native" --checkout >/dev/null
printf 'untracked bytes one\n' >"$d/git/local-only"
printf 'untracked bytes two\n' >"$d/linked/local-only"
sha256sum "$d/git/.git/"{HEAD,index} "$d/git/.git/worktrees/linked/"{HEAD,index} \
    "$d/git/local-only" "$d/linked/local-only" >"$d/preflight"
cd "$d/native"
review=refs/ravel/review/qoi/demo
pin() {
    "$ravel" --json show @ | jq -er .id
}
push_review() {
    "$ravel" --json git bridge-push "$d/git" --review-ref qoi/demo --packed --expect-native "$(pin)" "$@"
}
push_review --expect-absent >"$d/initial.json"
test "$(git -C "$d/git" rev-parse "$review")" = "$base"
printf 'native review content\n' >artifact-review.txt
"$ravel" add artifact-review.txt >/dev/null
"$ravel" commit -m "Independent native review" --author-name Fixture --author-email fixture@example.test >/dev/null
push_review --expect-git "$base" >"$d/review.json"
jq -e --arg review "$review" '.bridge.published and .bridge.review_ref == $review and .bridge.installed_objects > 0' "$d/review.json" >/dev/null
git -C "$d/git" show "$review:artifact-review.txt" | cmp artifact-review.txt -
sha256sum --check --status "$d/preflight"
test "$(git -C "$d/git" rev-parse HEAD)" = "$base"
test "$(git -C "$d/linked" rev-parse HEAD)" = "$base"
git -C "$d/git" fsck --strict --no-dangling >&2
jq -n --slurpfile old "$d/initial.json" --slurpfile new "$d/review.json" \
  '{creation:$old[0].bridge,advance:$new[0].bridge,
    strict_fsck:true,checkout_control_and_local_bytes_unchanged:true}'
