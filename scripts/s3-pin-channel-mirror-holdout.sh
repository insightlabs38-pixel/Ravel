#!/usr/bin/env bash
# Execute inside disposable RustFS, copying verified fixture objects to a second
# disposable, read-only-to-Ravel Garage provider. No real bucket is accepted.
set -euo pipefail
case "${RAVEL_S3_TEST_ENDPOINT:-}" in http://127.0.0.1:*) ;; *) exit 2;; esac
ravel=$(realpath "$1")
sample=$(realpath "$2")
garage=$(realpath "$3")
fixture=$(realpath "$4")
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
mkdir "$work/sender" "$work/mirror"
prefix="channel-mirror/$(basename "$work")"
python3 - "$sample" "$work/sender/pipeline.toml" <<'PY'
import json,pathlib,sys
pathlib.Path(sys.argv[2]).write_text(
    "schema=1\nname='verified-channel-mirror'\n[[tasks]]\nname='package'\n"
    "argv=['/bin/sh','-ec','cp \"$ARCHIVE\" package.tar.gz; printf \"channel mirror\\n\" > profile.txt']\n"
    "outputs=['package.tar.gz','profile.txt']\n[tasks.environment]\n"
    f"ARCHIVE={json.dumps(sys.argv[1])}\n",encoding="utf-8")
PY
run() { "$ravel" --json --at "$work/sender" "$@"; }
field() { python3 -c 'import json,sys
row=json.load(sys.stdin)
for k in sys.argv[1].split("."): row=row[int(k)] if isinstance(row,list) else row[k]
print(row)' "$1"; }
run init >/dev/null
run add pipeline.toml >/dev/null
run commit -m 'Pin exact retained material' --author-name Fixture --author-email fixture@example.test >/dev/null
runid=$(run pipeline run pipeline.toml --trusted-host | field run.id)
artifact=$(run pipeline artifacts "$runid" | field artifacts.0.artifact.id)
run pipeline artifact-pin package "$artifact" >/dev/null
archive=$(run pipeline backup-artifact-pins --pin package --into "$work/backup" | field artifact_pin_backup.backup)
remote=(remote s3 --endpoint "$RAVEL_S3_TEST_ENDPOINT" --bucket "$RAVEL_S3_TEST_BUCKET" --prefix "$prefix")
run "${remote[@]}" init >/dev/null
run "${remote[@]}" pin-backup-push "$work/backup" --expect "$archive" --channel live >"$work/authored.json"
sign() { curl -fsS --max-time 20 --aws-sigv4 aws:amz:us-east-1:s3 --user "$AWS_ACCESS_KEY_ID:$AWS_SECRET_ACCESS_KEY" "$@"; }
endpoint="$RAVEL_S3_TEST_ENDPOINT/$RAVEL_S3_TEST_BUCKET"
sign --get --data-urlencode list-type=2 --data-urlencode "prefix=$prefix/" "$endpoint" >"$work/keys.xml"
python3 - "$work" "$prefix" <<'PY' >"$work/keys"
import sys, pathlib, xml.etree.ElementTree as ET
p = pathlib.Path(sys.argv[1])
prefix = sys.argv[2]+"/"
value=ET.parse(p/"keys.xml")
assert value.findtext(".//{*}IsTruncated").lower()=="false"
results=[row.text for row in value.findall(".//{*}Contents/{*}Key")]
assert len(results)>=4 and all(k.startswith(prefix) and "/probes/" not in k for k in results)
assert sum("/artifact-pin-channels/v1/" in k for k in results)==1
print(*results,sep="\n")
PY
n=0
while IFS= read -r key; do
    sign "$endpoint/$key" >"$work/mirror/$n"
    n=$((n+1))
done <"$work/keys"
bash "$fixture" "$garage" bash -c '
set -euo pipefail
work=$1; ravel=$2; prefix=$3; archive=$4; artifact=$5; sample=$6
case "$RAVEL_S3_TEST_ENDPOINT" in http://127.0.0.1:*) ;; *) exit 2;; esac
n=0
while IFS= read -r key; do
    curl -fsS --max-time 20 --aws-sigv4 aws:amz:us-east-1:s3         --user "$AWS_ACCESS_KEY_ID:$AWS_SECRET_ACCESS_KEY"         -X PUT --data-binary @"$work/mirror/$n"         "$RAVEL_S3_TEST_ENDPOINT/$RAVEL_S3_TEST_BUCKET/$key" >/dev/null
    n=$((n+1))
done <"$work/keys"
remote=(remote s3 --endpoint "$RAVEL_S3_TEST_ENDPOINT" --bucket "$RAVEL_S3_TEST_BUCKET" --prefix "$prefix")
run() { "$ravel" --json --at "$work" "${remote[@]}" "$@"; }
run pin-backup-channel live >"$work/read.json"
run pin-backup-push "$work/backup" --expect "$archive" --channel live --expect-channel "$archive" >"$work/reconcile.json"
if run pin-backup-push "$work/backup" --expect "$archive" --channel refused >"$work/denied.stdout" 2>"$work/denied.stderr"; then
    echo "The provider unexpectedly admitted a mutable artifact channel." >&2
    exit 1
fi
grep -q "ignored a conditional write" "$work/denied.stderr"
run pin-backup-channel refused >"$work/absent.json"
run pin-backup-channel live >"$work/unchanged.json"
mv "$work/sender" "$work/offline-sender"
mv "$work/backup" "$work/offline-backup"
mkdir "$work/receiver"
"$ravel" --at "$work/receiver" project init channel-recovery >/dev/null
"$ravel" --json --at "$work/receiver" "${remote[@]}" pin-backup-import-all "$archive" --project >"$work/restored.json"
"$ravel" --at "$work/receiver" pipeline export-artifact "$artifact" --project --into "$work/output" >/dev/null
cmp "$sample" "$work/output/package.tar.gz"
printf "channel mirror\n" | cmp - "$work/output/profile.txt"
python3 - "$work" "$n" "$archive" <<"PY"
import json,pathlib,sys
p=pathlib.Path(sys.argv[1])
def data(name):
    return json.loads((p/f"{name}.json").read_bytes())
channel=data("read")["pin_backup_channel"]
assert channel==data("authored")["pin_backup_channel"]==data("unchanged")["pin_backup_channel"]
assert channel["backup"]==sys.argv[3] and not channel["payload_verified"]
assert data("absent")["pin_backup_channel"] is None
retry=data("reconcile")
assert not retry["channel_changed"] and not retry["pin_backup_transfer"]["uploaded_bytes"]
recovered=data("restored")["pin_backup_import_all"]
assert recovered["whole_pack_verified"] and recovered["imported"]["created"]==1
print(json.dumps({"provider":"Garage 2.6.0", "mirrored_objects":int(sys.argv[2]),
                  "channel":channel, "same_backup_reconcile_no_mutable_write":True,
                  "unguarded_new_channel_refused":True, "existing_channel_unmodified":True,
                  "exact_independent_recovery_with_source_offline":True},sort_keys=True))
PY
' mirror-channel "$work" "$ravel" "$prefix" "$archive" "$artifact" "$sample"
