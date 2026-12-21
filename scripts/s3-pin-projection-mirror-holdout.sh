#!/usr/bin/env bash
# Run inside a disposable RustFS fixture. The secondary fixture is read-only to Ravel.
set -euo pipefail
case "$RAVEL_S3_TEST_ENDPOINT" in http://127.0.0.1:*) ;; *) exit 2;; esac
ravel=$(realpath "$1")
sample=$(realpath "$2")
garage=$(realpath "$3")
secondary_fixture=$(realpath "$4")
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
mkdir "$work/source" "$work/mirror"
prefix="ravel-read-mirror/$(basename "$work")"
python3 - "$sample" "$work/source/pipeline.toml" <<'PY'
import json, pathlib, sys
pathlib.Path(sys.argv[2]).write_text(
    "schema=1\nname='cold-published-sample'\n[[tasks]]\nname='bundle'\n"
    "argv=['/bin/sh','-eu','-c','cp \"$EXACT_SAMPLE\" binary; printf \"Ravel 0.1.0\\\\n\" > index.html']\n"
    "outputs=['binary','index.html']\n[tasks.environment]\n"
    f"EXACT_SAMPLE={json.dumps(sys.argv[1])}\n"
    "[[tasks]]\nname='landing'\n"
    "argv=['/bin/sh','-eu','-c','printf \"Ravel 0.1.0\\\\n\" > landing.html']\n"
    "outputs=['landing.html']\n"
)
PY
cmd() { "$ravel" --json --at "$work/source" "$@"; }
field() { python3 -c 'import json,sys
o=json.load(sys.stdin)
for k in sys.argv[1].split("."): o=o[int(k)] if isinstance(o,list) else o[k]
print(o)' "$1"; }
cmd init >/dev/null
cmd add pipeline.toml >/dev/null
cmd commit -m 'Pin the exact built output' --author-name Fixture --author-email fixture@example.test >/dev/null
run=$(cmd pipeline run pipeline.toml --trusted-host | field run.id)
cmd pipeline artifacts "$run" >"$work/artifacts.json"
task_artifact() {
    python3 -c 'import json,sys
rows=json.load(sys.stdin)["artifacts"]
print(next(r["artifact"]["id"] for r in rows if r["task"] == sys.argv[1]))' "$1" <"$work/artifacts.json"
}
artifact=$(task_artifact bundle)
landing=$(task_artifact landing)
cmd pipeline artifact-pin published "$artifact" >/dev/null
cmd pipeline artifact-pin metadata "$landing" >/dev/null
backup=$(cmd pipeline backup-artifact-pins --pin published --pin metadata --into "$work/archive" | field artifact_pin_backup.backup)
args=(remote s3 --endpoint "$RAVEL_S3_TEST_ENDPOINT" --bucket "$RAVEL_S3_TEST_BUCKET" --prefix "$prefix")
cmd "${args[@]}" init >/dev/null
cmd "${args[@]}" pin-backup-push "$work/archive" --expect "$backup" >/dev/null
request() { curl -fsS --max-time 20 --aws-sigv4 aws:amz:us-east-1:s3 --user "$AWS_ACCESS_KEY_ID:$AWS_SECRET_ACCESS_KEY" "$@"; }
endpoint="$RAVEL_S3_TEST_ENDPOINT/$RAVEL_S3_TEST_BUCKET"
request --get --data-urlencode list-type=2 --data-urlencode "prefix=$prefix/" "$endpoint" >"$work/keys.xml"
request "$endpoint/$prefix/artifact-pin-backups/v1/$backup" >"$work/descriptor"
python3 - "$work" "$prefix" <<'PY' >"$work/keys"
import json,pathlib,re,sys,xml.etree.ElementTree as ET
root=pathlib.Path(sys.argv[1])
prefix=sys.argv[2]+"/"
doc=ET.parse(root/"keys.xml")
declared=json.loads((root/"descriptor").read_text())
parts=declared["parts"]
assert len(parts)>3 and all(re.fullmatch(r"[0-9a-f]{64}",p) for p in parts)
assert parts[0]!=parts[-1]
assert doc.findtext(".//{*}IsTruncated").lower()=="false"
listed=sorted(x.text for x in doc.findall(".//{*}Contents/{*}Key"))
assert all(k.startswith(prefix) and "/refs/" not in k and "/probes/" not in k for k in listed)
selected={parts[0],parts[-1]}
keys=[k for k in listed if "/project-object-parts/v1/" not in k or k.rsplit("/",1)[1] in selected]
assert len([k for k in keys if "/project-object-parts/v1/" in k])==2
assert len(keys)<len(listed)
print(*keys,sep="\n")
PY
n=0
while IFS= read -r key; do
    request "$endpoint/$key" >"$work/mirror/$n"
    n=$((n+1))
done <"$work/keys"
mv "$work/source" "$work/source-offline"
mv "$work/archive" "$work/archive-offline"
"$secondary_fixture" "$garage" bash -c '
set -euo pipefail
work=$1; ravel=$2; prefix=$3; backup=$4; artifact=$5; landing=$6
case "$RAVEL_S3_TEST_ENDPOINT" in http://127.0.0.1:*) ;; *) exit 2;; esac
n=0
while IFS= read -r key; do
    curl -fsS --max-time 20 --aws-sigv4 aws:amz:us-east-1:s3 --user "$AWS_ACCESS_KEY_ID:$AWS_SECRET_ACCESS_KEY"         -X PUT --data-binary @"$work/mirror/$n" "$RAVEL_S3_TEST_ENDPOINT/$RAVEL_S3_TEST_BUCKET/$key" >/dev/null
    n=$((n+1))
done <"$work/keys"
args=(remote s3 --endpoint "$RAVEL_S3_TEST_ENDPOINT" --bucket "$RAVEL_S3_TEST_BUCKET" --prefix "$prefix")
test ! -e "$work/source" && test ! -e "$work/archive"
"$ravel" --json "${args[@]}" pin-backup-project "$backup" --pin published --expect-artifact "$artifact"     --select index.html --artifact-budget 12 --transfer-byte-budget 20971520 --into "$work/projected" > "$work/projected.json"
printf "Ravel 0.1.0\n" | cmp "$work/projected/index.html" -
if "$ravel" "${args[@]}" pin-backup-fetch "$backup" --into "$work/refused" > "$work/refused.stdout" 2>"$work/refused.stderr"; then
    echo "Incomplete read-only mirror unexpectedly proved a full backup." >&2
    exit 1
fi
grep -q "part is missing" "$work/refused.stderr"
test ! -e "$work/refused"
mkdir "$work/new-owner"
"$ravel" --at "$work/new-owner" project init cold-retention >/dev/null
if "$ravel" --at "$work/new-owner" "${args[@]}" pin-backup-import "$backup" --pin metadata \
    --expect-artifact "$landing" --as local-landing --project --artifact-budget 11 --transfer-byte-budget 20971520; then
    echo "Too-small logical admission unexpectedly succeeded." >&2
    exit 1
fi
test ! -e "$work/new-owner/.ravel-project/runtime"
"$ravel" --json --at "$work/new-owner" "${args[@]}" pin-backup-import "$backup" --pin metadata \
    --expect-artifact "$landing" --as local-landing --project --artifact-budget 12 --transfer-byte-budget 20971520 >"$work/retained.json"
"$ravel" --json --at "$work/new-owner" pipeline list --project >"$work/empty-runs.json"
"$ravel" --at "$work/new-owner" pipeline export-artifact "$landing" --project --into "$work/contents" >/dev/null
printf "Ravel 0.1.0\n" | cmp "$work/contents/landing.html" -
if "$ravel" --at "$work/new-owner" "${args[@]}" pin-backup-import "$backup" --pin published \
    --expect-artifact "$artifact" --project >"$work/import-refused.stdout" 2>"$work/import-refused.stderr"; then
    echo "Required but absent pack parts unexpectedly imported." >&2
    exit 1
fi
grep -q "part is missing" "$work/import-refused.stderr"
"$ravel" --json --at "$work/new-owner" pipeline artifact-pins --project >"$work/local-pins.json"
python3 - "$work/projected.json" "$work/retained.json" "$work/empty-runs.json" "$work/local-pins.json" "$n" <<"PY"
import json,sys
p=json.load(open(sys.argv[1]))["pin_backup_projection"]
assert p["part_requests"]==2 and not p["whole_pack_verified"]
assert p["projection"]["selected_logical_bytes"]==12
r=json.load(open(sys.argv[2]))["pin_backup_import"]
assert r["part_requests"]==2 and not r["whole_pack_verified"]
assert r["pin"]["created"] and r["pin"]["distinct_payload_bytes"]==12
assert not json.load(open(sys.argv[3]))["runs"]
pins=json.load(open(sys.argv[4]))["artifact_pins"]["pins"]
assert [entry["name"] for entry in pins]==["local-landing"]
print(json.dumps(dict(provider="Garage read-only mirror", projection=p, runtime_import=r, seeded_objects=int(sys.argv[5]),
                      full_backup_incomplete_and_not_published=True, sender_and_local_archive_offline=True,
                      required_missing_parts_not_imported=True, runtimes_without_original_run=True),sort_keys=True))
PY
' garage-mirror "$work" "$ravel" "$prefix" "$backup" "$artifact" "$landing"
