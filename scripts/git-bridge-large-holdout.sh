#!/usr/bin/env bash
# Exact local bridge handoff of a real large file used only as inert Blob data.
set -euo pipefail
test "$#" -eq 4 || { echo 'Usage: git-bridge-large-holdout.sh RAVEL FILE SCRATCH sha1|sha256' >&2; exit 2; }
bin=$(realpath "$1")
payload=$(realpath "$2")
root=$(mktemp -d "$(realpath "$3")/ravel-bridge-large.XXXXXX")
alg=$4
trap 'rm -rf -- "$root"' EXIT
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
export GIT_AUTHOR_NAME=Fixture GIT_COMMITTER_NAME=Fixture
export GIT_AUTHOR_EMAIL=fixture@example.test GIT_COMMITTER_EMAIL=fixture@example.test
export GIT_AUTHOR_DATE='1760000100 +0000' GIT_COMMITTER_DATE='1760000100 +0000'
bytes=$(wc -c <"$payload")
test "$bytes" -gt 67108864
git init -q --initial-branch=main --object-format="$alg" "$root/sender"
cp "$payload" "$root/sender/payload"
git -C "$root/sender" add payload
git -C "$root/sender" -c commit.gpgSign=false commit -qm 'Frozen payload'
tip=$(git -C "$root/sender" rev-parse HEAD)
blob=$(git -C "$root/sender" rev-parse HEAD:payload)
"$bin" --json git import "$root/sender" --from-commit "$tip" --large-blob-budget "$bytes" --into "$root/native" >"$root/import.json"
native=$("$bin" --json --at "$root/native" git map "$tip" | python3 -c 'import json,sys; print(json.load(sys.stdin)["native"])')
mv "$root/sender" "$root/sender-offline"
git init -q --bare --initial-branch=main --object-format="$alg" "$root/target.git"
cmd=("$bin" --json --at "$root/native" git bridge-push "$root/target.git" --branch main --expect-native "$native")
if "${cmd[@]}" --expect-absent --large-blob-budget "$((bytes - 1))" >"$root/refused"; then
    echo 'An under-budget operation was accepted.' >&2; exit 1
fi
test -z "$(git -C "$root/target.git" for-each-ref)"
"${cmd[@]}" --expect-absent --large-blob-budget "$bytes" --plan >"$root/planned.json"
test -z "$(git -C "$root/target.git" for-each-ref)"
"${cmd[@]}" --expect-absent --large-blob-budget "$bytes" >"$root/published.json"
test "$(git -C "$root/target.git" rev-parse HEAD)" = "$tip"
test "$(git -C "$root/target.git" rev-parse HEAD:payload)" = "$blob"
git -C "$root/target.git" cat-file blob "$blob" | cmp "$payload" -
git -C "$root/target.git" repack -ad
"${cmd[@]}" --expect-git "$tip" --large-blob-budget "$bytes" >"$root/retry.json"
git -C "$root/target.git" fsck --strict
python3 - "$root" "$tip" "$blob" "$bytes" "$alg" <<'PY'
import json, sys
from pathlib import Path
root = Path(sys.argv[1])
load = lambda key: json.loads((root / f"{key}.json").read_text())["bridge"]
plan, published, retry = (load(key) for key in ("planned", "published", "retry"))
assert not plan["published"] and published["published"] and not retry["published"]
assert retry["action"] == "unchanged" and retry["installed_objects"] == 0
assert plan["git_tip"] == published["git_tip"] == retry["git_tip"] == sys.argv[2]
print(json.dumps({"git_tip": sys.argv[2], "blob_id": sys.argv[3], "logical_bytes": int(sys.argv[4]),
                  "algorithm": sys.argv[5], "budget_and_preview_fail_closed": True,
                  "exact_packed_retry": True, "strict_fsck_and_body_compare": True,
                  "sender_offline": True}, sort_keys=True))
PY
