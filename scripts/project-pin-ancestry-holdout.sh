#!/usr/bin/env bash
# Independent Git ancestry check against published native Snapshot compositions.
set -euo pipefail
test "$#" -eq 4 || { echo "Usage: $0 RAVEL QOI_GIT QOI_PIN SCRATCH" >&2; exit 2; }
bin=$(realpath "$1"); gitrepo=$(realpath "$2"); pin=$(git -C "$gitrepo" rev-parse --verify "$3^{commit}")
root=$(mktemp -d "$(realpath "$4")/ravel-contains-commit.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
r() { local at=$1; shift; "$bin" --json --at "$root/$at" "$@"; }
mapfile -t sequence < <(git -C "$gitrepo" rev-list --first-parent --max-count=64 "$pin" | tac)
merge=$(git -C "$gitrepo" rev-list --first-parent --merges --max-count=14 "$pin" | tail -1)
base=$(git -C "$gitrepo" rev-parse "$merge^2")
mkdir "$root/project" "$root/control"
r . git import "$gitrepo" --from-commit "$pin" --preserve-signed --preserve-encoding --into "$root/qoi" >/dev/null
r control init >/dev/null
printf 'unrelated component\n' >"$root/control/file"
r control add file >/dev/null
r control commit -m 'Unrelated component' --author-name Fixture --author-email fixture@example.test >/dev/null
r project project init ancestor-holdout >/dev/null
r project project component add qoi --repo "$root/qoi" --mount qoi >/dev/null
r project project component add control --repo "$root/control" --mount control >/dev/null
native_base=$(r qoi git map "$base" |jq -er .native)
last=
first=
wins=0
non=0
: >"$root/expected"
for gitpin in "${sequence[@]}"; do
    native=$(r qoi git map "$gitpin" |jq -er .native)
    flags=(--pin "qoi=commit:$native")
    if [[ -n $last ]]; then flags+=(--expect "$last"); fi
    last=$(r project project snapshot create "${flags[@]}" | jq -er .snapshot.id)
    if [[ -z $first ]]; then first=$last; fi
    if git -C "$gitrepo" merge-base --is-ancestor "$base" "$gitpin"; then
        printf '%s\n' "$last" >>"$root/expected"
        ((++wins))
    else
        ((++non))
    fi
done
test "$wins" -gt 0 && test "$non" -gt 0
sort "$root/expected" >"$root/expected.sorted"
query="contains_commit(qoi,$native_base,ancestors($last))"
r project project snapshot query "$query" --limit 100 >"$root/query.json"
jq -er '.query.snapshots[].id' <"$root/query.json" | sort |cmp - "$root/expected.sorted"
jq -e --argjson expected "$wins" '.query.total==$expected' "$root/query.json" >/dev/null
r project project snapshot fork old-control --from "$first" >/dev/null
r project project snapshot query "$query" --limit 100 |cmp - "$root/query.json"
jq -cn --arg git_tip "$pin" --arg side_parent "$base" --arg merge "$merge" \
  --argjson scanned "${#sequence[@]}" --argjson yes "$wins" --argjson no "$non" \
  '{qoi_git_tip:$git_tip,wanted_native_second_parent_git_id:$side_parent,merge_git:$merge,published_snapshots:$scanned,
  contains:$yes,does_not_contain:$no,exact_set_matches_independent_git:true,project_ref_creation_leaves_exact_query_unchanged:true}'
