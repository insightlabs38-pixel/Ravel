#!/usr/bin/env bash
# Reproduce the first split image boundary with one exact 65,537-Commit chain.
set -euo pipefail
test "$#" -eq 3 || {
    echo 'Usage: grouped-pool-image-scale.sh NEW_RAVEL OLD_RAVEL SCRATCH' >&2
    exit 2
}
bin=$(realpath "$1")
old=$(realpath "$2")
root=$(mktemp -d "$(realpath "$3")/ravel-pool-image-scale.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
r() { local at=$1; shift; "$bin" --json --at "$root/$at" "$@"; }
git init -q --bare --initial-branch=main "$root/input.git"
python3 - <<'PY' | git -C "$root/input.git" fast-import --quiet
import sys
out = sys.stdout.buffer
out.write(b"blob\nmark :1\ndata 25\nunchanged fixture payload\n")
for i in range(65537):
    msg = f"checkpoint sample {i}".encode()
    out.write(f"commit refs/heads/main\ncommitter Fixture <fixture@example.test> {1600000000+i} +0000\ndata {len(msg)}\n".encode())
    out.write(msg + b"\n")
    if i == 0:
        out.write(b"M 100644 :1 payload\n")
    out.write(b"\n")
out.write(b"done\n")
PY
git_tip=$(git -C "$root/input.git" rev-parse --verify HEAD)
test "$(git -C "$root/input.git" rev-list --count HEAD)" = 65537
r . git import "$root/input.git" --from-commit "$git_tip" --compact-blobs --group-metadata --into "$root/native" >/dev/null
native_tip=$(r native show @ | jq -er .id)
mkdir "$root/member"
pool=$(r . pool init "$root/source" | jq -er .pool.id)
r member init --pool "$root/source" >/dev/null
r native remote init "$root/remote" >/dev/null
r native remote push "$root/remote" >/dev/null
r member remote fetch "$root/remote" --into retained --expect-head "$native_tip" >/dev/null
roots=$(r . pool audit "$root/source" --deep --freeze-roots | jq -er .audit.frozen_root_capture.root_set)
r . pool checkpoint "$root/source" --into "$root/image" --expect-root-set "$roots" \
    --packed --group-metadata >"$root/receipt.json"
required=$(jq -er .checkpoint.checkpoint "$root/receipt.json")
manifest="$root/image/RETAINED_CHECKPOINT.json"
jq -e '.schema == 2 and .packed and .grouped == null and (.groups|length) == 2 and (.groups|map(.records)|add) == 65538' "$manifest" >/dev/null
r . pool verify-checkpoint "$root/image" >"$root/verified.json"
cmp <(jq -cS .checkpoint "$root/receipt.json") <(jq -cS .checkpoint "$root/verified.json")
if "$old" pool verify-checkpoint "$root/image" >"$root/refused.out" 2>"$root/refused.err"; then
    echo 'Old reader unexpectedly accepted a split checkpoint' >&2
    exit 1
fi
grep -q 'groups\|format\|layout' "$root/refused.err"
r . pool check-recovery "$root/source" "$root/image" --expect-checkpoint "$required" >"$root/check.json"
jq -e .recovery_check.exact_root_set "$root/check.json" >/dev/null
mv "$root/source" "$root/original-offline"
r . pool recover-checkpoint "$root/image" --into "$root/recovered" --expect-checkpoint "$required" \
    --packed-live --group-metadata >"$root/recovered.json"
jq -e '.checkpoint.installed_pool_format == 3' "$root/recovered.json" >/dev/null
r member pool rebind "$root/recovered" --expect "$pool" >/dev/null
test "$(r member show branch:retained | jq -er .id)" = "$native_tip"
test "$(r . pool audit "$root/recovered" --deep --freeze-roots | jq -er .audit.frozen_root_capture.root_set)" = "$roots"
r member materialize "commit:$native_tip" --path payload --into "$root/restored" >/dev/null
git -C "$root/input.git" show "$git_tip:payload" | cmp - "$root/restored/payload"
# Exercise the live mixed layout: a normal successor is written loose
# alongside immutable groups and must not replace a retained historical pin.
printf 'new ordinary data in a grouped live pool\n' >"$root/member/new-data"
r member add new-data >/dev/null
r member commit -m 'New live grouped-pool write' --author-name Fixture --author-email fixture@example.test >/dev/null
latest=$(r member show @ | jq -er .id)
test "$latest" != "$native_tip"
test "$(r member show branch:retained | jq -er .id)" = "$native_tip"
r member verify --deep >/dev/null
next_roots=$(r . pool audit "$root/recovered" --deep --freeze-roots | jq -er .audit.frozen_root_capture.root_set)
test "$next_roots" != "$roots"
jq -cn --arg git_tip "$git_tip" --arg native_tip "$native_tip" --arg root_set "$roots" --arg successor "$latest" --arg successor_root_set "$next_roots" \
    --slurpfile image "$manifest" --slurpfile recovered "$root/recovered.json" \
    '{git_tip:$git_tip,native_tip:$native_tip,root_set:$root_set,git_commits:65537,
      image_schema:$image[0].schema,metadata_groups:$image[0].groups,receipt:$recovered[0].checkpoint,
      old_image_reader_refused:true,source_offline:true,frozen_root_exact:true,checked_checkout:true,
      ordinary_successor:$successor,successor_root_set:$successor_root_set,retained_tip_unchanged:true}'
