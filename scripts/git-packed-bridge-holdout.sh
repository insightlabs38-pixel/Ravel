#!/usr/bin/env bash
# Compare exact Git bridge targets on a real local Git history and its successor.
set -euo pipefail
if [[ $# != 5 ]]; then
    echo 'Usage: git-packed-bridge-holdout.sh BASE_RAVEL PACKED_RAVEL LOCAL_GIT BRANCH SCRATCH' >&2
    exit 2
fi
stock=$(realpath "$1")
trial=$(realpath "$2")
input=$(realpath "$3")
branch=$4
d=$(mktemp -d "$(realpath "$5")/ravel-packed-bridge.XXXXXX")
trap 'rm -rf -- "$d"' EXIT
format=$(git -C "$input" rev-parse --show-object-format)
git_after=$(git -C "$input" rev-parse "refs/heads/$branch")
git_before=$(git -C "$input" rev-parse "$git_after~1")
"$trial" --json git import "$input" --branch "$branch" --preserve-signed --compact-blobs --into "$d/native" >"$d/import.json"
native_before=$("$trial" --json --at "$d/native" show @~1 | jq -er .id)
native_after=$("$trial" --json --at "$d/native" show @ | jq -er .id)
for layout in loose packed; do
    if [[ "$layout" == loose ]]; then
        ravel=$stock; options=()
    else
        ravel=$trial; options=(--packed)
    fi
    dest="$d/$layout"
    git init -q --bare --object-format="$format" "$dest"
    bridge() {
        "$ravel" --json --at "$d/native" git bridge-push "$dest" --branch review "${options[@]}" "$@"
    }
    bridge --from "commit:$native_before" --expect-native "$native_before" --expect-absent >"$d/$layout-initial.json"
    test "$(git --git-dir="$dest" rev-parse refs/heads/review)" = "$git_before"
    du -s -B1 "$dest/objects" | cut -f1 >"$d/$layout-before-bytes"
    bridge --from "commit:$native_after" --expect-native "$native_after" --expect-git "$git_before" >"$d/$layout-final.json"
    test "$(git --git-dir="$dest" rev-parse refs/heads/review)" = "$git_after"
    git --git-dir="$dest" fsck --strict --no-dangling >&2
    du -s -B1 "$dest/objects" | cut -f1 >"$d/$layout-after-bytes"
done
test "$(jq -er .bridge.installed_objects "$d/loose-initial.json")" = "$(jq -er .bridge.installed_objects "$d/packed-initial.json")"
test "$(jq -er .bridge.installed_objects "$d/loose-final.json")" = "$(jq -er .bridge.installed_objects "$d/packed-final.json")"
test "$(jq -er .bridge.installed_pack "$d/packed-initial.json")" != "$(jq -er .bridge.installed_pack "$d/packed-final.json")"
jq -n --arg format "$format" --arg previous "$git_before" --arg successor "$git_after"  --argjson loose_before "$(cat "$d/loose-before-bytes")" --argjson loose_after "$(cat "$d/loose-after-bytes")"  --argjson packed_before "$(cat "$d/packed-before-bytes")" --argjson packed_after "$(cat "$d/packed-after-bytes")"  --slurpfile initial "$d/packed-initial.json" --slurpfile final "$d/packed-final.json"  '{git_format:$format,previous:$previous,successor:$successor,strict_fsck_both:true,
  allocated_object_bytes:{loose:[$loose_before,$loose_after],packed:[$packed_before,$packed_after]},
  first_exact_pack:$initial[0].bridge,missing_only_successor_pack:$final[0].bridge}'
