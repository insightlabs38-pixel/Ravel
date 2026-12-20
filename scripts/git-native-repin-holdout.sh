#!/usr/bin/env bash
# Repin an independent real Git component without changing its refs or the active native checkout.
set -euo pipefail
test "$#" -eq 4 || { echo 'Usage: git-native-repin-holdout.sh RAVEL REAL_BARE_GIT EXACT_DONOR_COMMIT SCRATCH' >&2; exit 2; }
ravel=$(realpath "$1")
upstream=$(realpath "$2")
wanted=$3
root=$(mktemp -d "$(realpath "$4")/ravel-repin-gitlink.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
export GIT_AUTHOR_NAME=Fixture GIT_AUTHOR_EMAIL=fixture@example.test
export GIT_COMMITTER_NAME="$GIT_AUTHOR_NAME" GIT_COMMITTER_EMAIL="$GIT_AUTHOR_EMAIL"
git clone --no-hardlinks --bare --quiet -- "$upstream" "$root/donor"
format=$(git -C "$root/donor" rev-parse --show-object-format)
test "$(git -C "$root/donor" rev-parse "$wanted^{commit}")" = "$wanted"
old=$(git -C "$root/donor" rev-parse "$wanted^")
git -C "$root/donor" for-each-ref >"$root/donor.refs"
git init --quiet --object-format="$format" --initial-branch=main "$root/parent"
printf 'Native host application configuration\n' >"$root/parent/base.txt"
printf '[submodule "qoi"]\n path = components/vendor/qoi\n url = ./explicit-donor-only\n' >"$root/parent/.gitmodules"
git -C "$root/parent" add base.txt .gitmodules
git -C "$root/parent" update-index --add --cacheinfo "160000,$old,components/vendor/qoi"
git -C "$root/parent" commit --quiet -m 'Record exact independent image component'
parent=$(git -C "$root/parent" rev-parse HEAD)
r() { "$ravel" --json --at "$root/native" "$@"; }
"$ravel" git import "$root/parent" --into "$root/native" --preserve-gitlinks >/dev/null
mv "$root/parent" "$root/parent-offline"
base=$(r show @|jq -er .id)
r branch review --from @ >/dev/null
printf 'local staged content\n' >"$root/native/local"
r add local >/dev/null
printf 'different dirty local content\n' >"$root/native/local"
r git repin-link components/vendor/qoi --branch review --expect-native "$base" \
  --expect-link "$old" --donor "$root/donor" --commit "$wanted" -m 'Review new QOI pin' \
  --author-name Fixture --author-email fixture@example.test >"$root/receipt"
test "$(r show @|jq -er .id)" = "$base"
grep -qx 'different dirty local content' "$root/native/local"
test ! -e "$root/native/components/vendor/qoi"
git -C "$root/donor" for-each-ref | cmp - "$root/donor.refs"
r git materialize branch:review --bind "components/vendor/qoi=$root/donor" --into "$root/selected" >/dev/null
git -C "$root/donor" show "$wanted:qoi.h" | cmp - "$root/selected/components/vendor/qoi/qoi.h"
mv "$root/donor" "$root/donor-offline"
r git export --algorithm "$format" --into "$root/restored-git" >/dev/null
git -C "$root/restored-git" fsck --full --strict >/dev/null
test "$(git -C "$root/restored-git" rev-parse refs/heads/review^)" = "$parent"
test "$(git -C "$root/restored-git" diff-tree --no-commit-id --name-only -r refs/heads/review)" = components/vendor/qoi
test "$(git -C "$root/restored-git" ls-tree refs/heads/review components/vendor/qoi | awk '{print $1,$2,$3}')" = "160000 commit $wanted"
jq -ec '{updated:.gitlink_update, source_qoi_bytes_verified:true, donor_refs_unchanged:true,
    reverse_git_with_donor_offline:true, only_gitlink_changed:true, active_workspace_unchanged:true}' "$root/receipt"
