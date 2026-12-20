#!/usr/bin/env bash
# A packed stress layer on a genuine library history, with >1M distinct Git Blobs.
set -euo pipefail
test "$#" -eq 4 || { echo 'Usage: git-million-object-holdout.sh RAVEL REAL_GIT BASE_COMMIT SCRATCH' >&2; exit 2; }
ravel=$(realpath "$1")
reference=$(realpath "$2")
base=$3
root=$(mktemp -d "$(realpath "$4")/ravel-git-million.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
rows=${RAVEL_GRAPH_HOLDOUT_OBJECTS:-1001000}
budget=$((rows + 10000))
git clone --quiet --bare --no-hardlinks -- "$reference" "$root/source"
algo=$(git -C "$root/source" rev-parse --show-object-format)
test "$(git -C "$root/source" rev-parse "$base^{commit}")" = "$base"
python3 - "$base" "$rows" <<'PY' | git -C "$root/source" fast-import --quiet
import sys
base, size = sys.argv[1], int(sys.argv[2])
out = sys.stdout.buffer
message = b"Reproducible broad object graph on an actual library history"
out.write(f"commit refs/heads/million-objects\ncommitter Fixture <fixture@example.test> 1760000010 +0000\ndata {len(message)}\n".encode())
out.write(message + f"\nfrom {base}\n".encode())
for index in range(size):
    path = f"scale/{index >> 10:04x}/{index & 1023:04x}.bin"
    body = f"Distinct object {index:010d}\n".encode()
    out.write(f"M 100644 inline {path}\ndata {len(body)}\n".encode())
    out.write(body + b"\n")
out.write(b"\ndone\n")
PY
tip=$(git -C "$root/source" rev-parse refs/heads/million-objects)
git -C "$root/source" fsck --full --strict >/dev/null
r() { "$ravel" --json --at "$root/native" "$@"; }
"$ravel" --json git import "$root/source" --from-commit "$tip" --preserve-signed \
  --compact-blobs --group-metadata --object-budget "$budget" --into "$root/native" >"$root/import"
mv "$root/source" "$root/source-offline"
if (( rows > 1000000 )); then
    if r verify --deep >"$root/default" 2>"$root/default-err"; then exit 1; fi
    grep -q 'work budget' "$root/default-err"
fi
r verify --deep --object-budget "$budget" >"$root/verify"
r git export --algorithm "$algo" --packed --object-budget "$budget" --into "$root/restored" >"$root/export"
git -C "$root/restored" fsck --full --strict >/dev/null
test "$(git -C "$root/restored" rev-parse HEAD)" = "$tip"
test "$(git -C "$root/restored" rev-parse HEAD^)" = "$base"
restored_count=$(git -C "$root/restored" ls-tree -r HEAD:scale|wc -l)
test "$restored_count" -eq "$rows"
jq -cn --arg git_base "$base" --arg git_tip "$tip" --argjson count "$rows" --argjson budget "$budget" \
  --slurpfile imp "$root/import" --slurpfile proof "$root/verify" --slurpfile exp "$root/export" '
 {git_base:$git_base,git_tip:$git_tip,generated_blobs:$count,approved_object_budget:$budget,
  translated_git_objects:$imp[0].import.mapped_objects, native_graph:$proof[0].verification.objects,
  reverse_objects:$exp[0].export.objects, input_offline:true, exact_git_fsck:true,
  default_verify_refused:($count>1000000)}'
