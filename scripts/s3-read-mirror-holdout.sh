#!/usr/bin/env bash
# Invoked inside the RustFS fixture; Garage holds only independently copied immutable objects.
set -euo pipefail
case "$RAVEL_S3_TEST_ENDPOINT" in http://127.0.0.1:*) ;; *) exit 2;; esac
test "$#" -eq 4 || { echo "Usage: s3-read-mirror-holdout.sh RAVEL PAYLOAD GARAGE GARAGE_FIXTURE" >&2; exit 2; }
ravel=$(realpath "$1")
input=$(realpath "$2")
garage=$(realpath "$3")
wrapper=$(realpath "$4")
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
mkdir "$work/native" "$work/objects"
prefix="ravel-read-mirror/$(basename "$work")"
cp "$input" "$work/native/input"
cat >"$work/native/pipeline.toml" <<'TOML'
schema=1
name='read-only-mirror-holdout'
[[tasks]]
name='capture'
argv=['/bin/cp','input','output']
outputs=['output']
TOML
r() { "$ravel" --json --at "$work/native" "$@"; }
r init >/dev/null
r add input pipeline.toml >/dev/null
r commit -m 'Pinned mirror payload fixture' --author-name Fixture --author-email fixture@example.test >/dev/null
run=$(r pipeline run pipeline.toml --trusted-host | python3 -c 'import json,sys; print(json.load(sys.stdin)["run"]["id"])')
artifact=$(r pipeline artifacts "$run" | python3 -c 'import json,sys; print(json.load(sys.stdin)["artifacts"][0]["artifact"]["id"])')
s3=(remote s3 --endpoint "$RAVEL_S3_TEST_ENDPOINT" --bucket "$RAVEL_S3_TEST_BUCKET" --prefix "$prefix")
r "${s3[@]}" init >/dev/null
r "${s3[@]}" artifact-push "$artifact" >"$work/push.json"
request() { curl -fsS --max-time 20 --aws-sigv4 aws:amz:us-east-1:s3 --user "$AWS_ACCESS_KEY_ID:$AWS_SECRET_ACCESS_KEY" "$@"; }
request --get --data-urlencode list-type=2 --data-urlencode "prefix=$prefix/" \
    "$RAVEL_S3_TEST_ENDPOINT/$RAVEL_S3_TEST_BUCKET" >"$work/keys.xml"
python3 - "$work/keys.xml" "$prefix" >"$work/keys" <<'PY'
import sys, xml.etree.ElementTree as ET
doc = ET.parse(sys.argv[1])
keys = sorted(x.text for x in doc.findall(".//{*}Contents/{*}Key"))
assert doc.findtext(".//{*}IsTruncated").lower() == "false"
prefix = sys.argv[2] + "/"
assert len(keys) >= 3
assert all(k.startswith(prefix) and "/refs/" not in k and "/probes/" not in k for k in keys)
print(*keys, sep="\n")
PY
n=0
while IFS= read -r key; do
    request "$RAVEL_S3_TEST_ENDPOINT/$RAVEL_S3_TEST_BUCKET/$key" >"$work/objects/$n"
    n=$((n+1))
done <"$work/keys"
digest=$(sha256sum "$input" | cut -d' ' -f1)
mv "$work/native" "$work/sender-offline"
rm -f "$work/keys.xml"
bash "$wrapper" "$garage" bash -c '
set -euo pipefail
work="$1"; ravel="$2"; prefix="$3"; artifact="$4"; digest="$5"
request() { curl -fsS --max-time 20 --aws-sigv4 aws:amz:us-east-1:s3 --user "$AWS_ACCESS_KEY_ID:$AWS_SECRET_ACCESS_KEY" "$@"; }
n=0
first_part=""
while IFS= read -r key; do
    request -X PUT --data-binary @"$work/objects/$n" "$RAVEL_S3_TEST_ENDPOINT/$RAVEL_S3_TEST_BUCKET/$key" >/dev/null
    case "$key" in */project-object-parts/v1/*) if [[ -z "$first_part" ]]; then first_part="$key"; fi;; esac
    n=$((n+1))
done <"$work/keys"
s3=(remote s3 --endpoint "$RAVEL_S3_TEST_ENDPOINT" --bucket "$RAVEL_S3_TEST_BUCKET" --prefix "$prefix")
"$ravel" --json "${s3[@]}" artifact-fetch "$artifact" --into "$work/restored" >"$work/fetch.json"
test "$(sha256sum "$work/restored/output" | cut -d" " -f1)" = "$digest"
test ! -e "$work/sender"
bytes=$(stat -c %s "$work/restored/output")
test -n "$first_part" || { echo "No Ravel artifact part was copied" >&2; exit 1; }
request -X PUT --data-binary "controlled integrity check" "$RAVEL_S3_TEST_ENDPOINT/$RAVEL_S3_TEST_BUCKET/$first_part" >/dev/null
if "$ravel" "${s3[@]}" artifact-fetch "$artifact" --into "$work/corrupt" >"$work/rejected" 2>&1; then
    echo "Damaged fixture part unexpectedly verified" >&2; exit 1
fi
test ! -e "$work/corrupt"
printf "provider=Garage mode=pinned-read-only artifact=%s bytes=%s sha256=%s mirrored_objects=%s corruption_refused=true\n" "$artifact" "$bytes" "$digest" "$n"
' mirror "$work" "$ravel" "$prefix" "$artifact" "$digest"
