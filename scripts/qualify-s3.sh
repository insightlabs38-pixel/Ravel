#!/usr/bin/env bash
# Real local RustFS fixture, no cloud bucket or external service credentials.
set -euo pipefail
fixture_command=()
if (( $# )); then
    if [[ "$1" != --fixture-command ]] || (( $# < 2 )); then
        echo 'Usage: bash scripts/qualify-s3.sh [--fixture-command COMMAND [ARG ...]]' >&2
        exit 2
    fi
    shift
    fixture_command=("$@")
fi
d="$(mktemp -d)"
pid=""
cleanup() {
    if [[ -n "$pid" ]]; then kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true; fi
    rm -rf -- "$d"
}
trap cleanup EXIT
static_url='https://github.com/rustfs/rustfs/releases/download/1.1.0/rustfs-linux-x86_64-gnu-v1.1.0.zip'
archive_sha='09ff3c593fea638645f071605716335203fc10c4fa6ee7b3855dc3be14819068'
curl -fLsS --max-time 90 "$static_url" -o "$d/rustfs.zip"
printf '%s  %s\n' "$archive_sha" "$d/rustfs.zip" | sha256sum -c -
expanded_bytes="$(unzip -l "$d/rustfs.zip" rustfs | awk '$NF=="rustfs"{print $1}')"
if [[ ! "$expanded_bytes" =~ ^[0-9]+$ ]]; then
    printf '%s\n' 'The pinned RustFS archive does not contain one ordinary executable.' >&2
    exit 1
fi
available="$(df -P -B1 "$d" | awk 'NR==2{print $4}')"
if [[ "$available" =~ ^[0-9]+$ ]] && (( available < expanded_bytes )); then
    printf 'RustFS needs %s bytes of temporary space after download; only %s are available.\n'         "$expanded_bytes" "$available" >&2
    exit 1
fi
unzip -p "$d/rustfs.zip" rustfs > "$d/rustfs"
if [[ "$(stat -c %s "$d/rustfs")" != "$expanded_bytes" ]]; then
    printf '%s\n' 'The extracted RustFS executable has the wrong size; check temporary space.' >&2
    exit 1
fi
rm -- "$d/rustfs.zip"
chmod u+x "$d/rustfs"
mkdir "$d/data" "$d/home"
port="$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')"
endpoint="http://127.0.0.1:$port"
export AWS_ACCESS_KEY_ID=ravelfixtureaccess AWS_SECRET_ACCESS_KEY=ravelfixturesecret12345
unset AWS_SESSION_TOKEN
env -i HOME="$d/home" PATH=/usr/bin:/bin RUSTFS_ACCESS_KEY="$AWS_ACCESS_KEY_ID" \
    RUSTFS_SECRET_KEY="$AWS_SECRET_ACCESS_KEY" RUSTFS_REGION=us-east-1 \
    "$d/rustfs" server --address "127.0.0.1:$port" "$d/data" >"$d/server.log" 2>&1 &
pid=$!
ready=0
for _ in {1..60}; do
    if curl -fsS --max-time 2 "$endpoint/health" >/dev/null 2>&1; then ready=1; break; fi
    if ! kill -0 "$pid" 2>/dev/null; then break; fi
    sleep .2
done
if [[ $ready != 1 ]]; then tail -50 "$d/server.log"; exit 1; fi
curl -fsS --max-time 10 --aws-sigv4 'aws:amz:us-east-1:s3' \
    --user "$AWS_ACCESS_KEY_ID:$AWS_SECRET_ACCESS_KEY" -X PUT "$endpoint/ravel-fixture" >/dev/null
export RAVEL_S3_TEST_ENDPOINT="$endpoint" RAVEL_S3_TEST_BUCKET=ravel-fixture
if (( ${#fixture_command[@]} )); then
    "${fixture_command[@]}"
    exit
fi
cargo test --locked --features s3 --test s3_provider -- --ignored
cargo test --locked --features s3 --test remote_checked_links -- --ignored
cargo test --locked --features s3 --lib artifacts::pin_archive::provider_tests::exact_pin_pack_roundtrip_against_real_rustfs -- --ignored --exact
cargo test --locked --features s3 --test release_archive -- --ignored
if [[ "${RAVEL_S3_MEASURE:-0}" == 1 ]]; then
    cargo test --locked --features s3 --lib compare_confirmation_batch_widths -- --ignored --nocapture
    cargo test --locked --features s3 --lib compare_fetch_batch_widths -- --ignored --nocapture
fi
