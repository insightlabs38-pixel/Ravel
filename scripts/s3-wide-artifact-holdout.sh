#!/usr/bin/env bash
# Holdout: a full, uncompressed native Rust distribution as one artifact.
# The provider must be the local fixture; this does not accept a cloud bucket.
set -euo pipefail
test "$#" = 3 || { echo 'Usage: s3-wide-artifact-holdout.sh RAVEL TOOLCHAIN_DIRECTORY SCRATCH_DIRECTORY' >&2; exit 2; }
bin=$(realpath "$1")
toolchain=$(realpath "$2")
scratch=$(realpath "$3")
case "${RAVEL_S3_TEST_ENDPOINT:-}" in
    http://127.0.0.1:*) ;;
    *) echo 'Start the isolated loopback S3 fixture first.' >&2; exit 2;;
esac
bucket="${RAVEL_S3_TEST_BUCKET:?isolated fixture bucket required}"
test -x "$toolchain/bin/rustc" && test -d "$toolchain/lib"
root=$(mktemp -d "$scratch/ravel-wide-toolchain.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
mkdir "$root/sender" "$root/receipts"
archive="$root/sender/toolchain.tar"
tar --sort=name --mtime='@0' --owner=0 --group=0 --numeric-owner -cf "$archive" \
    -C "$toolchain" bin lib share
size=$(stat -c '%s' "$archive")
if (( size <= 512 * 1024 * 1024 || size > 2 * 1024 * 1024 * 1024 )); then
    echo "The toolchain tar (size $size) must exceed the 512 MiB legacy budget and fit the 2 GiB profile." >&2
    exit 2
fi
expected=$(sha256sum "$archive" | cut -d' ' -f1)
short=$((size - 1))
prefix="ravel-real-toolchain/$(basename "$root")"
sender=("$bin" --json --at "$root/sender")
s3=(remote s3 --endpoint "$RAVEL_S3_TEST_ENDPOINT" --bucket "$bucket" --prefix "$prefix")
j() {
    python3 -c 'import json,sys
v=json.load(sys.stdin)
for item in sys.argv[1].split("."): v=v[int(item)] if isinstance(v,list) else v[item]
print(v)' "$1"
}
phase() {
    local name="$1"; shift
    python3 - "$root/receipts" "$name" "$@" <<'PY'
import json, pathlib, resource, subprocess, sys, time
directory, phase, *argv = sys.argv[1:]
output = pathlib.Path(directory, phase + ".json")
before = time.monotonic_ns()
with output.open("wb") as stream:
    subprocess.run(argv, stdout=stream, check=True)
data = dict(stage=phase, wall_ms=(time.monotonic_ns()-before)//1_000_000,
            max_rss_kib=resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss)
print(json.dumps(data), flush=True)
PY
}
cat > "$root/sender/pipeline.toml" <<'TOML'
schema = 1
name = 'toolchain-fixture'

[[tasks]]
name = 'package'
argv = ['/bin/cp', 'toolchain.tar', 'toolchain-output.tar']
outputs = ['toolchain-output.tar']
TOML
"${sender[@]}" init >/dev/null
phase stage "${sender[@]}" add pipeline.toml toolchain.tar
"${sender[@]}" commit -m 'Freeze a complete native toolchain as an artifact input' \
    --author-name Fixture --author-email fixture@example.test >/dev/null
phase run "${sender[@]}" pipeline run pipeline.toml --trusted-host --output-budget "$size"
run=$(j run.id <"$root/receipts/run.json")
artifact=$("${sender[@]}" pipeline artifacts "$run" | j artifacts.0.artifact.id)
"$bin" "${s3[@]}" init --wide-blobs >/dev/null
if "${sender[@]}" "${s3[@]}" artifact-push "$artifact" --artifact-budget "$short" \
    >"$root/receipts/push-refused.log" 2>&1; then
    echo 'The one-byte-short push unexpectedly passed.' >&2; exit 1
fi
grep -qi 'byte budget' "$root/receipts/push-refused.log"
phase push "${sender[@]}" "${s3[@]}" artifact-push "$artifact" --artifact-budget "$size"
mv "$root/sender" "$root/sender-offline"
if "$bin" "${s3[@]}" artifact-fetch "$artifact" --artifact-budget "$short" \
    --into "$root/refused" >"$root/receipts/fetch-refused.log" 2>&1; then
    echo 'The one-byte-short fetch unexpectedly passed.' >&2; exit 1
fi
grep -qi 'byte budget' "$root/receipts/fetch-refused.log"
test ! -e "$root/refused"
phase fetch "$bin" --json "${s3[@]}" artifact-fetch "$artifact" --artifact-budget "$size" --into "$root/receiver"
test "$(stat -c '%s' "$root/receiver/toolchain-output.tar")" = "$size"
test "$(sha256sum "$root/receiver/toolchain-output.tar" | cut -d' ' -f1)" = "$expected"
test "$(j artifact.id <"$root/receipts/fetch.json")" = "$artifact"
test ! -e "$root/receiver/.ravel"
python3 - "$root/receipts/push.json" "$size" "$expected" "$artifact" <<'PY'
import json, sys
path, size, digest, artifact = sys.argv[1:]
size = int(size)
transfer = json.load(open(path))["artifact_transfer"]
assert transfer["files"] == transfer["distinct_blobs"] == 1
assert transfer["logical_bytes"] == size
assert 10 * transfer["uploaded_body_bytes"] > 9 * size
print(json.dumps(dict(fixture="real native Rust distribution", artifact=artifact,
                      restored_sha256=digest, sender_present_at_original_path=False,
                      exact_budget_rejection=True, **transfer)))
PY

