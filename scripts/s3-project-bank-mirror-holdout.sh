#!/usr/bin/env bash
# Frozen, ref-free Project bank on a second provider. Never run against a live prefix.
set -euo pipefail
test "$#" -eq 5 || { echo 'Usage: s3-project-bank-mirror-holdout.sh RAVEL GARAGE GARAGE_FIXTURE QOI_GIT SCRATCH' >&2; exit 2; }
case "${RAVEL_S3_TEST_ENDPOINT:?}" in http://127.0.0.1:*) ;; *) exit 2;; esac
bin=$(realpath "$1")
garage=$(realpath "$2")
wrapper=$(realpath "$3")
qoi=$(realpath "$4")
qoi_pin=97bacc86a9c4abf5a2d452102dc26546c4c670b9
root=$(mktemp -d "$(realpath "$5")/ravel-project-mirror.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
mkdir "$root"/{app,lib,project,objects}
prefix="ravel-project-mirror/$(basename "$root")"
r() { local at=$1; shift; "$bin" --json --at "$root/$at" "$@"; }
s3() { local at=$1; shift; r "$at" remote s3 --endpoint "$RAVEL_S3_TEST_ENDPOINT" --region us-east-1 \
    --bucket "$RAVEL_S3_TEST_BUCKET" --prefix "$prefix" "$@"; }
request() { curl -fsS --max-time 30 --aws-sigv4 aws:amz:us-east-1:s3 --user "$AWS_ACCESS_KEY_ID:$AWS_SECRET_ACCESS_KEY" "$@"; }
r app init >/dev/null
r lib init >/dev/null
truncate -s 75497472 "$root/app/asset"
printf 'exact distant mirror bytes' |dd of="$root/app/asset" bs=1 seek=67123210 conv=notrunc status=none
payload_hash=$(sha256sum "$root/app/asset"|cut -d' ' -f1)
git -C "$qoi" show "$qoi_pin:qoi.h" >"$root/lib/qoi.h"
qoi_hash=$(sha256sum "$root/lib/qoi.h"|cut -d' ' -f1)
if (( ${RAVEL_GARAGE_PACK_TARGET_BYTES:-0} > 0 )); then
    printf "small independent manifest\n" >"$root/app/info.txt"
    r app add asset info.txt >/dev/null
else
    r app add asset >/dev/null
fi
r lib add qoi.h >/dev/null
for owner in app lib; do
    r "$owner" commit -m "Exact $owner mirror input" --author-name Fixture --author-email fixture@example.test >/dev/null
done
r project project init ref-free-mirror >/dev/null
for owner in app lib; do
    r project project component add "$owner" --repo "$root/$owner" --mount "$owner" >/dev/null
done
project=$(r project project show |jq -er .project.id)
snapshot=$(r project project snapshot create|jq -er .snapshot.id)
s3 project init --wide-blobs >/dev/null
catalog="paged"
flag=--paged-bank
if [[ "${RAVEL_GARAGE_PROJECT_COMPACT:-0}" == 1 ]]; then
    catalog="compact"
    flag=--compact-catalog
fi
s3 project project-push --from "$snapshot" "$flag" >"$root/source.json"
s3 . project-bank-pin --project "$project" --expect-snapshot "$snapshot" >"$root/pin.json"
bank=$(jq -er .project_bank_pin.bank "$root/pin.json")
test "$(jq -er .project_bank_pin.snapshot "$root/pin.json")" = "$snapshot"
test "$(jq -er .project_bank_pin.project "$root/pin.json")" = "$project"
request --get --data-urlencode list-type=2 --data-urlencode "prefix=$prefix/" \
    "$RAVEL_S3_TEST_ENDPOINT/$RAVEL_S3_TEST_BUCKET" >"$root/source-keys.xml"
python3 - "$root/source-keys.xml" "$prefix" >"$root/keys" <<'PY'
import sys
import xml.etree.ElementTree as ET
doc=ET.parse(sys.argv[1])
assert doc.findtext(".//{*}IsTruncated").lower() == "false"
prefix=sys.argv[2]+"/"
keys=sorted(x.text for x in doc.findall(".//{*}Contents/{*}Key"))
assert any("/refs/" in key for key in keys)
retained=[]
for key in keys:
    assert key.startswith(prefix)
    suffix=key[len(prefix):]
    if suffix == "remote.json" or suffix.startswith(("objects/", "project-object-pages/", "project-object-banks/", "project-object-parts/v1/")):
        assert "/refs/" not in key
        retained.append(key)
assert any("project-object-pages/" in key for key in retained)
assert any("project-object-parts/v1/" in key for key in retained)
print(*retained, sep="\n")
PY
n=0
while IFS= read -r key; do
    request "$RAVEL_S3_TEST_ENDPOINT/$RAVEL_S3_TEST_BUCKET/$key" >"$root/objects/$n"
    n=$((n+1))
done <"$root/keys"
for owner in app lib project; do mv "$root/$owner" "$root/$owner-offline"; done
bash "$wrapper" "$garage" bash -c '
set -euo pipefail
root=$1; bin=$2; prefix=$3; project=$4; snapshot=$5; bank=$6; payload_hash=$7; qoi_hash=$8; catalog=$9
case "$RAVEL_S3_TEST_ENDPOINT" in http://127.0.0.1:*) ;; *) exit 2;; esac
request() { curl -fsS --max-time 30 --aws-sigv4 aws:amz:us-east-1:s3 --user "$AWS_ACCESS_KEY_ID:$AWS_SECRET_ACCESS_KEY" "$@"; }
s3() { "$bin" --json remote s3 --endpoint "$RAVEL_S3_TEST_ENDPOINT" --region us-east-1 --bucket "$RAVEL_S3_TEST_BUCKET" --prefix "$prefix" "$@"; }
probe=$(s3 probe-conditional-writes)
jq -e ".conditional_write_probe.conditional_writes_verified == false" <<<"$probe" >/dev/null
options=()
target=${RAVEL_GARAGE_PACK_TARGET_BYTES:-0}
if [[ "${RAVEL_GARAGE_PROJECT_PACKED:-0}" == 1 ]]; then
    options+=(--packed)
    if (( target > 0 )); then options+=(--pack-target-bytes "$target"); fi
fi
n=0
page=""
while IFS= read -r key; do
    request -X PUT --data-binary @"$root/objects/$n" "$RAVEL_S3_TEST_ENDPOINT/$RAVEL_S3_TEST_BUCKET/$key" >/dev/null
    case "$key" in */project-object-pages/*) page="$key";; esac
    n=$((n+1))
done <"$root/keys"
if s3 project-clone --project "$project" --into "$root/no-ref" >"$root/no-ref.log" 2>&1; then exit 1; fi
test ! -e "$root/no-ref"
if s3 project-clone "${options[@]}" --project "$project" --expect-snapshot "$bank" --bank "$bank" --into "$root/wrong-pin" >"$root/wrong-pin.log" 2>&1; then exit 1; fi
test ! -e "$root/wrong-pin"
s3 project-clone "${options[@]}" --project "$project" --expect-snapshot "$snapshot" --bank "$bank" --into "$root/restored" >"$root/whole.json"
"$bin" --at "$root/restored" project doctor "$snapshot" --deep >/dev/null
"$bin" --at "$root/restored" project workspace create mirror --from "$snapshot" >/dev/null
"$bin" --at "$root/restored" project workspace materialize mirror --into "$root/restored-files" >/dev/null
test "$(sha256sum "$root/restored-files/app/asset"|cut -d" " -f1)" = "$payload_hash"
test "$(sha256sum "$root/restored-files/lib/qoi.h"|cut -d" " -f1)" = "$qoi_hash"
s3 project-clone-component --project "$project" --expect-snapshot "$snapshot" --bank "$bank" --component lib --packed --sparse-catalog --into "$root/qoi-only" >"$root/selected.json"
"$bin" --at "$root/qoi-only" verify --deep >/dev/null
"$bin" --at "$root/qoi-only" materialize --into "$root/qoi-files" >/dev/null
test "$(sha256sum "$root/qoi-files/qoi.h"|cut -d" " -f1)" = "$qoi_hash"
test ! -e "$root/qoi-files/asset"
selected_packs=null
if (( target > 0 )); then
    jq -e --argjson target "$target" ".project_transfer.packed_repositories
      | length == 2 and any(.[]; (.packs | length) == 2)
        and any(.[].packs[]; .entries == 1 and .bytes > \$target)" "$root/whole.json" >/dev/null
    s3 project-clone-component --project "$project" --expect-snapshot "$snapshot" --bank "$bank" \
        --component app --packed --pack-target-bytes "$target" --sparse-catalog \
        --into "$root/app-only" >"$root/app-selected.json"
    "$bin" --at "$root/app-only" verify --deep >/dev/null
    "$bin" --at "$root/app-only" materialize --into "$root/app-files" >/dev/null
    test "$(sha256sum "$root/app-files/asset"|cut -d" " -f1)" = "$payload_hash"
    grep -qx "small independent manifest" "$root/app-files/info.txt"
    test ! -e "$root/app-files/qoi.h"
    selected_packs=$(jq -ce --argjson target "$target" "
        .projection.packed_storage | [.pack] + .additional_packs
        | select(length == 2 and any(.[]; .entries == 1 and .bytes > \$target))" "$root/app-selected.json")
fi
test -n "$page"
request -X DELETE "$RAVEL_S3_TEST_ENDPOINT/$RAVEL_S3_TEST_BUCKET/$page" >/dev/null
if s3 project-clone "${options[@]}" --project "$project" --expect-snapshot "$snapshot" --bank "$bank" --into "$root/missing" >"$root/missing.log" 2>&1; then exit 1; fi
test ! -e "$root/missing"
jq -cn --arg bank "$bank" --arg snapshot "$snapshot" --argjson copied "$n" --arg catalog "$catalog" --argjson target "$target" --argjson packs "$selected_packs" --slurpfile whole "$root/whole.json" --slurpfile selected "$root/selected.json" \
    "{provider:\"Garage\",bank:\$bank,snapshot:\$snapshot,catalog:\$catalog,mirrored_objects:\$copied,
      exact_whole_bytes:\$whole[0].project_transfer.object_bytes,
      whole_storage:(\$whole[0].storage // \"ordinary\"),
      pack_target_bytes:(if \$target == 0 then null else \$target end),selected_app_packs:\$packs,
      sparse_qoi_catalog_bytes:\$selected[0].projection.catalog_bytes,
      exact_whole_and_selected:true,sender_offline:true,no_ref_objects_on_mirror:true,
      conditional_writes_unsupported:true,wrong_pin_and_deleted_page_refused:true}"
' mirror "$root" "$bin" "$prefix" "$project" "$snapshot" "$bank" "$payload_hash" "$qoi_hash" "$catalog"
