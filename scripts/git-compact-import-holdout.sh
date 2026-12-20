#!/usr/bin/env bash
# Compare physical storage with the exact same immutable Git input.
set -euo pipefail
test "$#" -ge 4 || { echo 'Usage: git-compact-import-holdout.sh RAVEL GIT_REPOSITORY REVISION SCRATCH [GIT_IMPORT_FLAGS ...]' >&2; exit 2; }
bin=$(realpath "$1")
source=$(realpath "$2")
tip=$(git -C "$source" rev-parse --verify "$3^{commit}")
root=$(mktemp -d "$(realpath "$4")/ravel-compact-import.XXXXXX")
shift 4
trap 'rm -rf -- "$root"' EXIT
algorithm=$(git -C "$source" rev-parse --show-object-format)
commits=$(git -C "$source" rev-list --count "$tip")
layouts=(loose compact)
if [[ "${RAVEL_INCLUDE_GROUPED:-0}" == 1 ]]; then layouts+=(grouped); fi
for layout in "${layouts[@]}"; do
    opts=()
    if [[ "$layout" != loose ]]; then opts+=(--compact-blobs); fi
    if [[ "$layout" == grouped ]]; then opts+=(--group-metadata); fi
    TIMEFORMAT='%R'
    {
        time "$bin" --json git import "$source" --from-commit "$tip" \
            --preserve-signed --preserve-encoding --preserve-gitlinks \
            "${opts[@]}" "$@" --into "$root/$layout" \
            >"$root/$layout.json" 2>"$root/$layout.error"
    } 2>"$root/$layout.time" || { cat "$root/$layout.error" >&2; exit 1; }
    "$bin" --json --at "$root/$layout" verify --deep >"$root/$layout.verify"
    "$bin" --json --at "$root/$layout" git map "$tip" >"$root/$layout.tip"
done
git -C "$source" rev-list --parents "$tip" >"$root/original.parents"
for layout in "${layouts[@]}"; do cmp "$root/loose.tip" "$root/$layout.tip"; done
bare_opts=()
for flag in "$@"; do
    if [[ "$flag" == --preserve-device-names ]]; then bare_opts+=("$flag"); fi
done
for layout in "${layouts[@]}"; do
    if [[ "$layout" == loose ]]; then continue; fi
    "$bin" --at "$root/$layout" git export --algorithm "$algorithm" --into "$root/$layout.git" "${bare_opts[@]}" >/dev/null
    test "$(git -C "$root/$layout.git" rev-parse HEAD)" = "$tip"
    git -C "$root/$layout.git" rev-list --parents HEAD >"$root/$layout.parents"
    cmp "$root/original.parents" "$root/$layout.parents"
    git -C "$root/$layout.git" fsck --strict >/dev/null
done
python3 - "$root" "$algorithm" "$tip" "$commits" "${layouts[@]}" <<'PY'
import json, sys
from pathlib import Path
root = Path(sys.argv[1])
records = {}
for mode in sys.argv[5:]:
    sizes, allocated, count = 0, 0, 0
    for path in (root / mode / ".ravel" / "pool").rglob("*"):
        if path.is_file():
            meta = path.stat()
            count += 1
            sizes += meta.st_size
            allocated += meta.st_blocks * 512
    report = json.loads((root / f"{mode}.json").read_text())["import"]
    result = json.loads((root / f"{mode}.verify").read_text())["verification"]
    records[mode] = {"allocated_bytes": allocated, "stored_file_bytes": sizes, "physical_files": count,
                     "import_seconds": float((root / f"{mode}.time").read_text()),
                     "mapped_objects": report["mapped_objects"], "compact_packs": report["compact_packs"],
                     "grouped_metadata": report.get("grouped_metadata"), "verified": result}
assert records["loose"]["mapped_objects"] == records["compact"]["mapped_objects"]
assert records["compact"]["compact_packs"] > 0
for record in records.values():
    assert record["verified"] == records["loose"]["verified"]
    assert record["mapped_objects"] == records["loose"]["mapped_objects"]
print(json.dumps({"algorithm": sys.argv[2], "git_tip": sys.argv[3], "git_commits": int(sys.argv[4]),
                  "dry_run": False, "native_tip_equal": True, "git_ordered_parents_equal": True, "git_fsck_strict": True, "layouts": records},
                 sort_keys=True))
PY
