#!/usr/bin/env bash
# Verify both Git ref stores at a caller-admitted count with independent Git fsck.
set -euo pipefail
test "$#" -eq 4 || {
    echo 'Usage: git-wide-ref-budget-holdout.sh RAVEL QOI_GIT PIN SCRATCH' >&2; exit 2;
}
bin=$(realpath "$1")
git_repo=$(realpath "$2")
pin=$(git -C "$git_repo" rev-parse --verify "$3^{commit}")
parent=$(git -C "$git_repo" rev-parse "$pin^")
root=$(mktemp -d "$(realpath "$4")/ravel-wide-git-refs.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
n=${RAVEL_GIT_WIDE_EXTRA_REFS:-12101}
[[ "$n" =~ ^[1-9][0-9]{3,5}$ ]]
count=$((1+n))
admit=$((count+7))
deny() {
    if "$@" >"$root/refused.out" 2>"$root/refused.err"; then
        echo "Unexpected ref admission: $*" >&2; exit 1
    fi
    grep -Ei 'ref count|reference count' "$root/refused.err" >/dev/null
}
env GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null git init --bare --initial-branch=main --ref-format=reftable "$root/source.git" -q
git -C "$root/source.git" fetch --quiet --no-tags "$git_repo" "$pin"
git -C "$root/source.git" update-ref refs/heads/main "$pin"
python3 - "$n" "$pin" "$parent" <<'PY' | git -C "$root/source.git" update-ref --stdin
import sys
n, head, prior = int(sys.argv[1]), sys.argv[2], sys.argv[3]
for i in range(n):
    namespace = "tags" if i % 7 == 0 else "heads"
    print(f"create refs/{namespace}/cohort-{i % 91:02}/pick-{i:06} {head if i % 3 else prior}")
PY
git -C "$root/source.git" for-each-ref --format='%(refname) %(objectname)' >"$root/original"
test "$(wc -l <"$root/original")" -eq "$count"
if (( count > 10000 )); then
    deny "$bin" git import "$root/source.git" --reftable --into "$root/default-native"
    test ! -e "$root/default-native"
fi
deny "$bin" git import "$root/source.git" --reftable --ref-budget "$((count-1))" --into "$root/under-native"
test ! -e "$root/under-native"
"$bin" --json git import "$root/source.git" --reftable --ref-budget "$admit" --preserve-signed \
    --preserve-encoding --compact-blobs --group-metadata --into "$root/native" >"$root/import.json"
mv "$root/source.git" "$root/source-offline.git"
"$bin" --at "$root/native" verify --deep >/dev/null
if (( count > 10000 )); then
    deny "$bin" --at "$root/native" git export --packed --into "$root/default-export"
    test ! -e "$root/default-export"
fi
deny "$bin" --at "$root/native" git export --packed --reftable --ref-budget "$((count-1))" --into "$root/under-export"
test ! -e "$root/under-export"
for layout in files reftable; do
    args=()
    if [[ "$layout" == reftable ]]; then args+=(--reftable); fi
    (
        ulimit -n 512
        "$bin" --json --at "$root/native" git export --algorithm sha1 --packed --durable "${args[@]}" \
            --ref-budget "$admit" --into "$root/returned-$layout.git"
    ) >"$root/export-$layout.json"
    git -C "$root/returned-$layout.git" for-each-ref --format='%(refname) %(objectname)' |cmp - "$root/original"
    test "$(git -C "$root/returned-$layout.git" rev-parse HEAD)" = "$pin"
    git -C "$root/returned-$layout.git" fsck --strict --full 2>"$root/fsck-$layout"
    if [[ "$layout" == reftable ]]; then git -C "$root/returned-$layout.git" refs verify --strict; fi
done
"$bin" --json git import "$root/returned-files.git" --ref-budget "$admit" --preserve-signed --preserve-encoding \
    --into "$root/from-files" >"$root/files.json"
for type in branches tags mapped_objects; do
    test "$(jq -r ".import.$type" "$root/import.json")" = "$(jq -r ".import.$type" "$root/files.json")"
done
test "$("$bin" --json --at "$root/from-files" show @ |jq -er .id)" = \
     "$("$bin" --json --at "$root/native" show @ |jq -er .id)"
jq -cn --arg git "$pin" --argjson count "$count" --argjson budget "$admit" \
    --slurpfile source "$root/import.json" \
    '{source_pin:$git,total_refs:$count,admitted_refs:$budget,branches:$source[0].import.branches,
      tags:$source[0].import.tags,mapped_objects:$source[0].import.mapped_objects,
      exact_both_git_ref_formats:true,source_offline:true,strict_fsck:true,
      no_under_budget_publication:true,export_fd_limit:512}'
