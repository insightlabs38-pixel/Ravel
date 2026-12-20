#!/usr/bin/env bash
set -euo pipefail
test "$#" -ge 2 || { echo 'Usage: qualify-garage.sh VERIFIED_GARAGE_BINARY COMMAND [ARG...]' >&2; exit 2; }
garage=$(realpath "$1")
shift
scratch=$(mktemp -d)
pid=''
cleanup() {
    if [[ -n "$pid" ]]; then kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true; fi
    rm -rf -- "$scratch"
}
trap cleanup EXIT
mkdir "$scratch/data" "$scratch/meta" "$scratch/home"
read -r s3 rpc secret key token < <(
    python3 -c 'import secrets,socket
s=[socket.socket() for _ in range(2)]
for one in s: one.bind(("127.0.0.1",0))
print(*(one.getsockname()[1] for one in s),secrets.token_hex(32),"GK"+secrets.token_hex(16),secrets.token_hex(32))'
)
export AWS_ACCESS_KEY_ID="$key" AWS_SECRET_ACCESS_KEY="$token"
unset AWS_SESSION_TOKEN
export RAVEL_S3_TEST_ENDPOINT="http://127.0.0.1:$s3" RAVEL_S3_TEST_BUCKET=ravel-fixture
cat >"$scratch/garage.toml" <<TOML
metadata_dir = "$scratch/meta"
data_dir = "$scratch/data"
db_engine = "sqlite"
replication_factor = 1
rpc_bind_addr = "127.0.0.1:$rpc"
rpc_public_addr = "127.0.0.1:$rpc"
rpc_secret = "$secret"

[s3_api]
s3_region = "us-east-1"
api_bind_addr = "127.0.0.1:$s3"
TOML
env -i HOME="$scratch/home" PATH=/usr/bin:/bin TOKIO_WORKER_THREADS=2 \
    GARAGE_DEFAULT_ACCESS_KEY="$AWS_ACCESS_KEY_ID" \
    GARAGE_DEFAULT_SECRET_KEY="$AWS_SECRET_ACCESS_KEY" GARAGE_DEFAULT_BUCKET="$RAVEL_S3_TEST_BUCKET" \
    "$garage" -c "$scratch/garage.toml" server --single-node --default-bucket \
    >"$scratch/server.log" 2>&1 &
pid=$!
ready=0
for _ in {1..60}; do
    if curl -fsSI --max-time 2 --aws-sigv4 aws:amz:us-east-1:s3 \
        --user "$AWS_ACCESS_KEY_ID:$AWS_SECRET_ACCESS_KEY" \
        "$RAVEL_S3_TEST_ENDPOINT/$RAVEL_S3_TEST_BUCKET" >/dev/null 2>&1; then ready=1; break; fi
    if ! kill -0 "$pid" 2>/dev/null; then break; fi
    sleep .25
done
if test "$ready" != 1; then tail -60 "$scratch/server.log" >&2; exit 1; fi
"$@"
