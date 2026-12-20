#!/usr/bin/env bash
# Exact SHA-1 or SHA-256 probe over real application bytes, never executes them.
set -euo pipefail
ravel="$(realpath "${1:?RAVEL EXECUTABLE}")"
one="$(realpath "${2:?FIRST REAL ASSET}")"
two="$(realpath "${3:?SECOND REAL ASSET}")"
format="${4:-sha1}"
root="$(mktemp -d)"
trap 'rm -rf -- "$root"' EXIT
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
length=$(($(wc -c <"$one") + $(wc -c <"$two")))
test "$length" -gt 67108864
git init --quiet --initial-branch=main --object-format="$format" "$root/git"
oid="$(cat "$one" "$two" | git -C "$root/git" hash-object -w --stdin)"
git -C "$root/git" update-index --add --cacheinfo "100644,$oid,big.bin"
git -C "$root/git" -c 'user.name=Fixture' -c user.email=fixture@example.test     -c commit.gpgsign=false commit --quiet -m 'Retain real opaque application bytes'
git -C "$root/git" repack -ad
tip="$(git -C "$root/git" rev-parse HEAD)"
if [[ -x /usr/bin/time ]]; then
  timed() { local file="$1"; shift; /usr/bin/time -f '%M' -o "$file" "$@"; }
else
  timed() { local file="$1"; shift; : >"$file"; "$@"; }
fi
timed "$root/import-rss" "$ravel" --json git import "$root/git" --into "$root/native" --large-blob-budget "$length" >"$root/import.json"
"$ravel" --at "$root/native" verify --deep >/dev/null
packed_bytes="$(find "$root/git/.git/objects/pack" -type f -name '*.pack' -printf '%s\n' | awk '{sum+=$1} END{print sum}')"
mv "$root/git" "$root/source-offline"
timed "$root/export-rss" "$ravel" --at "$root/native" --json git export --algorithm "$format" --into "$root/back" --large-blob-budget "$length" >"$root/export.json"
test "$(git -C "$root/back" rev-parse HEAD)" = "$tip"
test "$(git -C "$root/back" rev-parse HEAD:big.bin)" = "$oid"
test "$(git -C "$root/back" cat-file -s "$oid")" = "$length"
test "$(cat "$one" "$two" | sha256sum | cut -d' ' -f1)" = "$(git -C "$root/back" cat-file blob "$oid" | sha256sum | cut -d' ' -f1)"
git -C "$root/back" fsck --strict >/dev/null
python3 - "$root" "$format" "$tip" "$oid" "$length" "$packed_bytes" <<'PY'
import json,sys
from pathlib import Path
root=Path(sys.argv[1])
rss=lambda op: int((root/f"{op}-rss").read_text().strip() or "0") or None
print(json.dumps({"algorithm":sys.argv[2],"commit":sys.argv[3],"blob":sys.argv[4],
  "logical_bytes":int(sys.argv[5]),"input_pack_bytes":int(sys.argv[6]),
  "gnu_time_max_rss_kib_import":rss("import"),"gnu_time_max_rss_kib_export":rss("export"),
  "independent_content_and_fsck_verified":True,"sender_offline":True},sort_keys=True))
PY
