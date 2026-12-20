#!/usr/bin/env bash
set -euo pipefail
bin=$(realpath "${1:?exact Ravel CLI required}")
source=$(realpath "${2:?local Git source required}")
tip="${3:?exact Git Commit required}"
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
algorithm=$(git -C "$source" rev-parse --show-object-format)
git init --quiet --bare --initial-branch=main --object-format="$algorithm" "$scratch/source"
git -C "$scratch/source" fetch --quiet --no-tags "$source" "$tip:refs/heads/main"
test "$(git -C "$scratch/source" rev-parse HEAD)" = "$tip"
ref=main
expected=$(git -C "$scratch/source" rev-list --count HEAD)
git -C "$scratch/source" ls-tree -r HEAD | awk '$1=="160000"' > "$scratch/before"
test "$(wc -l < "$scratch/before")" -gt 0
"$bin" --json git import "$scratch/source" --branch "$ref" --preserve-gitlinks --preserve-signed --into "$scratch/native" > "$scratch/import.json"
mv "$scratch/source" "$scratch/source-offline"
"$bin" --json --at "$scratch/native" verify --deep > "$scratch/native-verify.json"
"$bin" --json --at "$scratch/native" git gitlinks > "$scratch/gitlinks.json"
"$bin" --json --at "$scratch/native" git export --algorithm "$algorithm" --into "$scratch/returned" > "$scratch/export.json"
test "$(git -C "$scratch/returned" rev-parse HEAD)" = "$tip"
test "$(git -C "$scratch/returned" rev-list --count HEAD)" -eq "$expected"
git -C "$scratch/returned" ls-tree -r HEAD | awk '$1=="160000"' > "$scratch/after"
cmp "$scratch/before" "$scratch/after"
git -C "$scratch/returned" fsck --strict > "$scratch/git-fsck.out" 2>&1
python3 - "$scratch" "$tip" "$expected" "$algorithm" <<'PY'
import json, sys
from pathlib import Path
p=Path(sys.argv[1])
pins=json.loads((p/'gitlinks.json').read_text())['gitlinks']
expected={r.split('\t',1)[1]:r.split()[2] for r in (p/'before').read_text().splitlines()}
assert {row['path']:row['commit'] for row in pins}==expected
assert {row['algorithm'] for row in pins}=={sys.argv[4]}
imported=json.loads((p/'import.json').read_text())['import']
print(json.dumps({'git_format':sys.argv[4],'preserved_signed_commits':imported['preserved_signed_commits'],'git_tip':sys.argv[2],'history_commits':int(sys.argv[3]),'gitlink_pins':len(pins),'git_fsck_strict':True,'source_offline':True,'dependencies_never_cloned':True},sort_keys=True))
PY
